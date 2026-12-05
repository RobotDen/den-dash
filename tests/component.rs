//! Proofs for the component host (D28 to D30), against small guest components written in the
//! WebAssembly text format here, so the tests need no WebAssembly toolchain.

use den_dash::component::{CallError, Host, Limits};
use std::path::Path;
use std::time::{Duration, Instant};

/// A component exporting `render: func(input: string) -> string`. `body` is the core function's
/// body: it gets the input as `(param $p i32) (param $l i32)` and returns a pointer to a
/// (pointer, length) pair.
fn guest(pages: u32, body: &str) -> Vec<u8> {
    let wat = format!(
        r#"(component
  (core module $m
    (memory (export "memory") {pages})
    (global $heap (mut i32) (i32.const 1024))
    (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
      (local $p i32)
      (local.set $p (global.get $heap))
      (global.set $heap (i32.add (global.get $heap) (local.get 3)))
      (local.get $p))
    (func $recurse (param i32) (result i32)
      (i32.add (call $recurse (local.get 0)) (i32.const 1)))
    (func (export "render") (param $p i32) (param $l i32) (result i32)
      {body}))
  (core instance $i (instantiate $m))
  (func (export "render") (param "input" string) (result string)
    (canon lift (core func $i "render") (memory (core memory $i "memory")) (realloc (core func $i "cabi_realloc")))))"#
    );
    wat::parse_str(&wat).expect("valid component text")
}

const ECHO: &str = "(i32.store (i32.const 8) (local.get $p)) (i32.store (i32.const 12) (local.get $l)) (i32.const 8)";

fn host(dir: &Path, limits: Limits) -> Host {
    Host::new(
        &dir.join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        limits,
    )
    .unwrap()
}

fn run(h: &Host, wasm: &[u8], input: &str) -> Result<String, CallError> {
    let installed = h.install(wasm).unwrap();
    let c = h.load(&installed.key).unwrap();
    h.render(&c, input)
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_component_is_compiled_once_at_install_and_then_loaded_from_the_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path(), Limits::default());
    let wasm = guest(1, ECHO);

    let first = h.install(&wasm).unwrap();
    assert!(first.compiled, "the first install compiles");
    let second = h.install(&wasm).unwrap();
    assert_eq!(second.key, first.key);
    assert!(!second.compiled, "the second install uses the cache");

    let cache = tmp.path().join("components");
    let files: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "one artifact and no leftovers: {files:?}");
    #[cfg(unix)]
    {
        assert_eq!(mode(&cache), 0o700);
        assert_eq!(mode(&files[0]), 0o600);
    }

    // A host started later (as after a restart) loads the artifact without compiling.
    let again = host(tmp.path(), Limits::default());
    let c = again.load(&first.key).unwrap();
    assert_eq!(
        again.render(&c, r#"{"hello":"den"}"#).unwrap(),
        r#"{"hello":"den"}"#
    );
}

#[test]
fn only_components_are_accepted_never_precompiled_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path(), Limits::default());
    // A core module is not a component.
    let core = wat::parse_str("(module (func (export \"render\")))").unwrap();
    assert!(h.install(&core).is_err());
    // Neither is a precompiled artifact: it is only ever produced by the host itself.
    let artifact = wasmtime::Engine::default()
        .precompile_component(&guest(1, ECHO))
        .unwrap();
    assert!(h.install(&artifact).is_err());
    assert!(h.install(b"not wasm at all").is_err());
    assert!(h.load("0123").is_err(), "an unknown key loads nothing");
    assert!(h.load("../../etc/passwd").is_err());
}

#[test]
fn an_endless_loop_is_stopped_close_to_the_time_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let limit = Duration::from_millis(200);
    let h = host(
        tmp.path(),
        Limits {
            time: limit,
            ..Limits::default()
        },
    );
    let wasm = guest(1, "(loop $forever (br $forever)) (i32.const 8)");
    let installed = h.install(&wasm).unwrap();
    let c = h.load(&installed.key).unwrap();
    let mut overshoot = Duration::ZERO;
    for _ in 0..5 {
        let start = Instant::now();
        assert_eq!(h.render(&c, "").unwrap_err(), CallError::Timeout);
        let took = start.elapsed();
        assert!(took >= limit, "stopped early: {took:?}");
        overshoot = overshoot.max(took - limit);
    }
    // The sandbox test overshot a 500 ms limit by 100 to 150 ms; with a 5 ms tick the host
    // should stay well inside 100 ms even on a busy CI runner.
    println!("worst overshoot over 5 runs: {overshoot:?}");
    assert!(
        overshoot < Duration::from_millis(100),
        "overshoot {overshoot:?}"
    );
}

#[test]
fn memory_is_capped_and_a_fresh_instance_follows() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(
        tmp.path(),
        Limits {
            memory: 16 * 1024 * 1024,
            ..Limits::default()
        },
    );
    let hog = guest(
        1,
        "(loop $more (drop (memory.grow (i32.const 16))) (br $more)) (i32.const 8)",
    );
    assert_eq!(run(&h, &hog, "").unwrap_err(), CallError::Memory);
    // The next call starts from nothing.
    assert_eq!(run(&h, &guest(1, ECHO), "ok").unwrap(), "ok");
}

#[test]
fn runaway_recursion_traps() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path(), Limits::default());
    let deep = guest(1, "(drop (call $recurse (i32.const 0))) (i32.const 8)");
    match run(&h, &deep, "").unwrap_err() {
        CallError::Trap(t) => assert!(t.contains("stack"), "{t}"),
        other => panic!("expected a stack overflow, got {other:?}"),
    }
}

#[test]
fn what_a_component_returns_is_capped() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(
        tmp.path(),
        Limits {
            output: 1024 * 1024,
            ..Limits::default()
        },
    );
    // 2,000,000 zero bytes (valid UTF-8) from a 40-page (2.5 MiB) memory.
    let big = guest(
        40,
        "(i32.store (i32.const 8) (i32.const 4096)) (i32.store (i32.const 12) (i32.const 2000000)) (i32.const 8)",
    );
    assert_eq!(run(&h, &big, "").unwrap_err(), CallError::Output(2_000_000));
    // Just under the cap is fine.
    let fits = guest(
        40,
        "(i32.store (i32.const 8) (i32.const 4096)) (i32.store (i32.const 12) (i32.const 1048576)) (i32.const 8)",
    );
    assert_eq!(run(&h, &fits, "").unwrap().len(), 1024 * 1024);
}

/// A component that imports two standard WASI interfaces and reports what they hold.
fn wasi_guest() -> Vec<u8> {
    wat::parse_str(
        r#"(component
  (import "wasi:cli/environment@0.2.0" (instance $env
    (export "get-environment" (func (result (list (tuple string string)))))
    (export "get-arguments" (func (result (list string))))))
  (core module $libc
    (memory (export "memory") 1)
    (global $heap (mut i32) (i32.const 4096))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $p i32)
      (local.set $p (global.get $heap))
      (global.set $heap (i32.add (global.get $heap) (local.get 3)))
      (local.get $p)))
  (core instance $libc (instantiate $libc))
  (core func $get-env (canon lower (func $env "get-environment") (memory (core memory $libc "memory")) (realloc (core func $libc "realloc"))))
  (core func $get-args (canon lower (func $env "get-arguments") (memory (core memory $libc "memory")) (realloc (core func $libc "realloc"))))
  (core module $m
    (import "libc" "memory" (memory 1))
    (import "wasi" "get-environment" (func $get-env (param i32)))
    (import "wasi" "get-arguments" (func $get-args (param i32)))
    (func (export "render") (param i32 i32) (result i32)
      (call $get-env (i32.const 64))
      (call $get-args (i32.const 72))
      ;; "E<n>A<n>", counts below 10
      (i32.store8 (i32.const 128) (i32.const 69))
      (i32.store8 (i32.const 129) (i32.add (i32.const 48) (i32.load (i32.const 68))))
      (i32.store8 (i32.const 130) (i32.const 65))
      (i32.store8 (i32.const 131) (i32.add (i32.const 48) (i32.load (i32.const 76))))
      (i32.store (i32.const 8) (i32.const 128))
      (i32.store (i32.const 12) (i32.const 4))
      (i32.const 8)))
  (core instance $i (instantiate $m
    (with "libc" (instance $libc))
    (with "wasi" (instance (export "get-environment" (func $get-env)) (export "get-arguments" (func $get-args))))))
  (func (export "render") (param "input" string) (result string)
    (canon lift (core func $i "render") (memory (core memory $libc "memory")) (realloc (core func $libc "realloc")))))"#,
    )
    .unwrap()
}

#[test]
fn the_standard_system_interfaces_are_present_but_inert() {
    // The host process has an environment and arguments; the component sees neither.
    assert!(std::env::vars().next().is_some());
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path(), Limits::default());
    assert_eq!(run(&h, &wasi_guest(), "").unwrap(), "E0A0");
}

#[test]
fn an_import_the_host_does_not_provide_is_refused_at_load() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path(), Limits::default());
    let wasm = wat::parse_str(
        r#"(component
  (import "den-dash:secret/vault@0.1.0" (instance $v (export "open" (func))))
  (core module $m (func (export "f")))
  (core instance $i (instantiate $m))
  (func (export "render") (param "input" string) (result string)
    (canon lift (core func $i "f"))))"#,
    );
    // The text above doesn't even type-check as a component with that lift; any refusal before a
    // call is what matters, whether at parse, compile or load.
    let refused = match wasm {
        Err(_) => true,
        Ok(bytes) => match h.install(&bytes) {
            Err(_) => true,
            Ok(i) => h.load(&i.key).is_err(),
        },
    };
    assert!(refused);

    // And a well-formed component that imports something unknown is refused at load.
    let unknown = wat::parse_str(
        r#"(component
  (import "den-dash:secret/vault@0.1.0" (instance $v (export "open" (func))))
  (core module $m
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 1024))
    (func (export "render") (param i32 i32) (result i32) (i32.const 8)))
  (core instance $i (instantiate $m))
  (func (export "render") (param "input" string) (result string)
    (canon lift (core func $i "render") (memory (core memory $i "memory")) (realloc (core func $i "realloc")))))"#,
    )
    .unwrap();
    let installed = h.install(&unknown).unwrap();
    let err = h
        .load(&installed.key)
        .err()
        .expect("an unknown import is refused");
    assert!(
        format!("{err:#}").contains("den-dash:secret/vault"),
        "{err:#}"
    );
}

#[test]
fn the_memory_limit_covers_all_of_a_calls_memories_together() {
    let tmp = tempfile::tempdir().unwrap();
    let limit = 1536 * 1024; // 1.5 MiB
    let h = host(
        tmp.path(),
        Limits {
            memory: limit,
            ..Limits::default()
        },
    );
    // Two core modules, each with a 1 MiB memory: 2 MiB in all, though each alone fits.
    let two = wat::parse_str(
        r#"(component
  (core module $a (memory (export "memory") 16)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 1024))
    (func (export "render") (param i32 i32) (result i32)
      (i32.store (i32.const 8) (i32.const 0)) (i32.store (i32.const 12) (i32.const 0)) (i32.const 8)))
  (core module $b (memory (export "memory") 16))
  (core instance $a (instantiate $a))
  (core instance $b (instantiate $b))
  (func (export "render") (param "input" string) (result string)
    (canon lift (core func $a "render") (memory (core memory $a "memory")) (realloc (core func $a "realloc")))))"#,
    )
    .unwrap();
    assert_eq!(run(&h, &two, "").unwrap_err(), CallError::Memory);
    // One of them alone is within the limit.
    assert_eq!(run(&h, &guest(16, ECHO), "fits").unwrap(), "fits");
    // Growing one memory past what is left is refused too.
    let grows = guest(16, "(drop (memory.grow (i32.const 9))) (i32.const 8)");
    assert_eq!(run(&h, &grows, "").unwrap_err(), CallError::Memory);
}

#[cfg(unix)]
#[test]
fn an_existing_cache_open_to_others_is_made_private_and_links_are_refused() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("components");
    std::fs::create_dir(&cache).unwrap();
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o777)).unwrap();
    let h = host(tmp.path(), Limits::default());
    assert_eq!(
        mode(&cache),
        0o700,
        "an existing open cache is tightened before use"
    );

    // A cache that is a symbolic link is refused.
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, tmp.path().join("linked-cache")).unwrap();
    assert!(
        Host::new(
            &tmp.path().join("linked-cache"),
            Path::new(env!("CARGO_BIN_EXE_den-dash")),
            Limits::default()
        )
        .is_err()
    );

    // An artifact that has become readable or writable by others, or a link, is not loaded.
    let installed = h.install(&guest(1, ECHO)).unwrap();
    let artifact = cache.join(format!("{}.cwasm", installed.key));
    std::fs::set_permissions(&artifact, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(
        h.load(&installed.key).is_err(),
        "a group- or world-writable artifact is refused"
    );
    std::fs::set_permissions(&artifact, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(h.load(&installed.key).is_ok());
    let real = tmp.path().join("real.cwasm");
    std::fs::rename(&artifact, &real).unwrap();
    std::os::unix::fs::symlink(&real, &artifact).unwrap();
    assert!(
        h.load(&installed.key).is_err(),
        "a linked artifact is refused"
    );

    // And if the cache directory is opened up while the host runs, loading stops.
    std::fs::remove_file(&artifact).unwrap();
    std::fs::rename(&real, &artifact).unwrap();
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(
        h.load(&installed.key).is_err(),
        "a cache opened to others is refused"
    );
}

/// A cached component loads from a directory on a noexec mount, as a systemd unit's StateDirectory
/// can be: the host reads the artifact into memory, and never maps the file itself executable.
/// It needs such a mount, so it is left out of the default run. CI mounts a tmpfs with noexec and
/// names it in DEN_DASH_NOEXEC_DIR; locally:
///   sudo mount -t tmpfs -o noexec,nosuid,nodev,mode=1777,size=64m tmpfs /mnt/nx
///   DEN_DASH_NOEXEC_DIR=/mnt/nx cargo test --test component -- --ignored noexec
#[cfg(unix)]
#[test]
#[ignore = "needs a noexec mount named by DEN_DASH_NOEXEC_DIR (CI provides one)"]
fn a_cached_component_loads_from_a_noexec_directory() {
    let root = std::env::var_os("DEN_DASH_NOEXEC_DIR")
        .expect("DEN_DASH_NOEXEC_DIR names a directory on a noexec mount");
    // A fresh owner-only directory inside the mount: the host trusts only a private cache.
    let tmp = tempfile::Builder::new()
        .prefix("den-dash-noexec-")
        .tempdir_in(&root)
        .unwrap();

    // The mount really is noexec: a program copied there can't run.
    let program = tmp.path().join("true");
    std::fs::copy("/bin/true", &program).unwrap();
    let ran = std::process::Command::new(&program).status();
    assert_eq!(
        ran.map_err(|e| e.kind()).err(),
        Some(std::io::ErrorKind::PermissionDenied),
        "{} must be on a noexec mount",
        root.to_string_lossy()
    );

    let h = host(tmp.path(), Limits::default());
    let installed = h.install(&guest(1, ECHO)).unwrap();
    let artifact = tmp
        .path()
        .join("components")
        .join(format!("{}.cwasm", installed.key));

    // Mapping the artifact's file executable is what fails there (the error seen under systemd).
    // Safety: as in Host::load: this host's own compile process made it, just now, in this
    // owner-only directory, and Wasmtime checks it was compiled by this version and configuration.
    let mapped = unsafe { wasmtime::component::Component::deserialize_file(h.engine(), &artifact) };
    let e = format!(
        "{:#}",
        mapped
            .err()
            .expect("a file mapping on a noexec mount can't execute")
    );
    assert!(e.contains("executable"), "{e}");

    // The host's loader reads it into memory, and the component runs.
    let c = h.load(&installed.key).unwrap();
    assert_eq!(
        h.render(&c, r#"{"hello":"den"}"#).unwrap(),
        r#"{"hello":"den"}"#
    );
}
