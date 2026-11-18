# ExtraPanel

Web control panel for Linux servers (sites, databases, SSL, backups, deploys, security).
One-command install, everything else in the browser. See [PLAN.md](PLAN.md) for the
product plan, [docs/architecture.md](docs/architecture.md) for how it is built and
[docs/security.md](docs/security.md) for the security model.

**Status:** phases 0 to 3 are implemented and tested against a dry-run agent; parts of
phase 4 are done. What is verified on a real server and what is not is in
[docs/status.md](docs/status.md): read it before trusting a feature with production data.

Sites and web servers: sites from templates (static, SPA, PHP, Laravel, WordPress,
Node.js, Next.js, Python, reverse proxy, redirect), per-site Linux account, PHP-FPM pool
or systemd unit, five web server drivers (nginx, Apache, Caddy, OpenLiteSpeed,
nginx in front of Apache) behind one contract test, a per-server default and moving a
site between servers, config history with drift check, web application firewall
(ModSecurity) and request rate limits.
HTTPS: self-signed, uploaded, Let's Encrypt (HTTP-01, and DNS-01 for wildcards through
Cloudflare), Cloudflare Origin certificates (uploaded or issued in one click), one
screen for all expiry dates.
Host: databases (MySQL/MariaDB, PostgreSQL), file manager, cron, logs with traffic
summaries, firewall (ufw) and fail2ban, malware scan with quarantine, backups (local
archives and encrypted offsite snapshots with restic), git deploys with rollback and
staging clones, Docker app catalogue, WordPress tools, metric history and alerts,
DNS (PowerDNS zones and records, Cloudflare zones, automatic records for new sites).
Panel: users with roles and simple/full mode, 2FA, API tokens, MCP server for AI agents,
white-label name and colour, signed self-update with automatic rollback, the `xp` CLI
(account recovery, sites, jobs, services, software, DNS, backups, updates), optional AI log helper.
Not built: web terminal, passkeys, mail, multi-server, plans/quotas/resellers, importers
for FastPanel/CloudPanel/cPanel, plugins, Coraza/CrowdSec, geo-blocking.
## What exists

- Rust workspace: panel + API, root agent, CLI, SQLite store, job engine, auth (argon2id, sessions, TOTP, RBAC)
- Typed panel ⇄ agent RPC (no generic command execution) and the neutral site model
- Five web server drivers with golden-file and contract tests and a validate → atomic replace → reload → rollback pipeline
- React UI shell and design system (dark/light, EN/RU), setup wizard, sign-in, live dashboard, task tracker
- `scripts/install.sh` (signature-verifying installer, uninstall), release signing tools, systemd units, CI drafts
- [Parity matrix](docs/parity-matrix.md) against current FastPanel / CloudPanel

## Quick start (development, any OS)

See [docs/architecture.md](docs/architecture.md#development). In short: run the agent in
`--dry-run` mode, run the panel with `--http`, get the setup link with `xp setup-token`.

## Install on a server

```bash
curl -fsSL https://get.extrapanel.com/install.sh | sudo bash
```

Not live yet: it needs signed releases published at `get.extrapanel.com` (see
`scripts/gen-signing-key.sh`, `scripts/make-release.sh`, `.forgejo/workflows/release.yml`).

## Repository layout

```
crates/     Rust workspace (see docs/architecture.md)
web/        React app, builds into web/dist (embedded into the panel)
templates/  nginx templates, systemd units, Cloudflare ranges
scripts/    install.sh, release signing and packaging
tests/      installer tests, nginx syntax check
docs/       architecture, security model, parity matrix
```
