#!/usr/bin/env python3
"""A fake GitHub and Sigstore for the updater's CI harness (ADR 0009, "Testing it in CI").

    fake_release_server.py --dir DIR --release DIR --version V --port-file FILE
                           [--scenario-file FILE] [--log FILE] [--published-ago SECONDS]

HTTPS on 127.0.0.1 with the harness's test certificate (DIR/tls). A test build of Den Dash (feature
`updater-test-hooks`) sends every request for an allowed host here, with the real host in
`X-Den-Dash-Host`; this server routes on that header and the path, as the real hosts would answer:

- api.github.com: /repos/RobotDen/den-dash/releases (the GitHub API's list, with an ETag), and
  /repos/RobotDen/den-dash/attestations/sha256:<digest> (DIR/attestations/good or wrong);
- github.com: /RobotDen/den-dash/releases/download/v<V>/<asset>, a 302 to objects.githubusercontent.com,
  as GitHub answers;
- objects.githubusercontent.com: the asset itself (from --release);
- tuf-repo-cdn.sigstore.dev: DIR/tuf.

The scenario file (read on every request, so a case is switched without a restart) holds words, one or
more, separated by spaces or commas:

- good (or empty): every answer as above;
- wrong-identity: the attestations signed as another repository;
- wrong-checksum: the tarball's bytes changed, so it doesn't match SHA256SUMS;
- cut: the tarball's body stops halfway, with the full Content-Length announced;
- redirect-http: the asset links redirect to plain http://;
- redirect-host: the asset links redirect to a host not allowed;
- attest-unreachable: the attestations request redirects to a host not allowed;
- tuf-down: the TUF host answers 503;
- draft: the release is a draft; prerelease: it is a pre-release; young: published just now.
- release=NAME: the release served is --release's sibling directory NAME (same version; the
  `update run` cases' releases that misbehave, or have steps).

Every request is logged, one JSON line each, to --log: the case "Off: no requests made" reads it.
Standard library only.
"""

from __future__ import annotations

import argparse
import json
import ssl
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

REPO = "RobotDen/den-dash"
ASSET_HOST = "objects.githubusercontent.com"
ASSET_PATH = "/github-production-release-asset/"


def args() -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    p.add_argument(
        "--dir", required=True, type=Path, help="what update-harness gen wrote"
    )
    p.add_argument(
        "--release", required=True, type=Path, help="the fake release's assets"
    )
    p.add_argument("--version", required=True)
    p.add_argument("--port-file", required=True, type=Path)
    p.add_argument("--scenario-file", type=Path)
    p.add_argument("--log", type=Path)
    p.add_argument("--published-ago", type=int, default=7200)
    return p.parse_args()


A = args()
# The release's times are fixed when the server starts: a list made from the clock at each request
# would change every second, and so would its ETag, so an If-None-Match asked a moment later would
# get a 200 instead of a 304.
STARTED = time.time()
LOG_LOCK = threading.Lock()


def scenario() -> set[str]:
    if A.scenario_file is None or not A.scenario_file.exists():
        return set()
    return {w for w in A.scenario_file.read_text().replace(",", " ").split() if w}


def release_dir(s: set[str]) -> Path:
    """The release served: --release, or its sibling directory NAME for a scenario word release=NAME
    (the `update run` cases serve several releases of one version, one at a time)."""
    for w in s:
        if w.startswith("release="):
            name = w.split("=", 1)[1]
            d = A.release.parent / name
            if "/" in name or name in ("", ".", "..") or not d.is_dir():
                raise SystemExit(f"fake_release_server: no release {name!r}")
            return d
    return A.release


def assets(s: set[str]) -> list[Path]:
    d = release_dir(s)
    return sorted(p for p in d.iterdir() if p.is_file())


def releases_list(s: set[str]) -> bytes:
    ago = 0 if "young" in s else A.published_ago
    published = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(STARTED - ago))
    tag = f"v{A.version}"
    rel = {
        "id": 1,
        "tag_name": tag,
        "name": tag,
        "draft": "draft" in s,
        "prerelease": "prerelease" in s,
        "created_at": published,
        "published_at": None if "draft" in s else published,
        "html_url": f"https://github.com/{REPO}/releases/tag/{tag}",
        "assets": [
            {
                "name": a.name,
                "size": a.stat().st_size,
                "content_type": "application/octet-stream",
                "browser_download_url": f"https://github.com/{REPO}/releases/download/{tag}/{a.name}",
            }
            for a in assets(s)
        ],
    }
    return json.dumps([rel]).encode()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(
        self, *_: object
    ) -> None:  # quiet on stderr; --log has every request
        pass

    def note(self, host: str, status: int) -> None:
        if A.log is None:
            return
        line = json.dumps({"host": host, "path": self.path, "status": status}) + "\n"
        with LOG_LOCK, A.log.open("a") as f:
            f.write(line)

    def send(
        self,
        host: str,
        status: int,
        body: bytes = b"",
        headers: dict[str, str] | None = None,
        cut: bool = False,
    ) -> None:
        self.note(host, status)
        self.send_response(status)
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(body)))
        if cut:
            self.send_header("Connection", "close")
        self.end_headers()
        if self.command == "HEAD":
            return
        if cut:
            self.wfile.write(body[: len(body) // 2])
            self.wfile.flush()
            self.close_connection = True
            return
        self.wfile.write(body)

    def redirect(self, host: str, location: str) -> None:
        self.send(host, 302, headers={"Location": location})

    def do_HEAD(self) -> None:  # noqa: N802
        self.do_GET()

    def do_GET(self) -> None:  # noqa: N802
        host = self.headers.get("X-Den-Dash-Host", "")
        path = urlsplit(self.path).path
        s = scenario()
        if host == "api.github.com":
            return self.api(host, path, s)
        if host == "github.com":
            prefix = f"/{REPO}/releases/download/v{A.version}/"
            if not path.startswith(prefix):
                return self.send(host, 404)
            name = path[len(prefix) :]
            if "redirect-http" in s:
                return self.redirect(host, f"http://{ASSET_HOST}{ASSET_PATH}{name}")
            if "redirect-host" in s:
                return self.redirect(
                    host, f"https://not-allowed.example{ASSET_PATH}{name}"
                )
            return self.redirect(
                host, f"https://{ASSET_HOST}{ASSET_PATH}{name}?token=invented"
            )
        if host == ASSET_HOST:
            if not path.startswith(ASSET_PATH):
                return self.send(host, 404)
            f = release_dir(s) / path[len(ASSET_PATH) :]
            if "/" in path[len(ASSET_PATH) :] or not f.is_file():
                return self.send(host, 404)
            body = f.read_bytes()
            tarball = f.name.endswith(".tar.gz")
            if tarball and "wrong-checksum" in s:
                body = body[:-1] + bytes([body[-1] ^ 0xFF])
            return self.send(
                host,
                200,
                body,
                {"Content-Type": "application/octet-stream"},
                cut=tarball and "cut" in s,
            )
        if host == "tuf-repo-cdn.sigstore.dev":
            if "tuf-down" in s:
                return self.send(host, 503)
            f = (A.dir / "tuf" / path.lstrip("/")).resolve()
            if not f.is_file() or (A.dir / "tuf").resolve() not in f.parents:
                return self.send(host, 404)
            return self.send(
                host, 200, f.read_bytes(), {"Content-Type": "application/json"}
            )
        return self.send(host or "?", 421)

    def api(self, host: str, path: str, s: set[str]) -> None:
        if path == f"/repos/{REPO}/releases":
            body = releases_list(s)
            etag = '"' + str(abs(hash(body))) + '"'
            if self.headers.get("If-None-Match") == etag:
                return self.send(host, 304, headers={"ETag": etag})
            return self.send(
                host, 200, body, {"Content-Type": "application/json", "ETag": etag}
            )
        prefix = f"/repos/{REPO}/attestations/sha256:"
        if path.startswith(prefix):
            if "attest-unreachable" in s:
                return self.redirect(host, f"https://not-allowed.example{path}")
            digest = path[len(prefix) :]
            which = "wrong" if "wrong-identity" in s else "good"
            f = A.dir / "attestations" / which / f"{digest}.json"
            if not digest.isalnum() or not f.is_file():
                return self.send(
                    host,
                    404,
                    b'{"message":"Not Found"}',
                    {"Content-Type": "application/json"},
                )
            return self.send(
                host, 200, f.read_bytes(), {"Content-Type": "application/json"}
            )
        return self.send(host, 404)


def main() -> None:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(A.dir / "tls" / "server.pem", A.dir / "tls" / "server-key.pem")
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    A.port_file.write_text(str(server.server_address[1]))
    server.serve_forever()


if __name__ == "__main__":
    main()
