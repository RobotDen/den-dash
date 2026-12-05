#!/usr/bin/env python3
"""Operations drill: upgrade a real published install, then export, wipe and restore it.

Usage: ops_drill.py OLD_BINARY NEW_BINARY

CI runs it from each published baseline (v0.1.0-alpha.1, v0.1.0-beta.1).

1. The old build sets up a data directory from the sample household and serves it once. A build
   that pairs screens (schema 6 on) is also used the way a household uses it: the admin signs in
   with a code, pairs a screen with the kitchen panel, gives the panel a PIN and binds a service
   with a secret (a Home Assistant token), all through its own pages.
2. The new build opens the same directory (applying every newer migration in order) and exports
   it. Nothing the old build wrote may be missing, the paired screen, PIN and secret included, and
   the schema version must be the new one.
3. The directory is wiped and the export restored into it. The data must be the same again, without
   the paired screens, PINs and secrets an export leaves out, and the new build must serve it.

Only the standard library is used. Data is the invented sample household.
"""

from __future__ import annotations

import http.client
import re
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path

# What must survive an upgrade and a restore, by table: the rows' identifying columns.
KEPT = {
    "places": "id",
    "people": "id",
    "displays": "id",
    "scenes": "display, id",
    "lists": "id",
    "machines": "id",
    "bindings": "id",
}

# What an upgrade keeps but an export leaves out (docs/operations.md): paired screens, PINs and
# secret settings. Checked after the upgrade, and checked absent after the restore.
UPGRADE_ONLY = {
    "display_devices": "SELECT token_hash, display FROM display_devices",
    "pins": "SELECT id, pin FROM displays WHERE pin IS NOT NULL",
    "secrets": "SELECT id, settings FROM bindings WHERE settings LIKE '%invented-drill-token%'",
}

# The pairing tables arrived with schema 6 (v0.1.0-beta.1).
PAIRING_SCHEMA = 6
DISPLAY = "kitchen-panel"
PIN = "2468"
TOKEN = "invented-drill-token"


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Server:
    """The binary serving a data directory, until stop()."""

    def __init__(self, binary: str, data: Path, *extra: str) -> None:
        self.port = free_port()
        self.proc = subprocess.Popen(
            [
                binary,
                "--data-dir",
                str(data),
                "--listen",
                f"127.0.0.1:{self.port}",
                *extra,
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        deadline = time.time() + 60
        while time.time() < deadline:
            if self.proc.poll() is not None:
                raise SystemExit(
                    f"{binary} exited: {self.proc.stderr.read().decode()[-2000:]}"
                )
            try:
                self.request("GET", "/")
                return
            except OSError:
                time.sleep(0.25)
        self.stop()
        raise SystemExit(f"{binary} did not answer within 60 s")

    def request(
        self,
        method: str,
        path: str,
        form: dict[str, str] | None = None,
        cookies: str = "",
    ) -> tuple[int, dict[str, list[str]], str]:
        """One request, redirects not followed: (status, headers by lower-case name, body)."""
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        host = f"127.0.0.1:{self.port}"
        headers = {"Host": host}
        if cookies:
            headers["Cookie"] = cookies
        body = None
        if form is not None:
            body = "&".join(
                f"{k}={urllib.parse.quote(v, safe='')}" for k, v in form.items()
            )
            headers["Content-Type"] = "application/x-www-form-urlencoded"
            headers["Origin"] = f"http://{host}"
        try:
            conn.request(method, path, body=body, headers=headers)
            res = conn.getresponse()
            got: dict[str, list[str]] = {}
            for k, v in res.getheaders():
                got.setdefault(k.lower(), []).append(v)
            return res.status, got, res.read().decode(errors="replace")
        finally:
            conn.close()

    def stop(self) -> None:
        self.proc.terminate()
        self.proc.wait(timeout=30)


def cookies_from(headers: dict[str, list[str]]) -> dict[str, str]:
    out = {}
    for c in headers.get("set-cookie", []):
        name, _, rest = c.partition("=")
        out[name.strip()] = rest.split(";", 1)[0]
    return out


def as_cookie_header(jar: dict[str, str]) -> str:
    return "; ".join(f"{k}={v}" for k, v in jar.items() if v)


def use_like_a_household(binary: str, data: Path) -> None:
    """Through the old build's own pages: sign in, pair a screen, set a PIN, bind with a secret."""
    out = run(binary, "--data-dir", str(data), "admin", "code")
    codes = re.findall(r"\b[0-9a-f]{8,}\b", out)
    if not codes:
        raise SystemExit("the old build printed no admin code")
    srv = Server(binary, data)
    try:
        status, headers, _ = srv.request("POST", "/admin", {"code": codes[-1]})
        admin = cookies_from(headers)
        if status != 303 or not admin:
            raise SystemExit(f"signing in on the old build: HTTP {status}")
        admin_cookie = as_cookie_header(admin)

        # A screen opens the display and is shown a code; the admin enters it; the screen comes back.
        status, headers, page = srv.request("GET", f"/d/{DISPLAY}")
        screen = cookies_from(headers)
        shown = re.search(r'class="pair-code">([0-9A-Za-z-]+)<', page)
        if not shown or not screen:
            raise SystemExit(f"the old build showed no pairing code (HTTP {status})")
        status, _, body = srv.request(
            "POST",
            f"/settings/displays/{DISPLAY}/pair",
            {"code": shown.group(1).replace("-", "")},
            admin_cookie,
        )
        if status >= 400:
            raise SystemExit(f"entering the pairing code: HTTP {status}: {body[-300:]}")
        status, headers, _ = srv.request(
            "GET", f"/d/{DISPLAY}", cookies=as_cookie_header(screen)
        )
        if status != 303:
            raise SystemExit(f"the screen did not pair: HTTP {status}")

        status, _, body = srv.request(
            "POST", f"/settings/displays/{DISPLAY}/pin", {"pin": PIN}, admin_cookie
        )
        if status >= 400:
            raise SystemExit(f"setting the PIN: HTTP {status}: {body[-300:]}")

        status, _, body = srv.request(
            "POST",
            "/settings/bind",
            {
                "capability": "weather",
                "provider": "home-assistant/hub",
                "editing": "",
                "id": "weather-hub",
                "label": "Home Assistant",
                "s_address": "http://homeassistant.example:8123",
                "s_token": TOKEN,
            },
            admin_cookie,
        )
        if status != 303:
            raise SystemExit(f"binding Home Assistant: HTTP {status}: {body[-300:]}")
    finally:
        srv.stop()


def upgrade_only(db: Path) -> dict[str, list[tuple]]:
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    try:
        return {k: sorted(con.execute(q).fetchall()) for k, q in UPGRADE_ONLY.items()}
    finally:
        con.close()


def serve_once(binary: str, data: Path, *extra: str) -> None:
    """Start the binary, wait until it answers, then stop it."""
    port = free_port()
    proc = subprocess.Popen(
        [binary, "--data-dir", str(data), "--listen", f"127.0.0.1:{port}", *extra],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        deadline = time.time() + 60
        while time.time() < deadline:
            if proc.poll() is not None:
                raise SystemExit(
                    f"{binary} exited: {proc.stderr.read().decode()[-2000:]}"
                )
            try:
                with urllib.request.urlopen(
                    f"http://127.0.0.1:{port}/", timeout=2
                ) as r:
                    if r.status < 500:
                        return
            except OSError:
                time.sleep(0.25)
        raise SystemExit(f"{binary} did not answer within 60 s")
    finally:
        proc.terminate()
        proc.wait(timeout=30)


def snapshot(db: Path) -> tuple[int, dict[str, list[tuple]]]:
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    try:
        version = con.execute("PRAGMA user_version").fetchone()[0]
        tables = {
            r[0]
            for r in con.execute("SELECT name FROM sqlite_master WHERE type = 'table'")
        }
        rows = {
            t: sorted(con.execute(f"SELECT {cols} FROM {t}").fetchall())  # noqa: S608
            for t, cols in KEPT.items()
            if t in tables
        }
        return version, rows
    finally:
        con.close()


def run(*cmd: str) -> str:
    out = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if out.returncode != 0:
        raise SystemExit(f"{' '.join(cmd)} failed:\n{out.stdout}{out.stderr}")
    return out.stdout


def export_schema(export: Path) -> int:
    with sqlite3.connect(f"file:{export}?mode=ro", uri=True) as con:
        return int(
            con.execute(
                "SELECT value FROM export_info WHERE key = 'schema'"
            ).fetchone()[0]
        )


def main() -> None:
    old, new = sys.argv[1], sys.argv[2]
    with tempfile.TemporaryDirectory() as tmp:
        data = Path(tmp) / "data"
        db = data / "den-dash.db"

        serve_once(old, data, "--fixture", "sample-household")
        old_version, old_rows = snapshot(db)
        counts = ", ".join(f"{t} {len(r)}" for t, r in old_rows.items())
        print(f"old build: schema {old_version}, {counts}")
        if not old_rows.get("displays"):
            raise SystemExit(
                "the old build wrote no displays: the drill would prove nothing"
            )
        used = old_version >= PAIRING_SCHEMA
        if used:
            use_like_a_household(old, data)
            old_version, old_rows = snapshot(db)
            old_extra = upgrade_only(db)
            if not all(old_extra.values()):
                raise SystemExit(
                    f"the old build didn't keep what was done on it: {old_extra}"
                )
            print(
                "old build, used: a screen paired, a PIN set, a service bound with a secret"
            )

        # An export with the new build before upgrading must leave the old install as it is: an
        # older server may still be running on it.
        export = Path(tmp) / "export.db"
        print(run(new, "--data-dir", str(data), "export", "--to", str(export)), end="")
        if (
            snapshot(db) != (old_version, old_rows)
            or export_schema(export) != old_version
        ):
            raise SystemExit(
                "exporting changed the install, or exported another schema"
            )

        # The upgrade: the new build serves the old directory.
        serve_once(new, data)
        new_version, upgraded = snapshot(db)
        # Upgraded to the new build's own schema, whatever the baseline: what a fresh directory gets.
        fresh = Path(tmp) / "fresh"
        serve_once(new, fresh, "--fixture", "sample-household")
        current, _ = snapshot(fresh / "den-dash.db")
        if new_version != current or new_version < old_version:
            raise SystemExit(
                f"schema after the upgrade is {new_version} (old {old_version}, current {current})"
            )
        for table, rows in old_rows.items():
            if upgraded.get(table) != rows:
                raise SystemExit(
                    f"{table} changed in the upgrade: {rows} -> {upgraded.get(table)}"
                )
        if used and upgrade_only(db) != old_extra:
            raise SystemExit(
                "the paired screen, the PIN or the secret changed in the upgrade"
            )
        print(
            f"upgrade: schema {old_version} -> {new_version}"
            + (", no newer migration" if new_version == old_version else "")
            + ", nothing lost"
        )

        # Wipe, and restore the export taken before the upgrade: the restore migrates it the same.
        for p in sorted(data.rglob("*"), reverse=True):
            p.unlink() if p.is_file() or p.is_symlink() else p.rmdir()
        data.rmdir()
        print(run(new, "--data-dir", str(data), "restore", str(export)), end="")
        restored_version, restored = snapshot(db)
        if restored_version != new_version or restored != upgraded:
            raise SystemExit("the restore differs from the upgraded install")
        if used and any(upgrade_only(db).values()):
            raise SystemExit(
                "the export carried a paired screen, a PIN or a secret it should leave out"
            )
        serve_once(new, data)
        print("export, wipe, restore: the same data, and it serves")


if __name__ == "__main__":
    main()
