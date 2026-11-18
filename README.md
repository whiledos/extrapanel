<p align="center"><img src="docs/assets/icon.svg" width="96" alt="ExtraPanel"></p>

<h1 align="center">ExtraPanel</h1>

<p align="center">A web control panel for Linux servers: sites, SSL, DNS, databases, backups, deploys and security.<br>
One command to install, everything else in the browser.</p>

---

**Stack:** Rust (panel, root agent, `xp` CLI) · React + TypeScript · SQLite · nginx, Apache, Caddy, OpenLiteSpeed.

**What it does:** sites from templates (PHP, Node.js, Python, static, proxy) · Let's Encrypt, Cloudflare, custom certificates · DNS (PowerDNS) · MySQL/MariaDB/PostgreSQL · backups (local and restic) · git deploys with rollback · firewall, fail2ban, WAF, malware scan · MCP server · self-update.

**Download:** [signed releases](https://git.whiledo.xyz/whileAI/extrapanel/releases) (`extrapanel-<version>-linux-amd64.tar.gz` and `-arm64`, with `SHA256SUMS` and `SHA256SUMS.sig`). Install a downloaded release with `sudo bash install.sh --local-dir <folder>`.

**Install** (Debian 12/13, Ubuntu 22.04/24.04, x86_64 and arm64; root and systemd):

```bash
curl -fsSL "https://git.whiledo.xyz/api/v1/repos/whileAI/extrapanel/raw/scripts/install.sh?ref=main" | sudo bash
```

Other systems, ARM, offline and private mirrors, a domain for the panel, updates and uninstalling:
[docs/install.md](docs/install.md).

**Docs:** [install](docs/install.md) · [architecture](docs/architecture.md) · [security model](docs/security.md) · [what is verified](docs/status.md) · [plan](PLAN.md)

**Develop:** see [docs/architecture.md](docs/architecture.md#development). Tests: `cargo test --workspace --lib --tests`, `cd web && npm test`.

License: not decided yet, all rights reserved for now. © whiledo