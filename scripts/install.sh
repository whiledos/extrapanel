#!/usr/bin/env bash
# ExtraPanel installer
#
#   curl -fsSL https://extrapanel.whiledo.xyz/install.sh | sudo bash
#
# Installs the panel and its root agent, verifies the release signature,
# starts both services and prints a one-time link to finish the setup in the
# browser. Nothing else (web server, PHP, databases) is installed until you
# choose it in the setup wizard.
#
#   sudo bash install.sh [options]
#   sudo bash install.sh uninstall [--purge] [-y]
#
# Options (each also settable by the environment variable in brackets):
#   --version X.Y.Z     install this version instead of the latest   [XP_VERSION]
#   --channel NAME      stable (default) or beta                     [XP_CHANNEL]
#   --port N            panel port, default 8443                     [XP_PORT]
#   --host NAME|IP      address shown in the setup link              [XP_HOST]
#   --base-url URL      release server or own https mirror (releases/<ver>/
#                       layout), default https://extrapanel.whiledo.xyz [XP_BASE_URL]
#   --local-dir DIR     install from a local release directory (offline)
#   --pubkey-file FILE  verify with this public key (private mirrors, tests)
#   --no-start          install but do not start the services
#   --dry-run           print what would be done, change nothing
#   -y, --yes           never ask questions
#
# Exit status is non-zero on any failure; a failed install can be re-run.

set -Eeuo pipefail

# Where releases come from: the project site. The project's Forgejo releases (REPO_URL as the
# base URL) are still understood.
DEFAULT_BASE_URL="https://extrapanel.whiledo.xyz"
REPO_URL="https://git.whiledo.xyz/whileAI/extrapanel"
API_URL="https://git.whiledo.xyz/api/v1/repos/whileAI/extrapanel"

# Ed25519 release-signing public key. Created once with scripts/gen-signing-key.sh;
# the matching private key lives only in the release pipeline's secret store.
XP_PUBKEY_PEM='-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEALQPbSmd+VZFt2FFB1qzURPbkW6nBCiA5nMrFf8/MbUs=
-----END PUBLIC KEY-----'

PANEL_USER="extrapanel"
OPT="/opt/extrapanel"
ETC="/etc/extrapanel"
VAR="/var/lib/extrapanel"
LOG="/var/log/extrapanel"

VERSION="${XP_VERSION:-}"
CHANNEL="${XP_CHANNEL:-stable}"
PORT="${XP_PORT:-8443}"
PUBLIC_HOST="${XP_HOST:-}"
BASE_URL="${XP_BASE_URL:-$DEFAULT_BASE_URL}"
LOCAL_DIR=""
PUBKEY_FILE=""
START=1
DRY_RUN=0
ASSUME_YES=0
ACTION="install"
PURGE=0

# ---- output ----------------------------------------------------------------------

if [ -t 1 ]; then B=$'\033[1m'; D=$'\033[2m'; G=$'\033[32m'; Y=$'\033[33m'; R=$'\033[31m'; Z=$'\033[0m'; else B=""; D=""; G=""; Y=""; R=""; Z=""; fi
log()  { printf '%s==>%s %s\n' "$G" "$Z" "$*"; }
note() { printf '    %s%s%s\n' "$D" "$*" "$Z"; }
warn() { printf '%swarning:%s %s\n' "$Y" "$Z" "$*" >&2; }
die()  { printf '%serror:%s %s\n' "$R" "$Z" "$*" >&2; exit 1; }

trap 'rc=$?; [ $rc -ne 0 ] && printf "%s%s failed (exit %s). Re-running is safe.%s\n" "$R" "$ACTION" "$rc" "$Z" >&2; rm -rf "${WORK:-}"; exit $rc' EXIT

# Every command that changes the system goes through run(), so --dry-run is honest.
run() {
  if [ "$DRY_RUN" = 1 ]; then printf '    [dry-run] %s\n' "$*"; return 0; fi
  "$@"
}

# ---- arguments -------------------------------------------------------------------

usage() { sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }

while [ $# -gt 0 ]; do
  case "$1" in
    install|uninstall) ACTION="$1" ;;
    --version)     VERSION="${2:?--version needs a value}"; shift ;;
    --channel)     CHANNEL="${2:?--channel needs a value}"; shift ;;
    --port)        PORT="${2:?--port needs a value}"; shift ;;
    --host)        PUBLIC_HOST="${2:?--host needs a value}"; shift ;;
    --base-url)    BASE_URL="${2:?--base-url needs a value}"; shift ;;
    --local-dir)   LOCAL_DIR="${2:?--local-dir needs a value}"; shift ;;
    --pubkey-file) PUBKEY_FILE="${2:?--pubkey-file needs a value}"; shift ;;
    --no-start)    START=0 ;;
    --dry-run)     DRY_RUN=1 ;;
    --purge)       PURGE=1 ;;
    -y|--yes)      ASSUME_YES=1 ;;
    -h|--help)     usage 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
  shift
done

# ---- validation (everything below ends up in files and commands) ------------------

case "$CHANNEL" in stable|beta) ;; *) die "channel must be stable or beta" ;; esac
[[ "$PORT" =~ ^[0-9]{2,5}$ ]] && [ "$PORT" -ge 1 ] && [ "$PORT" -le 65535 ] || die "invalid port: $PORT"
[ -z "$VERSION" ] || [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || die "invalid version: $VERSION"
[ -z "$PUBLIC_HOST" ] || [[ "$PUBLIC_HOST" =~ ^[A-Za-z0-9.:_-]+$ ]] || die "invalid host: $PUBLIC_HOST"
case "$BASE_URL" in https://*) ;; *) die "base URL must start with https://" ;; esac
BASE_URL="${BASE_URL%/}"
# the old Forgejo release source has its own layout
FORGEJO=0; [ "$BASE_URL" = "$REPO_URL" ] && FORGEJO=1

# ---- preflight -------------------------------------------------------------------

need() { command -v "$1" >/dev/null 2>&1 || die "'$1' is required but not installed"; }

preflight() {
  if [ "$DRY_RUN" = 0 ]; then
    [ "$(id -u)" -eq 0 ] || die "run as root: sudo bash install.sh"
    [ -d /run/systemd/system ] || die "systemd is required"
  else
    warn "dry run: root and systemd checks skipped"
  fi
  for c in tar sha256sum openssl install; do need "$c"; done
  # curl downloads the release and, afterwards, polls the panel's health endpoint
  if [ -z "$LOCAL_DIR" ] || [ "$DRY_RUN" = 0 ]; then need curl; fi
  if [ "$DRY_RUN" = 0 ]; then for c in useradd systemctl; do need "$c"; done; fi

  case "$(uname -m)" in
    x86_64|amd64)  ARCH="amd64" ;;
    aarch64|arm64) ARCH="arm64" ;;
    *) die "unsupported CPU architecture: $(uname -m) (x86_64 and arm64 are supported)" ;;
  esac

  if [ "${XP_SKIP_OS_CHECK:-0}" = 1 ]; then
    warn "OS check skipped (XP_SKIP_OS_CHECK=1)"
  elif [ ! -r /etc/os-release ]; then
    [ "$DRY_RUN" = 1 ] || die "cannot detect the operating system (/etc/os-release missing)"
    warn "dry run: no /etc/os-release here, OS check skipped"
  else
    # Read in a subshell: os-release defines VERSION, which would clobber ours.
    local os_id os_ver os_name
    os_id="$( . /etc/os-release; echo "${ID:-}" )"
    os_ver="$( . /etc/os-release; echo "${VERSION_ID:-}" )"
    os_name="$( . /etc/os-release; echo "${PRETTY_NAME:-$os_id $os_ver}" )"
    case "$os_id:$os_ver" in
      debian:12|debian:13|ubuntu:22.04|ubuntu:24.04) note "OS: $os_name, arch: $ARCH" ;;
      *) die "unsupported OS: $os_name. Supported: Debian 12/13, Ubuntu 22.04/24.04 (set XP_SKIP_OS_CHECK=1 to try anyway)" ;;
    esac
  fi
}

# ---- download and verify -----------------------------------------------------------

fetch() { # url dest
  curl -fsSL --proto '=https' --tlsv1.2 --retry 3 --connect-timeout 15 -o "$2" "$1" || die "download failed: $1"
}

verify_release() {
  WORK="$(mktemp -d)"
  local pub="$WORK/release.pub"
  if [ -n "$PUBKEY_FILE" ]; then cp "$PUBKEY_FILE" "$pub"; else printf '%s\n' "$XP_PUBKEY_PEM" > "$pub"; fi

  if [ -n "$LOCAL_DIR" ]; then
    [ -d "$LOCAL_DIR" ] || die "no such directory: $LOCAL_DIR"
    if [ -z "$VERSION" ]; then
      VERSION="$(ls "$LOCAL_DIR" | sed -n "s/^extrapanel-\(.*\)-linux-$ARCH\.tar\.gz$/\1/p" | sort -V | tail -n1)"
      [ -n "$VERSION" ] || die "no extrapanel-*-linux-$ARCH.tar.gz in $LOCAL_DIR"
    fi
    SRC="$LOCAL_DIR"
  else
    if [ -z "$VERSION" ]; then
      log "Looking up the latest $CHANNEL release"
      if [ "$FORGEJO" = 0 ]; then
        fetch "$BASE_URL/releases/$CHANNEL/latest" "$WORK/latest"
        VERSION="$(tr -d '[:space:]' < "$WORK/latest")"
      else
        # newest published release; the stable channel skips pre-releases
        local filter="draft=false"; [ "$CHANNEL" = stable ] && filter="$filter&pre-release=false"
        fetch "$API_URL/releases?limit=1&$filter" "$WORK/latest.json"
        VERSION="$(grep -o '"tag_name":"[^"]*"' "$WORK/latest.json" | head -n1 | cut -d'"' -f4)"
        VERSION="${VERSION#v}"
        [ -n "$VERSION" ] || die "no $CHANNEL release found at $REPO_URL/releases"
      fi
      [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || die "the server returned an invalid version: $VERSION"
    fi
    SRC="$WORK/dl"
    mkdir -p "$SRC"
    log "Downloading ExtraPanel $VERSION ($ARCH)"
    local f url
    for f in SHA256SUMS SHA256SUMS.sig "extrapanel-$VERSION-linux-$ARCH.tar.gz"; do
      if [ "$FORGEJO" = 0 ]; then url="$BASE_URL/releases/$VERSION/$f"; else url="$REPO_URL/releases/download/v$VERSION/$f"; fi
      fetch "$url" "$SRC/$f"
    done
  fi

  local tarball="extrapanel-$VERSION-linux-$ARCH.tar.gz"
  [ -f "$SRC/$tarball" ] || die "$tarball not found"

  log "Verifying the signature"
  # The signed file is the checksum list; the checksum list vouches for the tarball.
  openssl pkeyutl -verify -pubin -inkey "$pub" -rawin -in "$SRC/SHA256SUMS" -sigfile "$SRC/SHA256SUMS.sig" >/dev/null 2>&1 \
    || die "SIGNATURE CHECK FAILED for SHA256SUMS. Refusing to install."
  local expected actual
  expected="$(awk -v f="$tarball" '$2 == f || $2 == "*" f { print $1 }' "$SRC/SHA256SUMS")"
  [ -n "$expected" ] || die "$tarball is not listed in the signed SHA256SUMS"
  actual="$(sha256sum "$SRC/$tarball" | awk '{print $1}')"
  [ "$expected" = "$actual" ] || die "CHECKSUM MISMATCH for $tarball. Refusing to install."
  note "signature and checksum OK"

  STAGE="$WORK/stage"
  mkdir -p "$STAGE"
  tar -xzf "$SRC/$tarball" -C "$STAGE"
  for f in extrapanel extrapaneld xp systemd/extrapanel.service systemd/extrapaneld.service; do
    [ -f "$STAGE/$f" ] || die "release archive is incomplete: missing $f"
  done
}

# ---- system changes -----------------------------------------------------------------

detect_host() {
  [ -z "$PUBLIC_HOST" ] || return 0
  if command -v ip >/dev/null 2>&1; then
    PUBLIC_HOST="$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for (i=1;i<NF;i++) if ($i=="src") {print $(i+1); exit}}')"
  fi
  [ -n "$PUBLIC_HOST" ] || PUBLIC_HOST="$(hostname -I 2>/dev/null | awk '{print $1}')"
  [ -n "$PUBLIC_HOST" ] || { PUBLIC_HOST="localhost"; warn "could not detect the server address; the setup link will say 'localhost' (use --host)"; }
}

create_account() {
  if id "$PANEL_USER" >/dev/null 2>&1; then
    note "account $PANEL_USER exists"
  else
    log "Creating the $PANEL_USER account"
    run useradd --system --user-group --home-dir "$VAR" --no-create-home --shell /usr/sbin/nologin "$PANEL_USER"
  fi
}

install_files() {
  local rel="$OPT/releases/$VERSION"
  log "Installing ExtraPanel $VERSION"
  run install -d -m 0755 "$OPT" "$OPT/releases" "$rel"
  for f in extrapanel extrapaneld xp; do run install -m 0755 "$STAGE/$f" "$rel/$f"; done
  # `current` flips atomically, which is also how updates and rollbacks work.
  run ln -sfn "$rel" "$OPT/current.new"
  run mv -T "$OPT/current.new" "$OPT/current"
  run ln -sfn "$OPT/current/xp" /usr/local/bin/xp

  run install -d -m 0750 -o root -g "$PANEL_USER" "$ETC"
  # 0751: the web server (another user) must be able to walk through to $VAR/acme for Let's Encrypt;
  # execute without read lets it reach that one directory but not list anything else in here
  run install -d -m 0751 -o "$PANEL_USER" -g "$PANEL_USER" "$VAR"
  run install -d -m 0750 -o root -g root "$LOG"

  # Secrets key: created once, never replaced (it would orphan every stored secret).
  if [ ! -e "$ETC/master.key" ]; then
    log "Generating the master encryption key"
    if [ "$DRY_RUN" = 1 ]; then note "[dry-run] head -c 32 /dev/urandom | base64 > $ETC/master.key"
    else
      ( umask 077; head -c 32 /dev/urandom | base64 > "$ETC/master.key" )
      chown "$PANEL_USER:$PANEL_USER" "$ETC/master.key"
      chmod 0600 "$ETC/master.key"
    fi
  fi

  if [ ! -e "$ETC/config.toml" ]; then
    detect_host
    log "Writing $ETC/config.toml"
    if [ "$DRY_RUN" = 1 ]; then note "[dry-run] listen = \"0.0.0.0:$PORT\", public_host = \"$PUBLIC_HOST\""
    else
      cat > "$ETC/config.toml" <<EOF
# ExtraPanel configuration. Managed by you; the installer never overwrites it.
listen = "0.0.0.0:$PORT"
tls = true
public_host = "$PUBLIC_HOST"
EOF
      chown "root:$PANEL_USER" "$ETC/config.toml"
      chmod 0640 "$ETC/config.toml"
    fi
  else
    note "keeping existing $ETC/config.toml"
    PORT="$(sed -n 's/^listen *= *"[^"]*:\([0-9]*\)".*/\1/p' "$ETC/config.toml" | head -n1)"; PORT="${PORT:-8443}"
  fi

  # the agent verifies later updates with the same key the installer just used
  if [ "$DRY_RUN" = 1 ]; then note "[dry-run] install release.pub into $ETC"; else install -m 0644 "$WORK/release.pub" "$ETC/release.pub"; fi
  run install -m 0644 "$STAGE/systemd/extrapaneld.service" /etc/systemd/system/extrapaneld.service
  run install -m 0644 "$STAGE/systemd/extrapanel.service" /etc/systemd/system/extrapanel.service
  # keep the newest releases for rollback, drop the rest (never the active one)
  if [ "$DRY_RUN" = 0 ]; then
    local cur d
    cur="$(readlink -f "$OPT/current")"
    ls -1dt "$OPT"/releases/*/ 2>/dev/null | tail -n +4 | while read -r d; do
      [ "$(readlink -f "$d")" = "$cur" ] || rm -rf "$d"
    done
  fi
}

open_firewall() {
  if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q "^Status: active"; then
    log "Opening port $PORT in ufw"
    run ufw allow "$PORT/tcp" comment "ExtraPanel"
  elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
    log "Opening port $PORT in firewalld"
    run firewall-cmd --permanent --add-port="$PORT/tcp"
    run firewall-cmd --reload
  else
    note "no active ufw/firewalld found; make sure port $PORT is reachable"
  fi
}

start_services() {
  run systemctl daemon-reload
  run systemctl enable extrapaneld.service extrapanel.service
  if [ "$START" = 0 ]; then note "services enabled but not started (--no-start)"; return 0; fi
  log "Starting services"
  run systemctl restart extrapaneld.service
  run systemctl restart extrapanel.service
}

wait_healthy() {
  [ "$DRY_RUN" = 0 ] && [ "$START" = 1 ] || return 0
  local i
  for i in $(seq 1 30); do
    # the panel answers over HTTPS, or over plain HTTP when config.toml says tls = false
    if curl -ksf "https://127.0.0.1:$PORT/api/v1/health" >/dev/null 2>&1 || curl -sf "http://127.0.0.1:$PORT/api/v1/health" >/dev/null 2>&1; then return 0; fi
    sleep 1
  done
  warn "the panel did not answer on port $PORT within 30 seconds"
  warn "see: journalctl -u extrapanel -u extrapaneld --no-pager -n 50"
  return 1
}

issue_setup_link() {
  [ "$START" = 1 ] || { note "start the panel, then run: sudo xp setup-token"; return 0; }
  if [ "$DRY_RUN" = 1 ]; then
    note "[dry-run] xp setup-token"
    printf '\n%sExtraPanel %s would be installed. The setup link would be shown here.%s\n' "$B" "$VERSION" "$Z"
    return 0
  fi
  local out
  if out="$("$OPT/current/xp" setup-token 2>&1)"; then
    printf '\n%sExtraPanel %s is installed.%s\n\n%s\n' "$B" "$VERSION" "$Z" "$out"
    printf 'The browser will warn about the self-signed certificate until you set a domain for the panel.\n'
    printf 'Lost the link? Run: sudo xp setup-token\n\n'
  else
    # an administrator already exists (re-run / upgrade): no setup link needed
    printf '\n%sExtraPanel %s is installed.%s Open https://%s:%s/\n\n' "$B" "$VERSION" "$Z" "$PUBLIC_HOST" "$PORT"
  fi
}

# ---- uninstall ------------------------------------------------------------------------

do_uninstall() {
  [ "$DRY_RUN" = 1 ] || [ "$(id -u)" -eq 0 ] || die "run as root"
  if [ "$ASSUME_YES" = 0 ]; then
    printf 'This removes the ExtraPanel services and program files.\n'
    [ "$PURGE" = 1 ] && printf '%s--purge also deletes the panel database, settings and encryption key. Backups of them cannot be decrypted without the key.%s\n' "$R" "$Z"
    printf 'Web servers, databases and sites installed through the panel are NOT touched.\nContinue? [y/N] '
    local a; read -r a < /dev/tty || a=""
    case "$a" in y|Y|yes) ;; *) die "aborted" ;; esac
  fi
  log "Stopping services"
  run systemctl disable --now extrapanel.service extrapaneld.service || true
  run rm -f /etc/systemd/system/extrapanel.service /etc/systemd/system/extrapaneld.service
  run systemctl daemon-reload
  run rm -f /usr/local/bin/xp
  run rm -rf "$OPT"
  if [ "$PURGE" = 1 ]; then
    log "Deleting data (--purge)"
    run rm -rf "$ETC" "$VAR" "$LOG"
    id "$PANEL_USER" >/dev/null 2>&1 && run userdel "$PANEL_USER" || true
  else
    note "kept $ETC, $VAR and $LOG (use --purge to delete them)"
  fi
  log "ExtraPanel was removed"
}

# ---- main -----------------------------------------------------------------------------

main() {
  if [ "$ACTION" = "uninstall" ]; then do_uninstall; return; fi
  printf '%sExtraPanel installer%s\n' "$B" "$Z"
  preflight
  verify_release
  create_account
  install_files
  open_firewall
  start_services
  wait_healthy
  issue_setup_link
}

main "$@"
