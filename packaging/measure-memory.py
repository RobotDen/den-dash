#!/usr/bin/env python3
"""Measure Den Dash's idle memory on a device, by the method in docs/operations.md ("Memory on a Raspberry Pi").

Usage (on the device, once the day board shows data; root, to read the service's memory):

    sudo python3 measure-memory.py [--settle 600] [--interval 60] [--readings 3] [--json FILE]

Waits --settle seconds, then takes --readings readings --interval seconds apart and keeps the worst of each:
the highest Den Dash and browser memory, the lowest available memory. Memory is PSS (proportional set size,
from /proc/PID/smaps_rollup): pages shared between processes are split between them, so the browser's many
processes can be summed without counting shared pages twice, as summed RSS would.

  - Den Dash: the one process named den-dash (or --server-pid).
  - The browser: every process named chromium, chromium-browser or chrome (or --browser NAME), and every
    process those started, summed.
  - The system: MemTotal and MemAvailable from /proc/meminfo.

Prints one result line and writes the same numbers, with the versions, to a JSON file. Prints nothing that
names the device beyond its model (no hostname, serial or addresses). Linux only. Python 3.9 or newer, standard
library only. Exits 0 when it measured (pass or not), 2 when it could not.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Set

PROC = Path("/proc")
DEFAULT_BROWSERS = ("chromium", "chromium-browser", "chrome")
SERVER_LIMIT_MIB = 64
AVAILABLE_MIN_MIB = 512


class MeasureError(Exception):
    pass


def comm(pid: int) -> Optional[str]:
    try:
        return (PROC / str(pid) / "comm").read_text().strip()
    except OSError:
        return None


def pids() -> List[int]:
    return [int(p.name) for p in PROC.iterdir() if p.name.isdigit()]


def parents() -> Dict[int, int]:
    """pid -> parent pid, for every process that still exists."""
    out = {}
    for pid in pids():
        try:
            stat = (PROC / str(pid) / "stat").read_text()
        except OSError:
            continue
        # The name (field 2) is in parentheses and may hold spaces or parentheses: split after the last ")".
        fields = stat[stat.rindex(")") + 2 :].split()
        out[pid] = int(fields[1])
    return out


def named(names: Iterable[str]) -> List[int]:
    wanted = set(names)
    return [pid for pid in pids() if comm(pid) in wanted]


def with_descendants(roots: Iterable[int]) -> Set[int]:
    ppid = parents()
    children: Dict[int, List[int]] = {}
    for pid, parent in ppid.items():
        children.setdefault(parent, []).append(pid)
    seen: Set[int] = set()
    stack = [r for r in roots if r in ppid]
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        stack.extend(children.get(pid, ()))
    return seen


def pss_kib(pid: int) -> Optional[int]:
    """The process's PSS in KiB; None if it has gone. Raises MeasureError if it can't be read."""
    try:
        text = (PROC / str(pid) / "smaps_rollup").read_text()
    except FileNotFoundError:
        return None
    except PermissionError:
        raise MeasureError(
            f"no permission to read the memory of process {pid}: run with sudo"
        ) from None
    except OSError:
        return None  # ESRCH and friends: it exited between listing and reading
    for line in text.splitlines():
        if line.startswith("Pss:"):
            return int(line.split()[1])
    # A kernel thread or a zombie has no mappings.
    return 0


def meminfo() -> Dict[str, int]:
    out = {}
    for line in (PROC / "meminfo").read_text().splitlines():
        key, _, rest = line.partition(":")
        out[key] = int(rest.split()[0])
    return out


def find_server(pid: Optional[int]) -> int:
    if pid is not None:
        if not (PROC / str(pid)).exists():
            raise MeasureError(f"no process {pid}")
        return pid
    found = named(["den-dash"])
    if not found:
        raise MeasureError(
            "Den Dash is not running (no process named den-dash); start it or give --server-pid"
        )
    if len(found) > 1:
        raise MeasureError(
            f"{len(found)} processes are named den-dash; give the one to measure with --server-pid"
        )
    return found[0]


def reading(server: int, browsers: List[str]) -> Dict[str, int]:
    server_kib = pss_kib(server)
    if server_kib is None:
        raise MeasureError("Den Dash stopped during the measurement")
    procs = with_descendants(named(browsers))
    browser_kib = 0
    counted = 0
    for pid in sorted(procs):
        kib = pss_kib(pid)
        if kib is not None:
            browser_kib += kib
            counted += 1
    if counted == 0:
        raise MeasureError(
            f"the browser is not running (no process named {', '.join(browsers)})"
        )
    mem = meminfo()
    return {
        "server_pss_kib": server_kib,
        "browser_pss_kib": browser_kib,
        "browser_processes": counted,
        "mem_total_kib": mem["MemTotal"],
        "mem_available_kib": mem["MemAvailable"],
    }


def first_line(cmd: List[str]) -> Optional[str]:
    try:
        out = subprocess.run(
            cmd, capture_output=True, text=True, timeout=20, check=False
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return None
    line = out.strip().splitlines()[0].strip() if out.strip() else ""
    return line or None


def exe_version(pid: int) -> Optional[str]:
    """The first line of `<the process's own executable> --version`, without looking anything up in PATH."""
    try:
        exe = os.readlink(PROC / str(pid) / "exe")
    except OSError:
        return None
    return first_line([exe, "--version"])


def versions(server: int, browsers: List[str]) -> Dict[str, Optional[str]]:
    """What the result depends on, never what identifies the device: no hostname, serial or address."""
    os_name = None
    try:
        for line in Path("/etc/os-release").read_text().splitlines():
            if line.startswith("PRETTY_NAME="):
                os_name = line.split("=", 1)[1].strip().strip('"')
    except OSError:
        pass
    try:
        model = (
            Path("/proc/device-tree/model")
            .read_bytes()
            .rstrip(b"\0")
            .decode(errors="replace")
            or None
        )
    except OSError:
        model = None
    browser = None
    for pid in sorted(named(browsers)):
        browser = exe_version(pid)
        if browser:
            break
    return {
        "den_dash": exe_version(server),
        "browser": browser,
        "os": os_name,
        "kernel": os.uname().release,
        "device_model": model,
    }


def mib(kib: int) -> float:
    return round(kib / 1024, 1)


def parse_args(argv: Optional[List[str]]) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description="Measure Den Dash's and the kiosk browser's idle memory (PSS) by the method in docs/operations.md."
    )
    p.add_argument(
        "--settle",
        type=float,
        default=600,
        help="seconds to wait before the first reading (600)",
    )
    p.add_argument(
        "--interval", type=float, default=60, help="seconds between readings (60)"
    )
    p.add_argument(
        "--readings",
        type=int,
        default=3,
        help="readings to take; the worst is kept (3)",
    )
    p.add_argument(
        "--server-pid",
        type=int,
        help="the Den Dash process, if it is not the one named den-dash",
    )
    p.add_argument(
        "--browser",
        action="append",
        metavar="NAME",
        help="process name of the browser, repeatable (default: chromium, chromium-browser, chrome)",
    )
    p.add_argument(
        "--json",
        metavar="FILE",
        help="where to write the result (den-dash-memory-<date>-<time>.json)",
    )
    args = p.parse_args(argv)
    if args.settle < 0 or args.interval < 0:
        p.error("--settle and --interval must not be negative")
    if args.readings < 1:
        p.error("--readings must be at least 1")
    return args


def main(argv: Optional[List[str]] = None) -> int:
    args = parse_args(argv)
    browsers = args.browser or list(DEFAULT_BROWSERS)
    started = datetime.now(timezone.utc)
    out_path = Path(args.json or f"den-dash-memory-{started:%Y%m%d-%H%M%S}.json")
    try:
        server = find_server(args.server_pid)
        reading(
            server, browsers
        )  # fail now, not after the settle, if anything is missing or unreadable
        print(
            f"Settling {args.settle:g} s, then {args.readings} reading(s) {args.interval:g} s apart.",
            file=sys.stderr,
            flush=True,
        )
        time.sleep(args.settle)
        readings = []
        for i in range(args.readings):
            if i:
                time.sleep(args.interval)
            readings.append(reading(server, browsers))
        info = versions(server, browsers)
    except MeasureError as e:
        print(f"measure-memory: {e}", file=sys.stderr)
        return 2

    server_kib = max(r["server_pss_kib"] for r in readings)
    browser_kib = max(r["browser_pss_kib"] for r in readings)
    available_kib = min(r["mem_available_kib"] for r in readings)
    total_kib = readings[0]["mem_total_kib"]
    server_ok = server_kib < SERVER_LIMIT_MIB * 1024
    available_ok = available_kib > AVAILABLE_MIN_MIB * 1024
    passed = server_ok and available_ok
    result = {
        "format": "den-dash/memory@1",
        "measured_at": started.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "method": {
            "settle_s": args.settle,
            "interval_s": args.interval,
            "readings": args.readings,
            "memory": "PSS",
        },
        "versions": info,
        "server_pss_mib": mib(server_kib),
        "browser_pss_mib": mib(browser_kib),
        "browser_processes": max(r["browser_processes"] for r in readings),
        "mem_total_mib": mib(total_kib),
        "mem_available_mib": mib(available_kib),
        "mem_used_mib": mib(total_kib - available_kib),
        "limits": {
            "server_pss_below_mib": SERVER_LIMIT_MIB,
            "available_above_mib": AVAILABLE_MIN_MIB,
        },
        "pass": passed,
        "readings": readings,
    }
    out_path.write_text(json.dumps(result, indent=2) + "\n")
    print(
        f"Den Dash {mib(server_kib)} MiB PSS (limit {SERVER_LIMIT_MIB}); "
        f"browser {mib(browser_kib)} MiB PSS over {result['browser_processes']} processes; "
        f"system {mib(total_kib - available_kib)} MiB used, {mib(available_kib)} MiB available "
        f"(minimum {AVAILABLE_MIN_MIB}): {'PASS' if passed else 'FAIL'}. Written to {out_path}."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
