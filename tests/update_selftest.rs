//! `den-dash update self-test` (D66, ADR 0009): it verifies its embedded bundle and release, reads
//! the updater's files as `update run` does, and writes nothing.
#![cfg(target_os = "linux")]

use den_dash::update::selftest;
use den_dash::update::state::State;

fn listing(d: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = walk(d);
    out.sort();
    out
}

fn walk(d: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(d).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push((p.display().to_string(), std::fs::read(&p).unwrap()));
        }
    }
    out
}

#[test]
fn it_passes_on_a_fresh_machine_and_on_one_that_has_run() {
    let d = tempfile::tempdir().unwrap();
    let (st, web) = (d.path().join("state"), d.path().join("web"));
    // Nothing there yet.
    assert_eq!(selftest::run(&st, &web), Ok(()));
    std::fs::create_dir_all(&st).unwrap();
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(st.join("state.json"), State::default().to_file()).unwrap();
    std::fs::write(
        web.join("update-settings.json"),
        r#"{"channel":"stable","mode":"notify"}"#,
    )
    .unwrap();
    let before = listing(d.path());
    assert_eq!(selftest::run(&st, &web), Ok(()));
    // It wrote nothing.
    assert_eq!(listing(d.path()), before);
    // Settings it can't read are "off": still a working updater.
    std::fs::write(web.join("update-settings.json"), "nonsense").unwrap();
    assert_eq!(selftest::run(&st, &web), Ok(()));
}

#[test]
fn a_state_it_can_t_read_fails_it() {
    let d = tempfile::tempdir().unwrap();
    let st = d.path().join("state");
    std::fs::create_dir_all(&st).unwrap();
    for bad in [&br#"{"format": 9}"#[..], b"not json"] {
        std::fs::write(st.join("state.json"), bad).unwrap();
        let e = selftest::run(&st, &d.path().join("web")).unwrap_err();
        assert!(e.starts_with("state.json"), "{e}");
    }
    // A link where state.json should be: refused, as update run refuses it.
    std::fs::remove_file(st.join("state.json")).unwrap();
    std::fs::write(d.path().join("elsewhere"), State::default().to_file()).unwrap();
    std::os::unix::fs::symlink(d.path().join("elsewhere"), st.join("state.json")).unwrap();
    assert!(selftest::run(&st, &d.path().join("web")).is_err());
}

#[test]
fn the_binary_runs_it() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args(["update", "self-test"])
        .output()
        .unwrap();
    // On a machine without the updater's directories: the verifier and the release still checked.
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "self-test: ok");
}
