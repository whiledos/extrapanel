# Parity matrix: FastPanel, CloudPanel, ExtraPanel

PLAN.md §4 asked for this to be checked against the current FastPanel and
CloudPanel (Phase 0). It was compiled on 2026-11-16 from the vendors' public
sites and documentation indexes. Those pages are mostly feature lists, not
specifications, so every row marked **verify** needs a hands-on check on a trial
install before the corresponding ExtraPanel feature is designed in detail.

Sources: [FastPanel](https://fastpanel.direct/), [FastPanel knowledge base](https://kb.fastpanel.direct/),
[CloudPanel](https://www.cloudpanel.io/), [CloudPanel docs](https://www.cloudpanel.io/docs/v2/),
[CloudPanel technology stack](https://www.cloudpanel.io/docs/v2/technology-stack).

## Matrix

`✔` documented by the vendor · `~` partly / third-party claim · `—` not found in the sources · `verify` needs a trial install

| Area | FastPanel | CloudPanel | ExtraPanel (plan) |
|---|---|---|---|
| **Web server** | nginx + Apache (verify) | nginx | nginx, Apache, Caddy, OpenLiteSpeed, nginx+Apache (all five have drivers; see docs/status.md) |
| **Site types** | PHP/WordPress, static, others (verify) | WordPress, PHP, Node.js, Python, static, reverse proxy | same, plus templates for ~35 stacks (Phase 1, 3) |
| **PHP versions** | several in parallel (verify list) | 7.1 – 8.5 in parallel, switchable per site | per-site version + FPM pool (Phase 1–2) |
| **Site isolation** | per-site users (verify) | per-site system user | per-site user, FPM pool, systemd slice (Phase 1) |
| **Databases** | MySQL/MariaDB (verify engines) | MySQL 8.0/8.4, MariaDB 10.11/11.4/11.8 | MySQL/MariaDB + PostgreSQL (Phase 1) |
| **DB web client** | phpMyAdmin-style (verify) | phpMyAdmin (changelog mentions it) | built-in web client (Phase 1–2) |
| **SSL** | ✔ Let's Encrypt, custom (verify) | ✔ Let's Encrypt, custom import | LE (HTTP-01 + DNS-01), custom, Cloudflare Origin, self-signed (Phase 1, 3) |
| **Cache** | — | ✔ Varnish 7.x per site, Redis | FastCGI/proxy cache, Varnish, Redis (Phase 2) |
| **Basic auth** | — | ✔ (with IP/user whitelist) | ✔ model + nginx driver done in Phase 0 |
| **IP / bot blocking** | — | ✔ IP/domain blocker, bot blocker | ✔ model + nginx driver done in Phase 0 |
| **Firewall** | ✔ (verify) | ✔ UFW-based UI | nftables UI (Phase 2) |
| **Brute-force protection** | — | — (login IP allow-list) | fail2ban-like (Phase 2–3) |
| **Malware scan** | ✔ Ai-bolit (built-in) | — | ClamAV + YARA, quarantine (Phase 3) |
| **File manager** | ✔ | ✔ | ✔ editor, archives, chunked upload, trash (Phase 1) |
| **FTP / SSH users** | ✔ FTP (verify) | ✔ SSH/FTP per site | ✔ (Phase 1–2) |
| **Cron** | ✔ (verify) | ✔ | ✔ human-readable + history (Phase 1) |
| **Logs** | ✔ (verify) | ✔ per-site logs + admin "Events" | access/error browser, live tail, audit (Phase 1–3); audit log already exists |
| **Backups** | ✔ (verify) | ✔ site/instance backups; cloud snapshots | restic: local/S3/SFTP/rclone, test restores (Phase 2) |
| **Email** | ✔ domains, mailboxes, webmail | ✔ "E-Mail" section; Mailcow guide | Postfix/Dovecot/Rspamd (Phase 6, optional) |
| **DNS** | ✔ name-server management | ✔ via Cloudflare | own PowerDNS + Cloudflare (Phase 3) |
| **Users / roles** | ✔ access rights, accounts | ✔ admin / site manager / user | full RBAC + simple mode, 2FA, passkeys, SSO (Phase 0–2); RBAC model + 2FA done |
| **2FA** | — | ✔ | ✔ TOTP in the setup wizard (Phase 0); passkeys later |
| **CLI** | — | ✔ `clpctl` (root and site-user commands) | `xp` (Phase 0 subset; full in Phase 2) |
| **Deploy** | — | ✔ DPLOY tool, pm2, uWSGI | git deploy with releases/rollback (Phase 3) |
| **Monitoring** | ✔ real-time load stats | ✔ basic | metric history, uptime checks, alerts (Phase 2–3); live metrics done |
| **Docker / apps** | — | — | compose stacks + app catalogue (Phase 3) |
| **WAF** | — | — (Cloudflare) | ModSecurity + OWASP CRS for nginx/Apache (done); Coraza, CrowdSec later |
| **Updates / self-update** | ✔ OS upgrade tool | ✔ CLI update | signed self-update (Phase 2) |
| **White-label** | ✔ paid *Extended* license | — | Phase 4 |
| **Integrations** | ✔ e.g. n8n | ✔ Cloudflare | Cloudflare, notifications, MCP (Phase 3–4) |
| **IDE access** | — | ✔ PhpStorm / SSH guide | later (SSH keys per site) |
| **Languages** | 10 (EN, ET, ES, ZH, FR, DE, UK, TR, SR, IT) | EN | EN + RU (Phase 0); more via the i18n table |
| **OS support** | Debian 9–12, Ubuntu 18.04–24.04, CentOS 7, Alma 8, Rocky 8 | Debian 11/12, Ubuntu 22.04/24.04 (x86, ARM64) | Debian 12/13, Ubuntu 22.04/24.04 (x86_64, arm64) |
| **Licensing** | free *Standard* + paid *Extended* (support, white-label) | free, open source | undecided (PLAN.md §14) |

## What this changes in the plan

1. **Version targets for Phase 1**: PHP 7.4–8.5, MySQL 8.0/8.4, MariaDB 10.11/11.4/11.8 match what users of CloudPanel get today; Varnish 7.x.
2. **Things neither panel treats as a headline, which the plan already covers** (differentiators): git deploy with rollback, staging clones, restic backups with test restores, WAF, Docker catalogue, MCP server.
3. **Gaps in PLAN.md worth adding**:
   - an admin-level **events** page (CloudPanel "Events"); ExtraPanel's audit log + jobs cover it, it only needs a combined view;
   - **security recommendations** (FastPanel KB) — already planned as the security score;
   - **"support access"** (a time-limited, audited login for a hosting provider's support, FastPanel KB) — useful for the reseller/Full mode; not in PLAN.md;
   - **IDE access guidance** (PhpStorm over SSH/SFTP) as documentation, no new feature;
   - a **CLI for site-user context** (`clpctl` has root and site-user commands) — design `xp` so site users get a restricted subset.
4. **FastPanel ships Ai-bolit** as its malware scanner; ExtraPanel's ClamAV + YARA plan is a deliberate alternative.
5. **Decision unchanged**: pricing/licensing remains open; FastPanel's free-Standard/paid-Extended split is the closest precedent.

## To verify on trial installs (before designing each feature)

- FastPanel: which web servers and PHP versions are supported, FTP implementation, backup targets, exact role model.
- CloudPanel: `clpctl` command set, Varnish settings exposed per site, firewall rule model, backup scheduling.
- Both: how they lay out site users and directories (migration importers in Phase 4 depend on it).
