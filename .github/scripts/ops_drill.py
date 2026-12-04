#!/usr/bin/env python3
"""Operations drill: upgrade a real milestone-0 install, then export, wipe and restore it.

Usage: ops_drill.py OLD_BINARY NEW_BINARY

1. The old build (the published v0.1.0-alpha.1) sets up a data directory from the sample
   household and serves it once.
2. The new build opens the same directory (applying every newer migration in order) and exports
   it. Nothing the old build wrote may be missing, and the schema version must be the new one.
3. The directory is wiped and the export restored into it. The data must be the same again, and
   the new build must serve it.

Only the standard library is used. Data is the invented sample household.
"""

from __future__ import annotations

import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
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


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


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
        if new_version <= old_version:
            raise SystemExit(
                f"schema after the upgrade is {new_version} (old {old_version})"
            )
        for table, rows in old_rows.items():
            if upgraded.get(table) != rows:
                raise SystemExit(
                    f"{table} changed in the upgrade: {rows} -> {upgraded.get(table)}"
                )
        print(f"upgrade: schema {old_version} -> {new_version}, nothing lost")

        # Wipe, and restore the export taken before the upgrade: the restore migrates it the same.
        for p in sorted(data.rglob("*"), reverse=True):
            p.unlink() if p.is_file() or p.is_symlink() else p.rmdir()
        data.rmdir()
        print(run(new, "--data-dir", str(data), "restore", str(export)), end="")
        restored_version, restored = snapshot(db)
        if restored_version != new_version or restored != upgraded:
            raise SystemExit("the restore differs from the upgraded install")
        serve_once(new, data)
        print("export, wipe, restore: the same data, and it serves")


if __name__ == "__main__":
    main()
