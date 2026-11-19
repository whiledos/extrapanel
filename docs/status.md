# Implementation status and what has been verified

Last updated 2026-11-19 (version 1.1.0). "Tested" means automated tests run the real code paths with a dry-run
command runner (the agent records the commands it would run). It does **not** mean the feature
ran against real nginx, apt, systemd or a real DNS server. Rows marked **VM** still need a pass on a
disposable Debian/Ubuntu VM before they touch production data.

## Phases

| Area | State | Verified how |
|---|---|---|
| Phase 0: workspace, RPC, jobs, auth, installer | done | tested; install and read-only calls checked on a Debian 13 VM |
| Sites: templates, accounts, PHP-FPM, Node/Python units | done | tested; real `nginx -t` on the golden configs |
| nginx, Apache drivers | done | golden + contract tests; nginx syntax **VM** for Apache |
| Caddy driver | done | golden + contract tests; `caddy validate` **VM** |
| nginx + Apache driver | done | contract tests; both servers' checks **VM** |
| OpenLiteSpeed driver | done, **least trusted** | directive spelling follows the documentation; `include` with a glob, `uds:/` addresses, `vhTemplate` mapping and `openlitespeed -t` are **VM** items |
| Default web server, moving sites | done | tested |
| HTTPS: self-signed, upload, Cloudflare Origin | done | tested |
| Let's Encrypt HTTP-01, renewal hook | done | arguments tested; real issuance **VM** |
| DNS-01 and wildcard certificates | done | arguments tested (`certbot-dns-cloudflare`); real issuance **VM** |
| Databases, files, cron, logs | done | tested through the dry-run agent |
| Firewall (ufw), fail2ban view, security audit | done | tested |
| Backups: local archives | done | tested |
| Backups: restic offsite (local, SFTP, S3) | done | arguments, secrets handling tested; a real repository **VM** |
| Git deploy, rollback, staging clone | done | tested |
| Docker catalogue | done | tested |
| WordPress tools | done | tested |
| Metrics history, alerts | done | tested |
| DNS: PowerDNS zones, records, automatic site records | done | zone rendering and validation tested; `pdnsutil load-zone` and port 53 **VM** |
| DNS: BIND as the alternative server | done | install, authoritative-only options, `named-checkzone` before use, `rndc reconfig`; only one of PowerDNS and BIND can be installed; real BIND on port 53 **VM** |
| Install preview (packages and versions from `apt-get -s install`) | done | tested; the real apt output format **VM** |
| Interface languages: English, Russian, Ukrainian | done | key and placeholder parity tested; wording reviewed by the author only |
| Cloudflare: DNS records, cache purge, Origin CA certificates | done | tested against a fake API; the real API **VM**; SRV/CAA records of Cloudflare zones are not supported |
| Malware scan and quarantine | done | tested; ClamAV optional; the heuristics are plain `grep -E` patterns |
| Traffic summaries from access logs | done | parser tested (combined format, Caddy JSON) |
| Web application firewall (ModSecurity + OWASP CRS), rate limits | done for nginx, Apache (firewall only), nginx + Apache | config rendering tested; Debian package paths under `/etc/modsecurity` and `/usr/share/modsecurity-crs` **VM** |
| Self-update with signature check, rollback, watchdog | done | tested with a fake release server; a real release **VM**; needs `/etc/extrapanel/release.pub` (written by the installer) |
| `xp` CLI | done | tested |
| MCP server | done | tested; follows the Streamable HTTP transport with JSON responses only (no SSE) |
| White-label | done | tested |
| AI log helper | done | tested against a fake; sends the excerpt to the Anthropic API only on request |

## Not built

Web terminal, passkeys (WebAuthn), mail (Phase 6), multi-server, plans/quotas/resellers,
importers for FastPanel/CloudPanel/cPanel, plugins, Coraza and CrowdSec, geo-blocking,
GeoIP in the traffic summaries, restore-as-new-site and scheduled test restores
(`Check` reads back a 5 % sample instead), the documentation site and load tests (Phase 5).

## Decisions still open

Licensing model, final domain, production signing key (the VM uses a test key).

## Known limits worth knowing

* Package installs (`apt-get`) run in a transient systemd unit (`systemd-run --wait --pipe`), not inside the agent's own sandbox: under the agent's seccomp filters and no-new-privileges apt's download methods died with "signal 31" and nothing installed. That fix is **VM** untested.

* OpenLiteSpeed, Caddy and Apache cannot do everything nginx does; the capability matrix
  (Settings, About) and the errors the drivers raise say what, and the UI hides those options.
* Quarantine renames a file and removes its permissions as the site's own account (so it can only
  touch that account's files); a compromised site process can undo it. Use it to stop an
  infection spreading, not as proof of cleanup.
* The offsite backup includes database dumps made with `mysqldump` / `pg_dump` on the server;
  dumps are removed after each run.
* `xp user reset-password` and friends need root and act on the database directly.
