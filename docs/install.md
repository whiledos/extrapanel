# Installing ExtraPanel

ExtraPanel runs on **Linux with systemd**. The installer puts only the panel and its root agent
on the server; the web server, PHP, databases and the rest are installed later from the panel's
setup wizard or with `xp stack install`.

## Supported systems

| System | x86_64 | arm64 |
|---|---|---|
| Debian 12 (bookworm) | yes | yes |
| Debian 13 (trixie) | yes | yes |
| Ubuntu 22.04 LTS | yes | yes |
| Ubuntu 24.04 LTS | yes | yes |

Requirements: root access, systemd and these tools, which most images already have:
`curl`, `tar`, `openssl`, `sha256sum`, `install`, `useradd`, `systemctl`.

On a very minimal image install them first:

```bash
apt-get update && apt-get install -y curl ca-certificates openssl tar
```

## Quick install (Debian and Ubuntu)

```bash
curl -fsSL "https://git.whiledo.xyz/api/v1/repos/whileAI/extrapanel/raw/scripts/install.sh?ref=main" | sudo bash
```

The script and the releases come from this project's Forgejo
(`https://git.whiledo.xyz/whileAI/extrapanel/releases`); no other server is involved. To install an
exact version, use its tag in the script URL (`?ref=v0.1.2`) and add `--version 0.1.2`.

The installer downloads the release, **verifies its Ed25519 signature and checksum** (it refuses to
install anything that does not verify), creates the `extrapanel` account, installs the services,
opens the panel port in the firewall and prints a one-time link to create the first administrator.

The panel listens on port **8443** with a self-signed certificate, so the browser warns about it
until you give the panel a domain (see [A domain for the panel](#a-domain-for-the-panel)).
Lost the link? Run `sudo xp setup-token`.

Re-running the installer is safe: it upgrades in place and never overwrites
`/etc/extrapanel/config.toml` or the master key.

## Installing on different systems

### Debian 12 or 13, Ubuntu 22.04 or 24.04 on a VPS

The quick install above. Pick the address shown in the setup link with `--host` if the server has
several addresses or sits behind NAT:

```bash
curl -fsSL "https://git.whiledo.xyz/api/v1/repos/whileAI/extrapanel/raw/scripts/install.sh?ref=main" | sudo bash -s -- --host 203.0.113.10
```

### ARM servers (arm64 / aarch64)

Same command. The installer detects the CPU and downloads the `linux-arm64` build. This covers ARM
VPS plans and a Raspberry Pi running a 64-bit Debian or Ubuntu. 32-bit ARM is not supported.

### A different port

```bash
curl -fsSL "https://git.whiledo.xyz/api/v1/repos/whileAI/extrapanel/raw/scripts/install.sh?ref=main" | sudo bash -s -- --port 9443
```

Use a port that is not 80 or 443: nginx and the other web servers need those for your sites.

### Behind a cloud firewall

The installer opens the port in `ufw` or `firewalld` when one of them is active. A firewall at the
provider (security groups, the hosting panel) is not visible to it: allow the panel port there
yourself. For sites you also need ports 80 and 443.

### Offline or private mirror

On a machine with internet access, download a release directory (it holds
`extrapanel-<version>-linux-<arch>.tar.gz`, `SHA256SUMS` and `SHA256SUMS.sig`), copy it to the
server and run:

```bash
sudo bash install.sh --local-dir /path/to/release
```

To use your own HTTPS mirror of the release tree (and, if you sign releases with your own key, that
key):

```bash
sudo bash install.sh --base-url https://mirror.example.com --pubkey-file /path/to/release.pub
```

### A test run without changes

```bash
sudo bash install.sh --dry-run
```

prints every step and changes nothing.

### Other Linux distributions

Fedora, RHEL, Rocky, AlmaLinux, Arch, Alpine and openSUSE are **not supported**: the installer
stops with "unsupported OS". The panel itself is a static binary, but its stack installer uses `apt`,
so components such as nginx, PHP and certbot cannot be installed from the panel there.
If you only want to try the panel itself on another systemd distribution, you can bypass the check:

```bash
curl -fsSL "https://git.whiledo.xyz/api/v1/repos/whileAI/extrapanel/raw/scripts/install.sh?ref=main" | sudo XP_SKIP_OS_CHECK=1 bash
```

This is untested and unsupported.

### Containers, WSL, Windows and macOS

- **Docker and LXC without systemd:** not supported, the installer needs systemd.
- **WSL2:** works for trying the panel if the distribution is Ubuntu 22.04 or 24.04 with systemd
  enabled (`systemd=true` in `/etc/wsl.conf`). Not meant for production.
- **Windows and macOS servers:** not supported. To develop on them, run the panel in development
  mode; see [architecture.md](architecture.md#development).

## All installer options

| Option | Environment variable | Meaning |
|---|---|---|
| `--version X.Y.Z` | `XP_VERSION` | install this version instead of the latest |
| `--channel NAME` | `XP_CHANNEL` | `stable` (default) or `beta` |
| `--port N` | `XP_PORT` | panel port, default 8443 |
| `--host NAME\|IP` | `XP_HOST` | address shown in the setup link |
| `--base-url URL` | `XP_BASE_URL` | release mirror (must be `https://`) |
| `--local-dir DIR` | | install from a local release directory (offline) |
| `--pubkey-file FILE` | | verify with this public key (private mirrors, tests) |
| `--no-start` | | install but do not start the services |
| `--dry-run` | | print what would be done, change nothing |
| `-y`, `--yes` | | never ask questions |

Environment-only: `XP_SKIP_OS_CHECK=1` skips the supported-system check.

## After the install

1. Open the setup link and create the administrator (turn on two-factor authentication there).
2. Pick the web server and PHP versions in the wizard, or later with `sudo xp stack list` and
   `sudo xp stack install nginx`.
3. Check the installation any time with `sudo xp doctor` and `sudo xp status`.

Files: programs in `/opt/extrapanel`, settings in `/etc/extrapanel` (`config.toml`, the master key,
the release public key), data in `/var/lib/extrapanel`, logs in `/var/log/extrapanel`.

### Plain HTTP instead of the self-signed certificate

In `/etc/extrapanel/config.toml`:

```toml
listen = "0.0.0.0:8443"
tls = false
public_host = "203.0.113.10"
```

then `sudo systemctl restart extrapanel`. Passwords then travel unencrypted, so use this only on a
private network or behind a TLS proxy.

### A domain for the panel

Settings → About → **Panel address**: type a domain that already points at the server (an A record)
and an email for Let's Encrypt. The panel creates a proxy site in front of itself, requests the
certificate and renews it by itself, so the panel opens at `https://panel.example.com/` without a
port. Ports 80 and 443 must be reachable from the internet for the certificate. Afterwards you can
close the panel port or bind it to the loopback address (`listen = "127.0.0.1:8443"`).

## Updating and rolling back

From the panel (Settings → About → Updates) or the command line:

```bash
sudo xp update
sudo xp rollback
```

Updates come from the Forgejo releases of this project, the same place as the installer (a private
mirror can be set in Settings → About → Updates). They are verified with the key in `/etc/extrapanel/release.pub`, the database is copied first and
a watchdog returns to the previous release if the new one does not become healthy.

## Uninstalling

```bash
sudo bash install.sh uninstall            # removes the programs and services
sudo bash install.sh uninstall --purge    # also deletes the panel database, settings and key
```

Web servers, databases and sites installed through the panel are not touched. A backup made by the
panel cannot be decrypted without the master key, so keep a copy before using `--purge`.

## Building a release yourself

For a private installation or a fork. You need Rust, Node.js, and `zig` with `cargo-zigbuild`.

```bash
# 1. the web UI (embedded into the panel binary)
cd web && npm ci && npm run build && cd ..

# 2. static Linux binaries
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo install --locked cargo-zigbuild
cargo zigbuild --release --target x86_64-unknown-linux-musl  -p extrapanel -p extrapaneld -p xp
cargo zigbuild --release --target aarch64-unknown-linux-musl -p extrapanel -p extrapaneld -p xp

# 3. a signing key (once), then package and sign
scripts/gen-signing-key.sh xp-release
mkdir -p bins/amd64 bins/arm64
cp target/x86_64-unknown-linux-musl/release/{extrapanel,extrapaneld,xp}  bins/amd64/
cp target/aarch64-unknown-linux-musl/release/{extrapanel,extrapaneld,xp} bins/arm64/
XP_SIGNING_KEY_FILE=xp-release.key scripts/make-release.sh 0.1.2 bins release/0.1.2
```

Install it with `--local-dir release/0.1.2 --pubkey-file xp-release.pub`. The private key signs every
release and every update: keep it offline and never commit it. The public key embedded in
`scripts/install.sh` must be the half of the key that signs your releases.
