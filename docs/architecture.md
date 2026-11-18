# Architecture notes

PLAN.md is the product plan; this file records what was decided while building it.

## Crates

| Crate | Role |
|---|---|
| `xp-core` | errors, paths (`EXTRAPANEL_DEV_ROOT` re-roots everything for development), panel config, input validation, the **neutral site model** (`Site`), web-server kinds and the **capability matrix** |
| `xp-rpc` | panel ⇄ agent protocol: closed `Request` enum, length-prefixed JSON frames, unix-socket transport with peer-uid check; `dev-tcp` feature for development |
| `xp-store` | SQLite (WAL) + embedded migrations: users, sessions, setup tokens, settings, audit log, jobs/steps/logs, sites, config version history |
| `xp-auth` | argon2id, session tokens, TOTP, sealed secrets, RBAC (section × level), login service with throttling |
| `xp-jobs` | persistent job engine: steps with rollback, live log + events, per-resource serialisation, restart recovery |
| `xp-webserver` | `WebServerDriver` trait, **nginx driver** (minijinja templates), `ConfigApplier` (validate → atomic replace → reload → rollback), drift detection, `CommandRunner` (real / dry-run) |
| `xp-templates` | site templates: YAML manifests (`templates/sites/*.yaml`) → neutral backend; inputs validated per type, commands split into argv with a safe-character whitelist (no shell) |
| `xp-ssl` | uploaded-certificate validation (key matches, SAN covers every domain incl. wildcard rules, not expired) and self-signed generation |
| `extrapanel` | web + API (axum), embedded UI, WebSocket live feed, TLS with a generated self-signed certificate |
| `extrapaneld` | root agent: dispatches `xp-rpc` requests, audit log, host info, service control |
| `xp` | CLI: `setup-token`, `status`, `version` |
| `web/` | React 19 + TypeScript + Vite + Tailwind 4 UI, built into `web/dist` and embedded in the panel binary |

## Library set (pinned in `Cargo.lock` / `web/package-lock.json`)

PLAN.md §1 asked for the exact set to be fixed in Phase 0 after checking current
versions. Versions below are what was current on 2026-11-16.

Rust: tokio 1.54 · axum 0.8 + axum-server 0.9 (rustls 0.23, **ring** provider) ·
sqlx 0.9 (SQLite) · argon2 0.6 · chacha20poly1305 0.11 · totp-rs 6 · rcgen 0.14 ·
minijinja 3.1 · rust-embed 8.14 · sysinfo 0.40 · clap 4.6 · tower-http 0.7 ·
serde / thiserror / anyhow / tracing.

Web: react 19.3 · react-router 8 · @tanstack/react-query 5 · tailwindcss 4.3 ·
vite 8 · typescript 7 · vitest 5 · lucide-react · Inter and JetBrains Mono
(self-hosted subsets; the panel makes no third-party requests).

Choices that differ from the plan's list:

* **rustls with `ring`, not aws-lc-rs** — keeps cross-compilation to musl/arm64 free of
  a C++/cmake toolchain.
* **utoipa / OpenAPI is not wired yet.** The API surface is still moving; the TS types
  in `web/src/lib/api.ts` are hand-written for now. Generate the schema once the
  Phase 1 routes settle.
* **instant-acme, bollard** are Phase 1–3 dependencies and are not added yet.
* sqlx 0.9 only accepts `&'static str` SQL, so shared column lists are macros.

## Decisions worth knowing

* **Agent never renders from caller-supplied text.** The panel sends the neutral
  `Site`; the agent validates and renders it with the driver. Cert/htpasswd/socket
  paths are derived from the site slug, never accepted from the model.
* **nginx validates the whole include tree**, so true "stage then check" is impossible;
  the pipeline snapshots, writes atomically, validates, and restores on failure. The
  guarantee (a bad config never stays live) is the same.
* **Jobs resume by rebuilding steps from `kind` + `params`.** Queued jobs survive a
  restart; a job that was *running* is marked `interrupted`, never silently re-run.
* **One model, two modes.** RBAC is always the full section × level model; "simple"
  only restricts assignable roles, so switching modes loses nothing.
* **Development on Windows is first-class**: `EXTRAPANEL_DEV_ROOT`, the dry-run agent
  (`--dry-run`) and the `dev-tcp` transport run the whole stack with no root and no
  nginx. Production builds have no TCP transport at all.

## Site lifecycle (Phase 1)

`POST /api/v1/sites` validates everything first (template inputs, domains, owner,
hostname clashes) and builds a neutral `Site`; only then is a job queued, with the
full site in its parameters. Steps and rollbacks (`extrapanel/src/site_jobs.rs`):

| Job | Steps (rollback) |
|---|---|
| `site.create` | provision account + dirs (delete the account if this job created it) → save row (delete it) → apply nginx config (remove it) → activate |
| `site.update` | save row (restore previous) → apply config (re-apply previous) → activate |
| `site.cert` | install cert/key on the agent → save + cert metadata → apply config |
| `site.delete` | remove config (re-apply) → delete certificates, optionally account + home → delete row |

Jobs on the same site serialise (`resource = site:<id>`). Uploaded private keys are
sealed with the master key inside job parameters, never stored in clear text. The
agent refuses to delete accounts with uid < 1000 and only deletes home directories
when explicitly asked. Integration tests run the real agent handler with a dry-run
command runner (`crates/extrapanel/tests/sites_api.rs`).

Node and Python processes (systemd units), PHP-FPM pools and Let's Encrypt issuing are
automated; DNS records of new sites are added by an extra step that never fails the job.

## Drivers

`driver_for` returns one driver for each `WebServerKind`: nginx (the reference), Apache,
Caddy, OpenLiteSpeed and `nginx_apache` (nginx on 80/443 proxying static and PHP sites to
Apache on `127.0.0.1:8080`, so `.htaccess` works). Each driver rejects what it cannot do
(HTTP/3 or caching on Apache, caching and the firewall on Caddy, the visitor-IP option on
OpenLiteSpeed) instead of ignoring it, and the capability matrix in `xp-core` tells the UI which
options to hide. Every driver must pass `tests/driver_contract.rs` (same scenarios, safe
paths, no template leftovers, determinism, injection refusal, capability gating) and has its own
golden files. A driver can have several checks and reloads (`validate_commands`,
`reload_commands`): nginx + Apache validates and reloads both, the backend first.
The default server for new sites is a setting (Settings, About); `POST /sites/{id}/webserver`
moves a site (apply on the new server, switch, then remove from the old one).

Other agent areas, one module each in `crates/extrapaneld/src`: `dns` (PowerDNS zones from
the panel's records, rendered by `xp_core::dns`), `cloudflare` and `ai` (the agent is the only
process that reaches the internet; secrets travel on curl's standard input), `restic`,
`update` (signed releases, `current` symlink switch, watchdog rollback), `security`
(audit, fail2ban, malware scan, quarantine as the site's own account).

## UI rules applied

The UI follows the installed design skills: exact `transition-property` lists (no
`all`), press scale 0.96, ~40 px hit areas, tabular numbers, balanced headings,
1.5 px icon strokes with real icons (no glyphs), instant command palette (no open
animation for a high-frequency action), URL-backed tabs, two-click destructive
buttons, skip link, `theme-color`. Sentence case is kept deliberately instead of
Title Case.

## Development

```bash
# terminal 1: agent (logs commands instead of running them)
EXTRAPANEL_DEV_ROOT=.dev cargo run -p extrapaneld --features dev-tcp -- --dev-tcp 127.0.0.1:18444 --dry-run
# .dev/etc/config.toml:  listen = "127.0.0.1:8443" / tls = false / agent = "tcp:127.0.0.1:18444"
# terminal 2: panel
EXTRAPANEL_DEV_ROOT=.dev cargo run -p extrapanel --features dev-tcp -- --http
# terminal 3: one-time setup link, then UI with hot reload
EXTRAPANEL_DEV_ROOT=.dev cargo run -p xp -- setup-token
cd web && npm install && npm run dev        # http://localhost:5173 proxies /api to :8443
```

Tests: `cargo test --workspace`, `cd web && npm test`, `bash tests/installer.sh`
(Git Bash works on Windows), and on Linux `bash tests/nginx-syntax.sh`.
Golden files: `UPDATE_GOLDEN=1 cargo test -p xp-webserver --test nginx_golden`, then review the diff.
