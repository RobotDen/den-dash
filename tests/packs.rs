//! Installing packs from a Git repository pinned to a commit, against local repositories made in
//! each test (no network), and using them on a display.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use den_dash::pack::install::{self, Options};
use den_dash::pack::{Installed, Registry};
use den_dash::store::Store;
use den_dash::{fixture, samples, web};
use http_body_util::BodyExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tower::ServiceExt;

const THEME_MANIFEST: &str = r#"
format = "den-dash/pack@0"
id = "night"
name = "Night"
version = "1.0.0"
description = "A dark theme for the hallway at night."
license = "Apache-2.0"

[theme]
tokens = "tokens.toml"
"#;

fn tokens(background: &str) -> String {
    format!(
        r##"
[base.color]
bg = "{background}"
panel = "#1b1f27"
ink = "#e8e6e1"
dim = "#9aa0a8"
glow = "#7fb8a4"
dark = "#0d0f13"
amber = "#d99a3c"
line = "#2a2f39"
[base.font]
body = ["system-ui", "sans-serif"]
[base.spacing]
s = "0.5rem"
[base.radius]
r = "4px"
[semantic]
background = "color.bg"
surface = "color.panel"
text = "color.ink"
muted = "color.dim"
accent = "color.glow"
on-accent = "color.dark"
warning = "color.amber"
border = "color.line"
font-body = "font.body"
font-display = "font.body"
gap = "spacing.s"
padding = "spacing.s"
radius = "radius.r"
"##
    )
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Sample Author",
            "-c",
            "user.email=author@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A pack repository with one commit per entry of `commits` (each a list of files to write).
fn repo(root: &Path, commits: &[&[(&str, &str)]]) -> (String, Vec<String>) {
    let dir = root.join("pack-repo");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet"]);
    let mut shas = Vec::new();
    for files in commits {
        for (path, text) in *files {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "--quiet", "--allow-empty", "-m", "pack"]);
        shas.push(git(&dir, &["rev-parse", "HEAD"]));
    }
    (format!("file://{}", dir.display()), shas)
}

fn local() -> Options {
    Options {
        allow_file_urls: true,
        ..Options::default()
    }
}

struct Env {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    packs: PathBuf,
    store: Store,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    Env {
        packs: root.join("data").join("packs"),
        store: Store::open_in_memory().unwrap(),
        root,
        _tmp: tmp,
    }
}

fn install(e: &Env, url: &str, commit: &str, replace: bool) -> Result<Installed, String> {
    install::install(
        &e.store,
        &e.packs,
        url,
        commit,
        replace,
        &local(),
        "test",
        &mut |_, _| true,
    )
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn installs_exactly_the_pinned_commit_privately() {
    let e = env();
    let (url, shas) = repo(
        &e.root,
        &[
            &[
                ("den-pack.toml", THEME_MANIFEST),
                ("tokens.toml", &tokens("#101318")),
            ],
            &[("tokens.toml", &tokens("#ff0000"))],
        ],
    );
    // The older commit, not the branch's tip.
    let got = install(&e, &url, &shas[0], false).unwrap();
    assert_eq!(got.id, "night");
    assert_eq!(got.commit, shas[0]);

    let dir = e.packs.join("night").join(&shas[0]);
    let stored = std::fs::read_to_string(dir.join("tokens.toml")).unwrap();
    assert!(stored.contains("#101318") && !stored.contains("#ff0000"));
    #[cfg(unix)]
    {
        assert_eq!(mode(&e.packs), 0o700);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("tokens.toml")), 0o600);
    }
    // Only the files the manifest names are stored, and no Git data or scratch is left behind.
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|d| d.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["den-pack.toml", "tokens.toml"]);
    let leftovers: Vec<_> = std::fs::read_dir(&e.packs)
        .unwrap()
        .map(|d| d.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(leftovers, ["night"]);

    let actions: Vec<_> = e
        .store
        .recent_events(1)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert_eq!(actions, ["pack.installed"]);
}

#[test]
fn a_pack_never_changes_silently() {
    let e = env();
    let (url, shas) = repo(
        &e.root,
        &[
            &[
                ("den-pack.toml", THEME_MANIFEST),
                ("tokens.toml", &tokens("#101318")),
            ],
            &[("tokens.toml", &tokens("#202428"))],
        ],
    );
    install(&e, &url, &shas[0], false).unwrap();
    let err = install(&e, &url, &shas[1], false).unwrap_err();
    assert!(
        err.contains("already installed") && err.contains("--replace"),
        "{err}"
    );

    let got = install(&e, &url, &shas[1], true).unwrap();
    assert_eq!(got.commit, shas[1]);
    assert!(e.packs.join("night").join(&shas[1]).is_dir());
    assert!(
        !e.packs.join("night").join(&shas[0]).exists(),
        "the old commit's files are removed"
    );
}

#[test]
fn nothing_is_stored_unless_confirmed() {
    let e = env();
    let (url, shas) = repo(
        &e.root,
        &[&[
            ("den-pack.toml", THEME_MANIFEST),
            ("tokens.toml", &tokens("#101318")),
        ]],
    );
    let mut seen = None;
    let err = install::install(
        &e.store,
        &e.packs,
        &url,
        &shas[0],
        false,
        &local(),
        "test",
        &mut |f, _| {
            seen = Some(f.pack.manifest.id.clone());
            false
        },
    )
    .unwrap_err();
    assert_eq!(err, "not installed");
    assert_eq!(seen.as_deref(), Some("night"));
    assert!(e.store.installed_packs().unwrap().is_empty());
    assert!(!e.packs.join("night").exists());
}

#[test]
fn refuses_refs_unknown_commits_and_local_urls() {
    let e = env();
    let (url, shas) = repo(
        &e.root,
        &[&[
            ("den-pack.toml", THEME_MANIFEST),
            ("tokens.toml", &tokens("#101318")),
        ]],
    );
    for reference in ["main", "HEAD", &shas[0][..12]] {
        let err = install(&e, &url, reference, false).unwrap_err();
        assert!(
            err.contains("full 40-character commit id"),
            "{reference}: {err}"
        );
    }
    let missing = "0123456789abcdef0123456789abcdef01234567";
    let err = install(&e, &url, missing, false).unwrap_err();
    assert!(err.contains("fetching"), "{err}");

    // Without the test-only switch, a local path is refused like any non-https URL.
    let err = install::install(
        &e.store,
        &e.packs,
        &url,
        &shas[0],
        false,
        &Options::default(),
        "test",
        &mut |_, _| true,
    )
    .unwrap_err();
    assert!(err.contains("only https://"), "{err}");
    assert!(e.store.installed_packs().unwrap().is_empty());
}

/// (what it is, the files in the commit, what the refusal says)
type Case = (&'static str, Vec<(&'static str, String)>, &'static str);

#[test]
fn refuses_unsafe_or_invalid_pack_contents() {
    let big = "#".repeat(install::MAX_FILE_BYTES as usize + 1);
    let cases: Vec<Case> = vec![
        (
            "no manifest",
            vec![("tokens.toml", tokens("#101318"))],
            "den-pack.toml is not in commit",
        ),
        (
            "a missing file",
            vec![("den-pack.toml", THEME_MANIFEST.into())],
            "tokens.toml is not in commit",
        ),
        (
            "a built-in id",
            vec![
                (
                    "den-pack.toml",
                    THEME_MANIFEST.replace("\"night\"", "\"sample-theme\""),
                ),
                ("tokens.toml", tokens("#101318")),
            ],
            "built into Den Dash",
        ),
        (
            "Den Dash's own id",
            vec![
                (
                    "den-pack.toml",
                    THEME_MANIFEST.replace("\"night\"", "\"den-dash\""),
                ),
                ("tokens.toml", tokens("#101318")),
            ],
            "reserved for what Den Dash keeps itself",
        ),
        (
            "a script in the theme",
            vec![
                ("den-pack.toml", THEME_MANIFEST.into()),
                ("tokens.toml", tokens("url(https://example.com/x)")),
            ],
            "expected a hex colour",
        ),
        (
            "permissions in a pack",
            vec![
                (
                    "den-pack.toml",
                    format!("{THEME_MANIFEST}\n[permissions]\nnetwork = [\"example.com\"]\n"),
                ),
                ("tokens.toml", tokens("#101318")),
            ],
            "permissions",
        ),
        (
            "an oversized file",
            vec![
                ("den-pack.toml", THEME_MANIFEST.into()),
                ("tokens.toml", big),
            ],
            "larger than",
        ),
    ];
    for (what, files, needle) in cases {
        let e = env();
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let (url, shas) = repo(&e.root, &[&files]);
        let err = install(&e, &url, &shas[0], false).expect_err(what);
        assert!(err.contains(needle), "{what}: {err}");
        assert!(e.store.installed_packs().unwrap().is_empty(), "{what}");
        assert!(!e.packs.join("night").exists(), "{what}");
    }
}

/// Text that doesn't compress much: pseudo-random hex (about half a byte of entropy per character).
fn noise(bytes: usize) -> String {
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    (0..bytes)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            char::from_digit((x & 0xf) as u32, 16).unwrap()
        })
        .collect()
}

#[test]
fn a_fetch_larger_than_the_download_cap_is_refused_and_leaves_nothing() {
    let e = env();
    // A valid pack, plus a large file the manifest never names: the cap is about what the fetch
    // downloads, not only what the pack uses.
    let big = noise(6 * 1024 * 1024);
    let (url, shas) = repo(
        &e.root,
        &[&[
            ("den-pack.toml", THEME_MANIFEST),
            ("tokens.toml", &tokens("#101318")),
            ("assets/noise.txt", &big),
        ]],
    );
    let capped = Options {
        max_download_bytes: 1024 * 1024,
        ..local()
    };
    let err = install::install(
        &e.store,
        &e.packs,
        &url,
        &shas[0],
        false,
        &capped,
        "test",
        &mut |_, _| true,
    )
    .unwrap_err();
    assert!(err.contains("larger than 1048576 bytes"), "{err}");
    assert!(e.store.installed_packs().unwrap().is_empty());
    let leftovers: Vec<_> = std::fs::read_dir(&e.packs)
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(leftovers.is_empty(), "scratch left behind: {leftovers:?}");

    // The same repository installs under the default cap, so the cap is what refused it.
    install(&e, &url, &shas[0], false).unwrap();
}

#[test]
fn an_object_that_inflates_past_the_cap_is_refused_quickly() {
    let e = env();
    // 16 MiB of zeros compresses to a few kilobytes: small on the wire and on disk, huge in memory
    // once inflated. The cap must hold for what objects inflate to, not only for the download.
    let zeros = "\0".repeat(16 * 1024 * 1024);
    let (url, shas) = repo(
        &e.root,
        &[&[
            ("den-pack.toml", THEME_MANIFEST),
            ("tokens.toml", &tokens("#101318")),
            ("assets/zeros.bin", &zeros),
        ]],
    );
    let capped = Options {
        max_download_bytes: 1024 * 1024,
        ..local()
    };
    let started = std::time::Instant::now();
    let err = install::install(
        &e.store,
        &e.packs,
        &url,
        &shas[0],
        false,
        &capped,
        "test",
        &mut |_, _| true,
    )
    .unwrap_err();
    assert!(err.contains("larger than 1048576 bytes"), "{err}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "refused only after {:?}",
        started.elapsed()
    );
    assert!(e.store.installed_packs().unwrap().is_empty());
    let leftovers: Vec<_> = std::fs::read_dir(&e.packs)
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(leftovers.is_empty(), "scratch left behind: {leftovers:?}");
}

#[cfg(unix)]
#[test]
fn refuses_a_symbolic_link_in_place_of_a_file() {
    let e = env();
    let dir = e.root.join("pack-repo");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet"]);
    std::fs::write(dir.join("den-pack.toml"), THEME_MANIFEST).unwrap();
    std::os::unix::fs::symlink("/etc/hostname", dir.join("tokens.toml")).unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "--quiet", "-m", "pack"]);
    let sha = git(&dir, &["rev-parse", "HEAD"]);
    let err = install(&e, &format!("file://{}", dir.display()), &sha, false).unwrap_err();
    assert!(err.contains("not a regular file"), "{err}");
}

#[test]
fn an_installed_card_pack_renders_from_its_template() {
    let e = env();
    let manifest = r#"
format = "den-dash/pack@0"
id = "big-clock"
name = "Big clock"
version = "0.1.0"
description = "A clock with a greeting."
license = "Apache-2.0"

[[cards]]
id = "greeting"
name = "Greeting"
data = "time"
template = "cards/greeting.toml"
"#;
    let template = r#"
[view]
type = "stack"
children = [
  { type = "badge", tone = "accent", text = "Hello, {{ settings.who | default \"everyone\" }}" },
  { type = "text", style = "display", text = "{{ now | time \"12h\" }}" },
]
"#;
    let (url, shas) = repo(
        &e.root,
        &[&[
            ("den-pack.toml", manifest),
            ("cards/greeting.toml", template),
        ]],
    );
    install(&e, &url, &shas[0], false).unwrap();
    let reg = Registry::load(&e.store.installed_packs().unwrap(), &e.packs, None);
    let card = reg.card("big-clock/greeting").expect("the installed card");
    let view = card.template.render(&den_dash::pack::card_data(
        "g",
        &serde_json::json!({ "who": "the hallway" }),
        serde_json::json!({ "now": "2026-12-03T21:15:00Z" }),
    ));
    let text = serde_json::to_string(&view).unwrap();
    assert!(
        text.contains("Hello, the hallway") && text.contains("9:15 PM"),
        "{text}"
    );
}

/// The admin session the display tests use: display pages answer only paired screens and the
/// admin (D32). Each test's store gets it with `store.add_admin_session(ADMIN, 3600)`.
const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, String) {
    let res = app
        .clone()
        .oneshot(
            Request::get(uri)
                .header(axum::http::header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn a_display_switches_to_an_installed_theme_without_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let packs = tmp.path().join("packs");
    let store = Store::open(&tmp.path().join("den-dash.db")).unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let state = web::AppState::with_packs(store, None, Some(packs.clone()));
    let app = web::router(state.clone());

    let (status, page) = get(&app, "/d/kitchen-panel").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains("href=\"/theme.css\""),
        "the page links the theme"
    );
    let (_, theme) = get(&app, "/theme.css").await;
    assert!(
        theme.contains("--dd-base-color-paper:#f4f1ea"),
        "the sample theme by default"
    );
    assert!(
        page.contains("class=\"v-text v-display\""),
        "the clock is drawn from its view tree"
    );

    let (url, shas) = repo(
        tmp.path(),
        &[&[
            ("den-pack.toml", THEME_MANIFEST),
            ("tokens.toml", &tokens("#101318")),
        ]],
    );
    install::install(
        &state.store,
        &packs,
        &url,
        &shas[0],
        false,
        &local(),
        "test",
        &mut |_, _| true,
    )
    .unwrap();
    state.store.set_active_theme("night", "test").unwrap();

    let (_, page) = get(&app, "/theme.css").await;
    assert!(
        page.contains("--dd-base-color-bg:#101318"),
        "the new theme is in use"
    );
    assert!(!page.contains("--dd-base-color-paper"));

    let (status, json) = get(&app, "/api/v0/packs").await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["theme"], "night");
    let ids: Vec<&str> = v["packs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "basic-cards",
            "casita",
            "day-board",
            "hermes",
            "home-assistant",
            "ical",
            "immich",
            "json-feed",
            "lab",
            "ledger",
            "mqtt-status",
            "music-assistant",
            "night",
            "picture-frame",
            "push",
            "sample-data",
            "sample-theme"
        ]
    );
}

#[tokio::test]
async fn the_scene_api_serves_view_trees_and_theme_tokens() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_LAB).unwrap(), "test")
        .unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = web::router(web::AppState::new(store, None));
    let lab = fixture::parse(samples::SAMPLE_LAB).unwrap();
    // The bench tablet, whose scene has a list card.
    let d = &lab.displays[1];
    let s = &d.scenes[0];
    let (status, json) = get(&app, &format!("/api/v0/displays/{}/scenes/{}", d.id, s.id)).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["theme"]["id"], "sample-theme");
    assert_eq!(v["theme"]["tokens"]["background"], "#f4f1ea");
    let cards = v["cards"].as_array().unwrap();
    assert_eq!(cards.len(), s.cards.len());
    for c in cards {
        assert_eq!(c["view"]["type"], "stack", "{c}");
    }
    let list = cards.iter().find(|c| c["kind"] == "list").unwrap();
    assert_eq!(list["view"]["children"][0]["style"], "title");

    let (status, _) = get(&app, &format!("/api/v0/displays/{}/scenes/nope", d.id)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
