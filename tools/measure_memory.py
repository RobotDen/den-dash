#!/usr/bin/env python3
"""Idle memory on the device, by the method in docs/operations.md ("Memory on a Raspberry Pi").

Run it on the machine Den Dash and the kiosk browser run on, after the day board shows:

    sudo python3 measure_memory.py

It waits for the settle time (10 minutes), then takes three readings a minute apart and keeps the
highest of each. Den Dash and the browser are measured separately, as PSS (proportional set size,
from /proc/<pid>/smaps_rollup): memory shared between processes is split among them, so summing the
browser's many processes doesn't count shared libraries over and over as summed RSS would. The
system's total and available memory come from /proc/meminfo.

It prints one result line and writes the numbers to a JSON file. Nothing about the machine beyond
the numbers and its architecture: no host name, no addresses, no user names.

Python 3.8 or newer, standard library only; Linux only. Reading another user's smaps_rollup (Den
Dash runs as its own user) needs root, hence sudo.

Options (the defaults are the method's):
  --settle SECONDS     wait before the first reading (600)
  --interval SECONDS   between readings (60)
  --readings N         how many readings (3)
  --den-dash-pid PID   Den Dash's process, if there is more than one called den-dash
  --browser NAME       the browser's process name; repeat for several
                       (default: chromium, chromium-browse, chrome; names as /proc/<pid>/comm has them)
  --json PATH          where to write the numbers (idle-memory.json)
"""

from __future__ import annotations

import argparse
import json
import platform
import sys
import time
from pathlib import Path

PROC = Path("/proc")
DEN_DASH = "den-dash"
BROWSERS = ["chromium", "chromium-browse", "chrome"]
# The proposed D25 limits (docs/operations.md).
DEN_DASH_LIMIT_MIB = 64
AVAILABLE_FLOOR_MIB = 512


def comm(pid: int) -> str | None:
    try:
        return (PROC / str(pid) / "comm").read_text().strip()
    except OSError:
        return None


def pids_named(names: list[str]) -> list[int]:
    out = []
    for d in PROC.iterdir():
        if d.name.isdigit() and comm(int(d.name)) in names:
            out.append(int(d.name))
    return sorted(out)


def pss_kib(pid: int) -> int | None:
    """A process's PSS in KiB; None if it has gone. Refusal to read it is an error, not a gone."""
    path = PROC / str(pid) / "smaps_rollup"
    try:
        text = path.read_text()
    except FileNotFoundError:
        return None
    except ProcessLookupError:
        return None
    except PermissionError:
        raise SystemExit(
            f"can't read {path}: run as root (sudo), since Den Dash and the browser run as other users"
        ) from None
    for line in text.splitlines():
        if line.startswith("Pss:"):
            return int(line.split()[1])
    return None


def meminfo_kib() -> dict[str, int]:
    out = {}
    for line in (PROC / "meminfo").read_text().splitlines():
        key, _, rest = line.partition(":")
        if key in ("MemTotal", "MemAvailable"):
            out[key] = int(rest.split()[0])
    return out


def reading(den_dash_pid: int, browsers: list[str]) -> dict:
    den = pss_kib(den_dash_pid)
    if den is None:
        raise SystemExit("Den Dash's process has gone")
    browser_pids = pids_named(browsers)
    browser = 0
    counted = 0
    for p in browser_pids:
        v = pss_kib(p)
        if v is not None:
            browser += v
            counted += 1
    mem = meminfo_kib()
    return {
        "den_dash_pss_kib": den,
        "browser_pss_kib": browser,
        "browser_processes": counted,
        "mem_total_kib": mem.get("MemTotal", 0),
        "mem_available_kib": mem.get("MemAvailable", 0),
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--settle", type=float, default=600)
    ap.add_argument("--interval", type=float, default=60)
    ap.add_argument("--readings", type=int, default=3)
    ap.add_argument("--den-dash-pid", type=int)
    ap.add_argument("--browser", action="append")
    ap.add_argument("--json", default="idle-memory.json")
    a = ap.parse_args(argv)
    if a.readings < 1 or a.settle < 0 or a.interval < 0:
        ap.error("readings must be at least 1, and times not negative")
    if not (PROC / "self" / "smaps_rollup").exists():
        raise SystemExit("this needs Linux 4.14 or newer (/proc/<pid>/smaps_rollup)")
    browsers = a.browser or BROWSERS

    if a.den_dash_pid:
        pid = a.den_dash_pid
        if comm(pid) is None:
            raise SystemExit(f"no process {pid}")
    else:
        found = pids_named([DEN_DASH])
        if not found:
            raise SystemExit("Den Dash isn't running (no process called den-dash)")
        if len(found) > 1:
            raise SystemExit(
                f"{len(found)} processes are called den-dash; say which with --den-dash-pid"
            )
        pid = found[0]
    if not pids_named(browsers):
        print(
            f"note: no browser process ({', '.join(browsers)}) is running; its number will be 0",
            file=sys.stderr,
        )

    print(
        f"Measuring: settle {a.settle:g} s, then {a.readings} reading(s) {a.interval:g} s apart.",
        file=sys.stderr,
    )
    time.sleep(a.settle)
    readings = []
    for i in range(a.readings):
        if i:
            time.sleep(a.interval)
        readings.append(reading(pid, browsers))

    high = {
        "den_dash_pss_kib": max(r["den_dash_pss_kib"] for r in readings),
        "browser_pss_kib": max(r["browser_pss_kib"] for r in readings),
        # The lowest available memory is the worst reading.
        "mem_available_kib": min(r["mem_available_kib"] for r in readings),
        "mem_total_kib": readings[-1]["mem_total_kib"],
    }
    mib = lambda k: k / 1024  # noqa: E731
    den_ok = mib(high["den_dash_pss_kib"]) < DEN_DASH_LIMIT_MIB
    avail_ok = mib(high["mem_available_kib"]) > AVAILABLE_FLOOR_MIB
    result = {
        "method": "docs/operations.md, Memory on a Raspberry Pi (PSS)",
        "arch": platform.machine(),
        "settle_seconds": a.settle,
        "interval_seconds": a.interval,
        "readings": readings,
        "highest": high,
        "limits": {
            "den_dash_pss_mib_under": DEN_DASH_LIMIT_MIB,
            "available_mib_over": AVAILABLE_FLOOR_MIB,
        },
        "pass": den_ok and avail_ok,
    }
    Path(a.json).write_text(json.dumps(result, indent=2) + "\n")
    print(
        f"Den Dash {mib(high['den_dash_pss_kib']):.1f} MiB PSS; "
        f"browser {mib(high['browser_pss_kib']):.1f} MiB PSS "
        f"({max(r['browser_processes'] for r in readings)} processes); "
        f"available {mib(high['mem_available_kib']):.0f} of {mib(high['mem_total_kib']):.0f} MiB; "
        f"{'pass' if result['pass'] else 'FAIL'} "
        f"(Den Dash under {DEN_DASH_LIMIT_MIB} MiB, available over {AVAILABLE_FLOOR_MIB} MiB). "
        f"Numbers in {a.json}."
    )
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    sys.exit(main())
