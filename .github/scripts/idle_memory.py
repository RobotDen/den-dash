#!/usr/bin/env python3
"""Idle memory of the server alone, as a proxy for the Raspberry Pi measurement (docs/operations.md).

Usage: idle_memory.py BINARY [SETTLE_SECONDS] [JSON_OUT]

Starts the binary on a fresh data directory with the sample household, asks for the day board's
page once, as a kiosk would when it starts, then lets it sit idle and samples its resident memory
(VmRSS) every 5 seconds. Prints the last and the highest sample, adds them to the job summary
when GITHUB_STEP_SUMMARY is set, and writes them to JSON_OUT when given (CI keeps it as an artifact).
Linux only (reads /proc).

This is not the Pi number: no browser runs, and a CI runner is not a Pi. It shows what the server
itself holds, and whether a change moved it.
"""

from __future__ import annotations

import json
import os
import platform
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path


def rss_kib(pid: int) -> int:
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1])
    raise SystemExit("no VmRSS in /proc")


def main() -> None:
    binary = sys.argv[1]
    settle = int(sys.argv[2]) if len(sys.argv) > 2 else 120
    json_out = sys.argv[3] if len(sys.argv) > 3 else None
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    with tempfile.TemporaryDirectory() as tmp:
        proc = subprocess.Popen(
            [
                binary,
                "--data-dir",
                str(Path(tmp) / "data"),
                "--listen",
                f"127.0.0.1:{port}",
                "--fixture",
                "sample-household",
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            base = f"http://127.0.0.1:{port}"
            deadline = time.time() + 60
            while True:
                try:
                    urllib.request.urlopen(f"{base}/", timeout=2).close()
                    break
                except OSError:
                    if time.time() > deadline or proc.poll() is not None:
                        raise SystemExit("the server did not start") from None
                    time.sleep(0.25)
            # The day board's page, once, as a kiosk opening it would ask.
            try:
                urllib.request.urlopen(f"{base}/d/kitchen-panel", timeout=5).close()
            except OSError:
                pass
            samples = []
            end = time.time() + settle
            while time.time() < end:
                time.sleep(5)
                samples.append(rss_kib(proc.pid))
        finally:
            proc.terminate()
            proc.wait(timeout=30)
    last, high = samples[-1], max(samples)
    line = (
        f"Server idle RSS after {settle} s on {platform.machine()}: "
        f"{last / 1024:.1f} MiB (highest {high / 1024:.1f} MiB). "
        "A proxy, not the Pi number: no browser, not a Pi."
    )
    print(line)
    if json_out:
        result = {
            "format": "den-dash/idle-memory-proxy@1",
            "measured_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "commit": os.environ.get("GITHUB_SHA"),
            "machine": platform.machine(),
            "settle_s": settle,
            "memory": "RSS",
            "last_mib": round(last / 1024, 1),
            "highest_mib": round(high / 1024, 1),
            "note": "A proxy, not the Pi number: no browser, not a Pi.",
        }
        Path(json_out).write_text(json.dumps(result, indent=2) + "\n")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as f:
            f.write(f"### Idle memory (proxy)\n\n{line}\n")


if __name__ == "__main__":
    main()
