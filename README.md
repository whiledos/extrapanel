<p align="center"><img src="docs/assets/icon.svg" width="96" alt="ExtraPanel"></p>

<h1 align="center">ExtraPanel</h1>

<p align="center">A web control panel for Linux servers: sites, SSL, DNS, databases, backups, deploys and security.<br>
One command to install, everything else in the browser.</p>

---

**Stack:** Rust (panel, root agent, `xp` CLI) · React + TypeScript · SQLite · nginx, Apache, Caddy, OpenLiteSpeed.

**What it does:** sites from templates (PHP, Node.js, Python, static, proxy) · Let's Encrypt, Cloudflare, custom certificates · DNS (PowerDNS) · MySQL/MariaDB/PostgreSQL · backups (local and restic) · git deploys with rollback · firewall, fail2ban, WAF, malware scan · MCP server · self-update.

**Docs:** [architecture](docs/architecture.md) · [security model](docs/security.md) · [what is verified](docs/status.md) · [plan](PLAN.md)

**Develop:** see [docs/architecture.md](docs/architecture.md#development). Tests: `cargo test --workspace --lib --tests`, `cd web && npm test`.

Closed source. © whiledo