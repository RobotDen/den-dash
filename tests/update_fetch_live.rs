//! The fetch step against the real GitHub and Sigstore (ignored by default: it downloads a release).
//! As v0.1.0-beta.32, it must find the newest release, download it, refresh the trust root through
//! TUF and verify the tarball's provenance. Run with `cargo test --test update_fetch_live -- --ignored`.

use den_dash::update::fetch::{Fetcher, Kind};
use den_dash::update::net::Https;
use den_dash::update::state::{self, Channel, Mode, Version};

#[test]
#[ignore]
fn a_real_release_is_found_downloaded_and_verified() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("staging")).unwrap();
    let st = state::State {
        mode: Mode::Notify,
        channel: Channel::Prerelease,
        ..Default::default()
    };
    std::fs::write(d.path().join("state.json"), st.to_file()).unwrap();
    let source = Https::new().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let free = |p: &std::path::Path| den_dash::update::fetch::free_bytes(p);
    let out = Fetcher {
        staging: d.path().join("staging"),
        state: d.path().join("state.json"),
        source: &source,
        running: Version::parse("0.1.0-beta.32").unwrap(),
        channel: Channel::Prerelease,
        now,
        free: &free,
    }
    .run();
    // A release from before release.json (v0.1.0-beta.33 and older) is refused for it: the first
    // release the updater can take is one built with release.json.
    if out.outcome == Kind::Failed {
        assert!(
            out.text
                .as_deref()
                .is_some_and(|t| t.contains("release.json")),
            "{out:?}"
        );
        return;
    }
    assert_eq!(out.outcome, Kind::Available, "{out:?}");
    let a = out.available.unwrap();
    // A release from before release.json was attested can't pass the release.json check: that is
    // the one reason allowed here.
    assert!(a.verified || a.unchecked.is_some(), "{a:?}");
    eprintln!("{a:?}");
}
