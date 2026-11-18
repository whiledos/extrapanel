# Security model (Phase 0)

## Process split

```
Browser ──HTTPS──> extrapanel   (user `extrapanel`, no capabilities, sandboxed by systemd)
                        │ unix socket /run/extrapanel/agent.sock  (root:extrapanel 0660)
                        ▼
                   extrapaneld  (root)
```

* The panel can be compromised without that giving root: it has no capabilities,
  `ProtectSystem=strict`, can write only `/var/lib/extrapanel`, and can reach the
  agent only through typed requests.
* The agent accepts only connections whose peer uid (`SO_PEERCRED`) is root or
  the `extrapanel` account, in addition to the socket's file permissions.
* **No generic command execution.** `xp-rpc::Request` is a closed enum. Unknown
  operations fail to deserialize. Service control is limited to a whitelist of
  stack units (`nginx`, `php8.3-fpm`, `mariadb`, …); `sshd` and arbitrary units
  are rejected at parse time.
* **Arguments are never shell strings.** The agent runs fixed programs with
  argument vectors (`tokio::process::Command`), and every value that reaches a
  config file or argument is validated first (`xp-core::validate`): domains,
  slugs, users, paths (absolute, no `..`, restricted charset, inside the owner's
  home), URL paths, redirect targets, realm text, htpasswd hashes.
* Every agent operation is appended to `/var/log/extrapanel/agent-audit.log`
  (peer uid/pid, operation, target, outcome; never request bodies).
* Config changes are transactional: snapshot → atomic write → the web server's own
  validator → reload; any failure restores the previous files
  (`xp-webserver::pipeline`, covered by tests that simulate failing validation
  and failing reload).

## Authentication

* Passwords: argon2id (RustCrypto defaults), min. 10 characters; unknown-user logins
  burn the same CPU as real ones and return the same answer (no account enumeration).
* Sessions: 256-bit random cookie token, only its SHA-256 is stored; `HttpOnly`,
  `SameSite=Strict`, `Secure` on HTTPS; 12 h idle / 7 d absolute lifetime.
* CSRF: every state-changing API call must carry `X-XP-CSRF`; WebSocket upgrades
  check the `Origin` header.
* Brute force: 5 failures per account *or* per IP in 15 minutes → 15-minute lockout
  (in memory; resets on restart — persistent, configurable protection is Phase 2–3).
* 2FA: TOTP (RFC 6238). The wizard verifies the first code before enabling, so a
  typo cannot lock the administrator out.
* First-run setup: one-time token (30 min), stored hashed, consumed in the same
  database transaction that creates the administrator; after that the wizard
  endpoints return 404. Tokens are issued only by `xp setup-token` (needs access to
  the database, i.e. root or the panel account).
* Secrets at rest: XChaCha20-Poly1305 with the master key and a purpose string bound
  as associated data (an enrolment blob cannot be replayed as a stored secret).

### Deviation from PLAN.md §2

PLAN.md says `master.key` is "root 0600". The panel runs unprivileged and must
decrypt its own secrets, so the key is **owned by the panel account, mode 0600**.
It protects against leaked databases and backups, not against someone who already
controls the panel process. Secrets only the agent needs should stay in a
root-only store when they appear (Phase 2: backup credentials).

## Accounts and API tokens

* Nobody grants or touches more than their own role (`Role::can_assign`): owners
  manage everyone, admins everyone but owners, resellers only customer roles. You
  cannot change your own role/status or delete yourself. The last active owner
  cannot be demoted, disabled or deleted.
* Role change, password reset and disabling revoke all sessions of that user.
* API tokens: `xpt_` + 256 random bits, only the SHA-256 is stored, shown once. A
  token is capped at its scope (read/write/manage) and by its owner's role, cannot
  create tokens, and is sent as `Authorization: Bearer` (exempt from the CSRF header
  because a foreign page cannot add that header without a CORS preflight).
* Destructive buttons in the UI need a second click; the API enforces the real rules.

## Release integrity

* Releases are `extrapanel-<version>-linux-<arch>.tar.gz` plus `SHA256SUMS`, signed
  with Ed25519 (`SHA256SUMS.sig`). The public key is embedded in `install.sh`; the
  private key exists only in the release pipeline's secret store.
* `install.sh` refuses to run without an embedded key, verifies the signature of
  `SHA256SUMS`, then the tarball's hash against it. Tampered tarballs, tampered
  checksum lists, signatures from other keys, missing signatures and tarballs not
  in the signed list are all rejected (`tests/installer.sh`).
* Self-update (Phase 2) must reuse the same verification.

## Known gaps (tracked, not hidden)

* The agent's unix-socket peer check and the production systemd units have only
  been type-checked for Linux, not run (development happened on Windows).
* Real `nginx -t` validation of the rendered configs (`tests/nginx-syntax.sh`) and the
  installer on a clean VM are written but not yet executed.
* No external security audit yet (planned before release, Phase 5).
* The login limiter is per process; the panel is a single process, but a restart
  clears it.
