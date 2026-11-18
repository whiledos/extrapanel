#!/usr/bin/env bash
# Runs the real `nginx -t` over every golden configuration the nginx driver
# renders (crates/xp-webserver/tests/golden/*.golden).
#
# The golden files are produced with the layout root /srv/xp; this script
# materialises each one under a temp directory, adds throw-away certificates
# and a minimal nginx.conf that includes the panel's main.conf, then lets nginx
# judge the result. Needs: nginx, openssl, a Linux box (CI: `apt install nginx`).
#
#   bash tests/nginx-syntax.sh
set -uo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
GOLDEN="$REPO/crates/xp-webserver/tests/golden"
command -v nginx >/dev/null || { echo "nginx is not installed" >&2; exit 2; }
NGINX="$(command -v nginx)"
HAS_H3=0; "$NGINX" -V 2>&1 | grep -q http_v3_module && HAS_H3=1

fail=0; pass=0; skipped=0

# Materialise "### path (mode NNN)" sections of a golden file below $2.
materialise() { # golden-file root
  local file="$1" root="$2" out=""
  while IFS= read -r line; do
    if [[ "$line" =~ ^\#\#\#\ (.+)\ \(mode\ [0-7]+\)$ ]]; then
      out="$root/etc/nginx/extrapanel/${BASH_REMATCH[1]}"
      mkdir -p "$(dirname "$out")"; : > "$out"
    elif [ -n "$out" ]; then
      printf '%s\n' "${line//\/srv\/xp/$root}" >> "$out"
    fi
  done < "$file"
}

for golden in "$GOLDEN"/*.golden; do
  name="$(basename "$golden" .golden)"
  [ "$name" = "global_files" ] && continue
  if [ "$HAS_H3" = 0 ] && grep -q 'listen 443 quic' "$golden"; then
    echo "SKIP $name (this nginx has no HTTP/3 module)"; skipped=$((skipped + 1)); continue
  fi

  T="$(mktemp -d)"
  materialise "$GOLDEN/global_files.golden" "$T"
  materialise "$golden" "$T"
  # the "### htpasswd/..." section of a golden file belongs next to the sites
  mkdir -p "$T/var/log/extrapanel/sites/example-com" "$T/var/cache/extrapanel/example-com" \
           "$T/var/lib/extrapanel/acme" "$T/etc/extrapanel/ssl/example-com" "$T/tmp"
  openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=example.com" \
    -keyout "$T/etc/extrapanel/ssl/example-com/privkey.pem" -out "$T/etc/extrapanel/ssl/example-com/fullchain.pem" 2>/dev/null
  cp "$T/etc/extrapanel/ssl/example-com/fullchain.pem" "$T/etc/extrapanel/ssl/cloudflare-origin-pull-ca.pem"

  cat > "$T/nginx.conf" <<EOF
pid $T/nginx.pid;
error_log $T/error.log;
events {}
http {
    access_log off;
    client_body_temp_path $T/tmp/body;
    proxy_temp_path $T/tmp/proxy;
    fastcgi_temp_path $T/tmp/fastcgi;
    uwsgi_temp_path $T/tmp/uwsgi;
    scgi_temp_path $T/tmp/scgi;
    include $T/etc/nginx/extrapanel/main.conf;
}
EOF
  # `include fastcgi_params;` resolves next to nginx.conf
  cp /etc/nginx/fastcgi_params "$T/fastcgi_params" 2>/dev/null || : > "$T/fastcgi_params"

  if out="$("$NGINX" -t -c "$T/nginx.conf" 2>&1)"; then
    echo "PASS $name"; pass=$((pass + 1))
  else
    echo "FAIL $name"; echo "$out" | sed 's/^/     /'; fail=$((fail + 1))
  fi
  rm -rf "$T"
done

echo
echo "passed: $pass, failed: $fail, skipped: $skipped"
[ "$fail" -eq 0 ]
