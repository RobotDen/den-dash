#!/usr/bin/env python3
"""Privacy scan for a public repository.

Fails when it finds a private-range IP literal or a hostname outside the example domains in:
  --files            every tracked file at HEAD (contents and paths)
  --range A..B       every line added, every added path and every commit message in a git revision range
  --pr-event         the title and body of the pull request in $GITHUB_EVENT_PATH (GitHub Actions)

Findings name the place and the kind of problem but never print the matched value, so a finding
cannot leak the value into a public CI log. A file path that itself contains a finding is printed
with that part redacted too. Pull request text is read from the event file, never passed through a
step's env (Actions prints step env verbatim in the log). Standard library only; Python 3.9+.

Escape hatches, both visible in review:
  .github/privacy-scan-allow.txt     public hostnames the project needs (".domain" allows subdomains)
  privacy-scan: allow-private-ip     on a line, exempts that line's IP literals (never its hostnames)
"""

from __future__ import annotations

import argparse
import ipaddress
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import List, Tuple

ALLOW_FILE = Path(".github/privacy-scan-allow.txt")
IP_MARKER = "privacy-scan: allow-private-ip"

# Blocked address space. The canonical block names themselves may be written in docs and code.
BLOCKED_NETS = {
    "private (RFC 1918)": ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"],
    "shared / carrier-grade NAT (RFC 6598)": ["100.64.0.0/10"],
    "IPv6 unique local (RFC 4193)": ["fc00::/7"],
}
NETS = [
    (label, ipaddress.ip_network(n))
    for label, nets in BLOCKED_NETS.items()
    for n in nets
]
CANONICAL = {n for nets in BLOCKED_NETS.values() for n in nets}

# Hostnames: dotted names ending in a common public suffix or an internal-only suffix.
# The public list is deliberately curated: source-file extensions such as .md, .rs, .py or .sh are left
# out so that file names are not mistaken for hostnames. A public suffix only counts at the end of a
# name ("notes.md" style names are skipped); an internal-only suffix counts even with more after it,
# so "<host>.lan.txt" is still caught.
PUBLIC_TLDS = (
    "com net org io dev ai app co me cloud xyz info biz us uk de eu ca au fr nl ch se no fi dk be at it es pl "
    "site tech run ninja online page space host systems tools codes link live"
).split()
INTERNAL_SUFFIXES = (
    "lan local localdomain internal intranet corp private home lab home.arpa".split()
)
EXAMPLE_SUFFIXES = (".example", ".test", ".invalid", ".localhost")
EXAMPLE_DOMAINS = ("example.com", "example.net", "example.org")

# A name may follow "-" or "_" (file names such as notes-<host>.md), but not a letter, digit or dot.
_LABELS = r"(?<![a-z0-9.])((?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?:"


def _alternation(suffixes) -> str:
    return "|".join(re.escape(s) for s in sorted(suffixes, key=len, reverse=True))


_public = {*PUBLIC_TLDS, *(s.lstrip(".") for s in EXAMPLE_SUFFIXES)}
# "name(" is a call in code, not a host; "name.ext" after a public suffix is a file name.
HOST_RE = re.compile(
    _LABELS + _alternation(_public) + r"))(?![\w(-]|\.[a-z0-9])", re.IGNORECASE
)
INTERNAL_HOST_RE = re.compile(
    _LABELS + _alternation(INTERNAL_SUFFIXES) + r"))(?![\w(-])", re.IGNORECASE
)
IPV4_RE = re.compile(r"(?<![\w.])(\d{1,3}(?:\.\d{1,3}){3})(/\d{1,2})?(?![\w]|\.\d)")
IPV6_RE = re.compile(
    r"(?<![\w:])(f[cd][0-9a-f]{2}:[0-9a-f:]*[0-9a-f])(/\d{1,3})?(?![\w:])",
    re.IGNORECASE,
)

Finding = Tuple[str, str]  # (location, problem)


def load_allow() -> Tuple[set, tuple]:
    exact = set()
    suffix = []
    if ALLOW_FILE.exists():
        for raw in ALLOW_FILE.read_text(encoding="utf-8").splitlines():
            line = raw.split("#", 1)[0].strip().lower()
            if not line:
                continue
            if line.startswith("."):
                suffix.append(line)
                exact.add(line[1:])
            else:
                exact.add(line)
    return exact, tuple(suffix)


ALLOW_EXACT, ALLOW_SUFFIX = load_allow()


def host_allowed(host: str) -> bool:
    h = host.lower().rstrip(".")
    if h in ALLOW_EXACT or (ALLOW_SUFFIX and h.endswith(ALLOW_SUFFIX)):
        return True
    if h.endswith(EXAMPLE_SUFFIXES):
        return True
    return any(h == d or h.endswith("." + d) for d in EXAMPLE_DOMAINS)


def redact(value: str) -> str:
    """Enough to find the spot in your own checkout, not enough to learn the value from a public log."""
    return f"{value[0]}…({len(value)} chars)"


def find_spans(text: str) -> List[Tuple[int, int, str]]:
    """(start, end, problem) for every finding in one line of text."""
    spans = []
    if IP_MARKER not in text:
        for regex, kind in ((IPV4_RE, "IPv4"), (IPV6_RE, "IPv6")):
            for m in regex.finditer(text):
                literal = m.group(1) + (m.group(2) or "")
                if literal.lower() in CANONICAL:
                    continue
                try:
                    addr = ipaddress.ip_address(m.group(1))
                except ValueError:
                    continue
                for label, net in NETS:
                    if addr.version == net.version and addr in net:
                        spans.append(
                            (
                                m.start(),
                                m.end(),
                                f"{label} {kind} literal {redact(literal)}",
                            )
                        )
                        break
    for regex in (HOST_RE, INTERNAL_HOST_RE):
        for m in regex.finditer(text):
            host = m.group(1)
            if not host_allowed(host):
                tld = host.rsplit(".", 1)[-1].lower()
                spans.append(
                    (
                        m.start(1),
                        m.end(1),
                        f"hostname outside the example domains {redact(host)} (.{tld})",
                    )
                )
    return sorted(spans)


def scan_line(text: str) -> List[str]:
    return [problem for _, _, problem in find_spans(text)]


def safe_path(path: str) -> str:
    """The path as it may be printed: every part that is itself a finding is redacted."""
    merged: List[List[int]] = []
    for start, end, _ in find_spans(
        path
    ):  # sorted by start; overlapping findings merge
        if merged and start <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], end)
        else:
            merged.append([start, end])
    out, pos = [], 0
    for start, end in merged:
        out.append(path[pos:start])
        out.append(f"[redacted {end - start} chars]")
        pos = end
    out.append(path[pos:])
    return "".join(out)


def annotation(text: str) -> str:
    """Escape data for a GitHub workflow command, so a crafted name cannot end it and start another."""
    return text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def scan_text(location: str, text: str) -> List[Finding]:
    out = []
    for n, line in enumerate(text.splitlines(), 1):
        for p in scan_line(line):
            out.append((f"{location}:{n}", p))
    return out


def git(*args: str) -> str:
    return subprocess.run(
        ["git", *args], check=True, capture_output=True, text=True, errors="replace"
    ).stdout


def scan_files() -> List[Finding]:
    out = []
    for path in git("ls-files", "-z").split("\0"):
        if not path or not Path(path).is_file():
            continue
        shown = safe_path(path)
        out += scan_text(f"path {shown}", path)  # file names count too
        data = Path(path).read_bytes()
        if b"\0" in data[:8192]:  # binary
            continue
        out += scan_text(shown, data.decode("utf-8", errors="replace"))
    return out


def scan_range(rev_range: str) -> List[Finding]:
    out = []
    for c in git("rev-list", "--reverse", *rev_range.split()).split():
        short = c[:12]
        out += scan_text(f"commit {short} message", git("log", "-1", "--format=%B", c))
        current = "?"
        new_line = 0
        diff = git(
            "show",
            "--format=",
            "--no-color",
            "--unified=0",
            "--no-ext-diff",
            "--no-renames",
            c,
        )
        for line in diff.splitlines():
            if line.startswith("+++ "):
                raw = line[6:] if line.startswith("+++ b/") else line[4:]
                current = safe_path(raw)
                if raw != "/dev/null":
                    out += scan_text(f"commit {short} path {current}", raw)
                continue
            if line.startswith("@@"):
                m = re.search(r"\+(\d+)", line)
                new_line = int(m.group(1)) if m else 0
                continue
            if line.startswith("+"):
                for p in scan_line(line[1:]):
                    out.append((f"commit {short} {current}:{new_line}", p))
                new_line += 1
    return out


def scan_pr_event(event_path: str) -> List[Finding]:
    """Title and body of the pull request in a GitHub Actions event file."""
    if not event_path or not Path(event_path).is_file():
        raise SystemExit(
            "privacy-scan: --pr-event needs GITHUB_EVENT_PATH to name the event file"
        )
    pr = (
        json.loads(Path(event_path).read_text(encoding="utf-8")).get("pull_request")
        or {}
    )
    out = scan_text("pull request title", pr.get("title") or "")
    out += scan_text("pull request description", pr.get("body") or "")
    return out


def main() -> int:
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument(
        "--files", action="store_true", help="scan every tracked file at HEAD"
    )
    ap.add_argument(
        "--range",
        dest="ranges",
        action="append",
        default=[],
        help="scan a git revision range",
    )
    ap.add_argument(
        "--pr-event",
        action="store_true",
        help="scan the pull request title and body from $GITHUB_EVENT_PATH",
    )
    args = ap.parse_args()
    if not (args.files or args.ranges or args.pr_event):
        ap.error("nothing to scan: give --files, --range or --pr-event")

    findings = []
    if args.files:
        findings += scan_files()
    for r in args.ranges:
        findings += scan_range(r)
    if args.pr_event:
        findings += scan_pr_event(os.environ.get("GITHUB_EVENT_PATH", ""))

    in_ci = os.environ.get("GITHUB_ACTIONS") == "true"
    for where, problem in findings:
        line = f"{where}: {problem}"
        print(f"::error title=privacy-scan::{annotation(line)}" if in_ci else line)
    if findings:
        print(
            f"privacy-scan: {len(findings)} finding(s). Use invented examples (example.com, .example, "
            "192.0.2.0/24, 198.51.100.0/24); see CONTRIBUTING.md.",
            file=sys.stderr,
        )
        return 1
    print("privacy-scan: clean", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
