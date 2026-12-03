# Contributing to Den Dash

Thanks for helping. Den Dash is a public project that people run in their homes, so the rules below are about
keeping private detail out of a public repository as much as about code.

## How changes land

- Every change reaches `main` through a pull request. Direct pushes and force-pushes to `main` are blocked.
- A pull request needs a passing review and green checks before it is merged.
- Keep a pull request to one purpose. Say what changes and why in its description.

## Privacy rules (they apply to code, docs, tests, commit messages, issues, pull requests and CI logs)

1. **Invented examples only.** Use `example.com`, `example.net`, `example.org` or names ending in
   `.example` for hostnames, and the documentation address ranges `192.0.2.0/24`, `198.51.100.0/24` and
   `203.0.113.0/24` for IP addresses (`2001:db8::/32` for IPv6).
2. **Never commit** real people's names, birthdays, photos or addresses; real hostnames, internal domains, IP
   addresses or subnets; device serials or MAC addresses; tokens, keys, passwords or PINs; or paths and text copied
   from private notes.
3. **Screenshots and recordings** come from the sample household only, never from a real installation.
4. **A leak counts as published.** If a secret reaches the repository, rotate it first. Rewriting history comes
   second, and nobody relies on deletion.

## Checks every pull request runs

| Check | What it blocks |
|---|---|
| `secret-scan` | API keys, tokens, private keys and other credentials, across the full history of the change ([gitleaks](https://github.com/gitleaks/gitleaks)) |
| `privacy-scan` | private-range IP literals (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, IPv6 `fc00::/7`) and hostnames outside the example domains, in the files, in every added line and commit message of the pull request, and in its title and description |

Both report the file and line but never echo the matched value (a file name that itself contains one is redacted
too), so a finding does not leak into the CI log. The hostname check is a heuristic: it knows common public
suffixes and internal-only ones such as `.lan`, `.local` and `.internal`, so it catches the usual mistakes, not
every possible name. Review still matters.

Run the privacy scan locally before you push:

```sh
python3 .github/scripts/privacy_scan.py --files                     # every tracked file
python3 .github/scripts/privacy_scan.py --range origin/main..HEAD   # your commits
```

A real public hostname that the project genuinely needs (a dependency's home page, say) goes in
`.github/privacy-scan-allow.txt` in the same pull request, where a reviewer sees it. A test that must contain a
private-range IP literal (for example, to prove that Den Dash refuses to fetch from one) marks that line with the
comment `privacy-scan: allow-private-ip`. The marker exempts IP literals on that line only, never hostnames.

## Reporting a security problem

Please do not open a public issue. Use **Security → Report a vulnerability** on the repository page, which reaches
the maintainers privately.

## Licence

By contributing you agree that your contribution is licensed under the Apache License, Version 2.0, the licence
of this project.
