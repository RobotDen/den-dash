#!/usr/bin/env bash
# Regression test for packaging/install.sh: an https download must never follow a redirect to plain http.
#   test-installer-tls.sh <release dir holding den-dash-<target>.tar.gz and SHA256SUMS>
# Serves the directory over TLS (self-signed, trusted only for this test through CURL_CA_BUNDLE) and
# over plain http; one TLS path redirects every request to the http server.
set -euo pipefail
rel=$(cd "$1" && pwd)
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$tmp"' EXIT

openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=127.0.0.1" \
  -addext "subjectAltName=IP:127.0.0.1" -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>/dev/null

cat > "$tmp/serve.py" <<'PY'
import functools, http.server, ssl, sys, threading
rel, cert, key = sys.argv[1:4]
Plain = functools.partial(http.server.SimpleHTTPRequestHandler, directory=rel)
class Tls(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a, **k):
        super().__init__(*a, directory=rel, **k)
    def do_GET(self):
        if self.path.startswith("/redirect/"):
            self.send_response(302)
            self.send_header("Location", "http://127.0.0.1:%d/%s" % (plain.server_port, self.path[len("/redirect/"):]))
            self.end_headers()
            return
        if self.path.startswith("/direct/"):
            self.path = "/" + self.path[len("/direct/"):]
        super().do_GET()
    def log_message(self, *a):
        pass
plain = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Plain)
tls = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Tls)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(cert, key)
tls.socket = ctx.wrap_socket(tls.socket, server_side=True)
print(tls.server_port, flush=True)
threading.Thread(target=plain.serve_forever, daemon=True).start()
tls.serve_forever()
PY
python3 "$tmp/serve.py" "$rel" "$tmp/cert.pem" "$tmp/key.pem" > "$tmp/port" &
for _ in $(seq 1 50); do [ -s "$tmp/port" ] && break; sleep 0.1; done
port=$(head -1 "$tmp/port")
export CURL_CA_BUNDLE="$tmp/cert.pem"

echo "== https without a redirect installs"
sh "$root/packaging/install.sh" --base-url "https://127.0.0.1:$port/direct" --prefix "$tmp/ok" --no-service
"$tmp/ok/bin/den-dash" --version

echo "== https redirected to http is refused"
if sh "$root/packaging/install.sh" --base-url "https://127.0.0.1:$port/redirect" --prefix "$tmp/bad" --no-service; then
  echo "FAIL: the installer followed an https to http redirect" >&2
  exit 1
fi
test ! -e "$tmp/bad/bin/den-dash"
echo "ok: refused, nothing installed"
