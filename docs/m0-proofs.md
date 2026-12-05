# Milestone 0 proofs

The plugin sandbox test (design document, section 5) passed. It left three things open, and milestone 0 step 6
sets out to prove them:

1. the arm64 binary running on a Raspberry Pi, not just cross-built;
2. the component host holding the limits in D28 to D30 under the real host, not just the local spike;
3. the approved-host list holding against redirects and names that resolve to private addresses.

This page says what is proved, what isn't, and why, for milestone 1 planning. Each proof points at the test or job
that shows it, so it can be checked again on every change.

## Summary

| | Proof | Status |
|---|---|---|
| 1a | The cross-built static arm64 binary runs on 64-bit Arm hardware | **Proved** in CI (GitHub's `ubuntu-24.04-arm` runner) |
| 1b | The whole test suite, the component host included, passes natively on arm64 | **Proved** in CI (`test (arm64)`) |
| 1c | The arm64 binary runs on a Raspberry Pi | **Proved** on a Raspberry Pi 5, 2026-12-04, below |
| 2a | D28: compile once, at install, in a separate process, and cache | **Proved** (`tests/component.rs`) |
| 2b | D29: standard system interfaces present but inert; unknown imports refused | **Proved**, for environment and arguments; see the notes |
| 2c | D30: per-call time, memory, stack and output limits | **Proved** (`tests/component.rs`) |
| 3a | A redirect never reaches a host outside the approved list | **Proved** (`src/egress/tests.rs`) |
| 3b | An approved name that resolves to a private address is refused | **Proved** (`src/egress/tests.rs`) |

## 1. The arm64 binary

**What is proved.**
- The release workflow (`.github/workflows/release.yml`, job `smoke (arm64)`) builds the static
  `aarch64-unknown-linux-musl` binary on an x86 runner, cross-compiled with `cargo zigbuild`. That is the artifact a
  Pi would download.
- The same job then runs that binary on GitHub's `ubuntu-24.04-arm` runner, which is real 64-bit Arm hardware. It
  checks `--version`, starts it with the sample household, and gets answers from `/healthz`, `/readyz`, a display
  page and the API.
- The `test (arm64)` job in `.github/workflows/rust.yml` runs the whole test suite natively on the same kind of
  runner. That includes the component host: the arm64 compiler backend, the time limits and the memory limits.

**On a Raspberry Pi: proved.** On 2026-12-04 the maintainer installed the published `v0.1.0-beta.1` on a Raspberry
Pi 5 kiosk with the documented one command (the one-line installer, as a systemd service). The service ran, the setup
page took the setup code, and the kiosk browser was switched to the day board at scale 1, paired, and showed the
sample household's day board. So the static arm64 build runs as a service on a Pi, not
just on CI's Arm runner, which is a server core with the same instruction set (ARMv8-A) but not a Pi.

**Not recorded that day:** the OS image, the kernel, the page size and the memory. The memory number has its own
method and home: [operations](operations.md#memory-on-a-raspberry-pi-d25). The details below make a run comparable,
so record them the next time a Pi runs it, and for a Pi 4.

| Date | Device | Den Dash | OS and kernel | Page size | Result |
|---|---|---|---|---|---|
| 2026-12-04 | Raspberry Pi 5 | 0.1.0-beta.1, one-line installer | not recorded | not recorded | runs as a service; kiosk paired on the day board |
| 2026-12-05 | Raspberry Pi 5 | 0.1.0-beta.5, one-line installer | Raspberry Pi OS (trixie); kernel not recorded | 16 KiB | runs as a service, components included; four services bound ([results](integrations/README.md#record-your-result)) |

Record the device by model only: no hostname, address or serial number.

### Check it on another Raspberry Pi

You need a Raspberry Pi 4 or 5 with 2 GB or more, running a 64-bit OS (Raspberry Pi OS 64-bit, or any arm64
Linux), and the `den-dash-aarch64-unknown-linux-musl.tar.gz` artifact from a green `release` workflow run on `main`.
Copy the artifact to the Pi, then run:

```sh
uname -m                                   # expect: aarch64
getconf PAGESIZE                           # note it: 4096, or 16384 on a Pi 5 kernel
tar -xzf den-dash-aarch64-unknown-linux-musl.tar.gz
./den-dash --version                       # expect: den-dash <version>
./den-dash --data-dir ./dd-proof --fixture sample-household --listen 127.0.0.1:8080 &
sleep 2
curl -fsS http://127.0.0.1:8080/healthz    # expect: ok
curl -fsS http://127.0.0.1:8080/readyz     # expect: ready
curl -fsS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080/d/kitchen-panel   # expect: 200
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080/api/v0/packs        # expect: 401 (the API answers only a caller)
ps -o rss=,vsz= -p $!                      # note the resident memory (kB)
kill -TERM $!; wait $!                     # expect it to log "stopped" and exit 0
```

**It passes when** every command gives the expected output, the server stops cleanly, and nothing in its log says
`ERROR`. Add a row to the table above: the Pi model, the OS and kernel (`uname -r` and the OS name in
`/etc/os-release`, not `uname -a`, which prints the hostname), the page size and what happened. The memory goes in
[operations](operations.md#results). If it fails, record the exact output; a 16 KiB page size on the Pi 5 is the first
suspect.

## 2. The component host (D28 to D30)

The host is in `src/component.rs`. A component exports `render: func(input: string) -> string`. The tests in
`tests/component.rs` use small guest components written in the WebAssembly text format, so they need no WebAssembly
toolchain. Like everything else, they run on x86 and on arm64.

**D28: compile once, at install, in a separate process.**
- `Host::install` writes the component to the cache directory and runs `den-dash __compile-component`, a hidden
  command, in a child process with a cleared environment and a time limit. The compiler's memory peak therefore
  stays out of the server. The spike measured that peak at 531 MiB for a large JavaScript component.
- The artifact is stored owner-only (`0600` in a `0700` directory). Its name is the component's SHA-256 plus the
  engine's compatibility hash, so a Den Dash upgrade recompiles instead of loading a stale artifact.
- Loading a compiled artifact trusts it, because native code is involved. So the cache must be trustworthy:
  - it must be a real directory, not a symbolic link, owned by Den Dash's user;
  - an existing cache that others can read or write is tightened to `0700` at start, and one owned by another user
    is refused;
  - each time an artifact is loaded, the directory and the artifact are checked again: both must belong to this
    user and be private, and the artifact must be a regular file, not a link.
- Tests show:
  - the second install of the same component compiles nothing;
  - a new host (as after a restart) loads the cached artifact;
  - no temporary files are left behind;
  - a core module, a precompiled artifact from outside, and junk are all refused at install;
  - a key that isn't one (including a path) loads nothing.

**D29: inert system interfaces.**
- The WASI interfaces a guest toolchain imports are linked, but the context behind them is empty:
  - no preopened directories, so no files;
  - no environment variables and no arguments;
  - standard input closed, and output discarded;
  - TCP, UDP and name lookups switched off.
- A test guest imports `wasi:cli/environment` and reads both the environment and the arguments. It gets zero of
  each, although the test process has an environment.
- A component that imports something the host doesn't provide is refused when it loads, before anything runs.
- *Not covered by a guest test:* filesystem and sockets. They are switched off by configuration, but a guest that
  tries them is not in the tests yet; writing one by hand in the text format is a lot of work. When the first real
  Rust guest is built in milestone 1, add tests that try to open a file and a socket.
- *A choice to confirm:* clocks and random numbers are real, not stand-ins, because they disclose nothing sensitive
  and cards need the time.

**D30: limits per call.** Every call gets a fresh instance, so nothing carries over from one call to the next.

| Limit | Default | Test |
|---|---|---|
| Time | 500 ms, checked every 5 ms (epoch interruption); a call always gets at least its full limit | An endless loop with a 200 ms limit stops within a few milliseconds after it, never before. The worst overshoot over 5 runs was about 9 ms on an x86 workstation (the extra tick that guarantees the full limit; 3.5 ms before that fix) and is printed in the CI log on both architectures. The spike overshot by 100 to 150 ms. |
| Memory | 64 MiB per call, for all of its linear memories together (initial sizes included); at most 16 memories, 64 tables and 64 instances | A guest that keeps growing its memory, with a 16 MiB limit, is stopped and reported as a memory error, and the next call works. A component with two 1 MiB memories is refused under a 1.5 MiB limit, although each one alone fits. Growing past what is left is refused too. |
| Stack | 512 KiB | Runaway recursion traps as a stack overflow. |
| Output | 1 MiB | 2,000,000 bytes returned are refused; exactly 1 MiB is accepted. |

**Caveats.**
- The output cap is checked after the string is copied out of the guest. The copy is bounded by the guest's memory
  limit, so the most the host can briefly hold is 64 MiB. Checking before the copy needs a lower-level call path,
  so it is left for milestone 1.
- **Wasmtime 36 is a long-term-support release.** It gets security fixes until about August 2027 and fits the
  declared minimum Rust version, 1.89. Newer releases need Rust 1.90 to 1.97. Milestone 1 should plan the move to
  the next long-term-support release, 48 (Rust 1.95), which means raising the minimum Rust version.
- **Binary size.** The component host makes the release binary larger, see [Size](#size). The spike estimated 14 to
  17 MB.

## 3. The approved-host list

`src/egress.rs` is the outbound HTTP path a component's requests will go through. The policy is an exact list of
approved host names: no wildcards, and an IP address is never approved by a name. The tests in `src/egress/tests.rs`
use a stub resolver for DNS and a local server for the remote hosts, so they use no network. They sit inside the
crate because the two switches they need (plain HTTP, and an exempt local address) exist only in test builds
(`#[cfg(test)]`). Every other build, the release included, has no way to turn them on.

**Redirects.**
- A redirect is followed only to an approved host, and every hop goes through every check again: scheme, approval
  and address.
- A redirect from an approved host to an unapproved one is refused before the unapproved name is even looked up,
  and its server receives no request.
- A redirect to an IP address is refused.
- Redirects between approved hosts are followed, and a redirect loop is cut after 5 hops.

**Private addresses.**
- An approved name is resolved by the host, and **every** address in the answer must be public.
- These are refused, without connecting:
  - loopback;
  - private ranges (10/8, 172.16/12, 192.168/16);
  - link-local, including the cloud metadata address;
  - carrier-grade NAT, documentation, benchmarking, multicast and reserved ranges;
  - for IPv6, **anything outside global unicast (2000::/3)**. That is an allow-list, so unique-local,
    link-local, site-local, discard-only and local-use NAT64 are all refused. Inside 2000::/3, the IETF
    protocol-assignment block (2001::/23, which holds Teredo, benchmarking and ORCHID), and both documentation
    prefixes, are refused too, following IANA's IPv6 special-purpose registry;
  - IPv4 addresses embedded in IPv6 forms (mapped, well-known NAT64, 6to4), judged by the IPv4 address.
- An answer that mixes one public address with one private address is refused as a whole.
- The connection goes to the address that was checked, not to a second lookup, so a DNS answer can't change between
  the check and the connection.

**Also proved:**
- a response over the 1 MiB cap is refused;
- `http://`, other schemes and URLs with credentials are refused before any lookup.

**Not proved yet:**
- **Real TLS.** The tests run over plain HTTP against a local server, through the test-build switch; production
  requires HTTPS. The HTTPS path uses rustls with the system's certificate store and the approved name as the server
  name, but no test exercises it, because the tests stay off the network. A test against a local TLS server with a
  test certificate authority is the next step.
- **Rate limits** per plugin; they belong with the component host's integration in milestone 1.
- **Wiring into components.** The component host doesn't give guests HTTP yet. When it does (`wasi:http`, milestone
  1), its outgoing-request hook must call this module. The policy and its tests carry over unchanged.

## Size

| | Release binary (x86_64, glibc, thin LTO, stripped) |
|---|---|
| Before this step (`main` with the pack tier) | 5.6 MB (5,629,416 bytes) |
| With the component host and outbound HTTP | 15.3 MB (15,270,392 bytes): about 9.6 MB more |

That is less than the spike's 14 to 17 MB estimate. The release workflow's static musl builds will differ a little.
The idle memory cost is part of the Pi measurement in proof 1c.

## Dependencies this step adds

- `wasmtime` and `wasmtime-wasi` 36 (Apache-2.0 WITH LLVM-exception), with the Cranelift compiler and the component
  model only.
- `hyper` (client), `hyper-util`, `http-body-util`, `rustls` and `tokio-rustls` (with the `ring` provider, which needs
  no cmake), `rustls-native-certs`, `sha2` and `anyhow`.
- `wat` for the tests only.

`cargo deny check advisories bans licenses sources` passes with the existing policy; `deny.toml` is unchanged.
