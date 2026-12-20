//! Theme packs, format 1 (docs/adr/0002-theme-pack-format-1.md): a theme with fonts, art, sounds
//! and a night palette, installed from a local Git repository (no network), checked by content,
//! and served from Den Dash's own address.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::pack::install::{self, Options};
use den_dash::store::Store;
use den_dash::{fixture, samples, web};
use http_body_util::BodyExt;
use std::path::Path;
use std::process::Command;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

const MANIFEST: &str = r#"
format = "den-dash/pack@1"
id = "lantern"
name = "Lantern"
version = "1.0.0"
description = "A test theme with every kind of file."
license = "Apache-2.0"

[theme]
tokens = "tokens.toml"
vocabulary = "words.toml"

[[theme.fonts]]
family = "Sample Serif"
file = "fonts/sample.woff2"
weight = "100 900"
license = "OFL-1.1"
license_file = "fonts/OFL.txt"

[theme.art]
card-top = "art/arch.svg"
empty-state = "art/arch.svg"

[theme.sounds]
timer-done = "sounds/chime.wav"
"#;

const TOKENS: &str = r##"
[base.color]
paper = "#fbf3e4"
card = "#fffaf0"
ink = "#2b1d16"
stone = "#76604f"
door = "#0e6e73"
cream = "#fff8ec"
tile = "#a8431f"
seam = "#eadbc4"
ember = "#1a120d"
hearth = "#211812"
gold = "#c9ab78"
dusk = "#a88f68"
seam-dark = "#3a2c22"
door-dark = "#2c4644"
wick = "#c2ad86"
tile-dark = "#4e2a19"
[base.font]
body = ["Sample Serif", "serif"]
[base.spacing]
s = "0.5rem"
[base.radius]
r = "1rem"
[semantic]
background = "color.paper"
surface = "color.card"
text = "color.ink"
muted = "color.stone"
accent = "color.door"
on-accent = "color.cream"
warning = "color.tile"
border = "color.seam"
font-body = "font.body"
font-display = "font.body"
gap = "spacing.s"
padding = "spacing.s"
radius = "radius.r"
[night]
background = "color.ember"
surface = "color.hearth"
text = "color.gold"
muted = "color.dusk"
border = "color.seam-dark"
accent = "color.door-dark"
on-accent = "color.wick"
warning = "color.tile-dark"
"##;

const ARCH: &str = r#"<?xml version="1.0"?>
<!-- drawn for this test -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">
  <path d="M0 20 Q20 -10 40 20" fill="currentColor"/>
</svg>"#;

const WORDS: &str = r#"
[scenes]
night = "Candlelight"
[cards]
timers = "Pots on the stove"
[empty]
timers = "Nothing on the stove."
"#;

/// A minimal WOFF2 header: the signature, a flavour, the file's length and one table.
fn woff2(len: usize) -> Vec<u8> {
    let mut b = vec![0u8; len];
    b[0..4].copy_from_slice(b"wOF2");
    b[8..12].copy_from_slice(&(len as u32).to_be_bytes());
    b[12..14].copy_from_slice(&1u16.to_be_bytes());
    b
}

/// A silent PCM WAV of ms milliseconds, mono, 16 bit, 8 kHz.
fn wav(ms: u32) -> Vec<u8> {
    let data = 8000 * 2 * ms / 1000;
    let mut b = b"RIFF".to_vec();
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    for v in [
        16u32.to_le_bytes().to_vec(),
        1u16.to_le_bytes().to_vec(),
        1u16.to_le_bytes().to_vec(),
        8000u32.to_le_bytes().to_vec(),
        16000u32.to_le_bytes().to_vec(),
        2u16.to_le_bytes().to_vec(),
        16u16.to_le_bytes().to_vec(),
    ] {
        b.extend(v);
    }
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    b.resize(b.len() + data as usize, 0);
    b
}

fn files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("den-pack.toml", MANIFEST.as_bytes().to_vec()),
        ("tokens.toml", TOKENS.as_bytes().to_vec()),
        ("fonts/sample.woff2", woff2(96)),
        (
            "fonts/OFL.txt",
            b"SIL Open Font License, Version 1.1 (the text, in a real pack)".to_vec(),
        ),
        ("art/arch.svg", ARCH.as_bytes().to_vec()),
        ("words.toml", WORDS.as_bytes().to_vec()),
        ("sounds/chime.wav", wav(400)),
    ]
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

/// A pack repository with these files in one commit: its URL and the commit.
fn repo(root: &Path, files: &[(&str, Vec<u8>)]) -> (String, String) {
    let dir = root.join(format!(
        "repo-{}",
        std::process::id() ^ files.len() as u32 ^ rand_suffix()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet"]);
    for (path, bytes) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "--quiet", "-m", "pack"]);
    let sha = git(&dir, &["rev-parse", "HEAD"]);
    (format!("file://{}", dir.display()), sha)
}

fn rand_suffix() -> u32 {
    let mut r = [0u8; 4];
    getrandom::fill(&mut r).unwrap();
    u32::from_le_bytes(r)
}

fn install_files(store: &Store, root: &Path, files: &[(&str, Vec<u8>)]) -> Result<String, String> {
    let (url, sha) = repo(root, files);
    let opts = Options {
        allow_file_urls: true,
        ..Options::default()
    };
    install::install(
        store,
        &root.join("packs"),
        &url,
        &sha,
        false,
        &opts,
        "test",
        &mut |_, _| true,
    )
    .map(|i| i.commit)
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let res = app
        .clone()
        .oneshot(
            Request::get(uri)
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    (
        status,
        headers,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test]
async fn a_format_1_theme_is_installed_checked_and_served_from_den_dash() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(&tmp.path().join("den-dash.db")).unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let commit = install_files(&store, tmp.path(), &files()).unwrap();

    // The art is stored as the pack gave it; what is served is Den Dash's own writing of it.
    let stored = tmp.path().join("packs/lantern").join(&commit);
    assert_eq!(
        std::fs::read(stored.join("sounds/chime.wav")).unwrap(),
        wav(400)
    );
    store.set_active_theme("lantern", "test").unwrap();
    let state = web::AppState::with_packs(store, None, Some(tmp.path().join("packs")));
    let app = web::router(state.clone());
    let rev = state.store.packs_rev().unwrap();

    let (status, _, css) = get(&app, "/theme.css").await;
    assert_eq!(status, StatusCode::OK);
    let css = String::from_utf8(css).unwrap();
    for want in [
        format!(
            "@font-face{{font-family:\"Sample Serif\";src:url(/theme/{rev}/font/0) format(\"woff2\");font-weight:100 900;font-style:normal;font-display:swap}}"
        ),
        format!("--dd-art-card-top:url(/theme/{rev}/art/card-top);"),
        "html.dd-dim:root{--dd-background:var(--dd-base-color-ember);".to_string(),
        // Den Dash's own rule for the slot, drawing the art above the clock as an image.
        "html.dd-app .card-clock::before{content:\"\";".to_string(),
        "background:var(--dd-art-card-top) no-repeat center/contain".to_string(),
    ] {
        assert!(css.contains(&want), "{want} in {css}");
    }
    // Only the slots the theme fills get a rule.
    for absent in [
        ".dd-bar{background",
        ".v-slide-in::after",
        ".dd-voice-listening::before",
    ] {
        assert!(!css.contains(absent), "{absent} in {css}");
    }

    let (status, h, svg) = get(&app, &format!("/theme/{rev}/art/card-top")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(
        h[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; style-src 'unsafe-inline'"
    );
    assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        String::from_utf8(svg).unwrap(),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 40 20\"><path d=\"M0 20 Q20 -10 40 20\" fill=\"currentColor\"/></svg>"
    );
    let (status, h, font) = get(&app, &format!("/theme/{rev}/font/0")).await;
    assert_eq!(
        (status, &h[header::CONTENT_TYPE]),
        (StatusCode::OK, &"font/woff2".parse().unwrap())
    );
    assert_eq!(font, woff2(96));
    let (status, h, sound) = get(&app, &format!("/theme/{rev}/sound/timer-done")).await;
    assert_eq!(
        (status, &h[header::CONTENT_TYPE]),
        (StatusCode::OK, &"audio/wav".parse().unwrap())
    );
    assert_eq!(sound, wav(400));
    // Only what the theme has, at the current address.
    for uri in [
        format!("/theme/{}/art/card-top", rev + 1),
        format!("/theme/{rev}/art/listening"),
        format!("/theme/{rev}/font/1"),
        format!("/theme/{rev}/sound/turn-start"),
        format!("/theme/{rev}/tokens/0"),
        format!("/theme/{rev}/art/..%2Fden-pack.toml"),
    ] {
        assert_eq!(get(&app, &uri).await.0, StatusCode::NOT_FOUND, "{uri}");
    }

    // A client drawing the scene itself is told where the art and sounds are, and the night colours.
    let (status, _, json) = get(&app, "/api/v0/displays/kitchen-panel/scenes/day-board").await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&json));
    let v: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(
        v["theme"]["art"]["card-top"],
        format!("/theme/{rev}/art/card-top")
    );
    assert_eq!(
        v["theme"]["sounds"]["timer-done"],
        format!("/theme/{rev}/sound/timer-done")
    );
    assert_eq!(v["theme"]["night"]["text"], "#c9ab78");

    // The theme's words: a scene still called what its template calls it, and a card without a
    // title of its own, take the theme's word; a scene an adult renamed keeps its name.
    let tpl = den_dash::pack::Registry::builtin_only()
        .display_template("day-board/day-board")
        .unwrap()
        .template
        .clone();
    state
        .store
        .add_template_scenes(
            "kitchen-panel",
            "day-board/day-board",
            &tpl.scenes,
            &tpl.rules,
            "test",
        )
        .unwrap();
    let (_, _, json) = get(&app, "/api/v0/displays/kitchen-panel").await;
    let v: serde_json::Value = serde_json::from_slice(&json).unwrap();
    let names: Vec<(String, String)> = v["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap().into(),
                s["name"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert!(
        names.contains(&("night".into(), "Candlelight".into())),
        "{names:?}"
    );
    assert!(
        names.contains(&("board".into(), "Day board".into())),
        "{names:?}"
    );
    // A scene the household named on Settings (D63) keeps its name, even the template's own word.
    let night = tpl
        .scenes
        .iter()
        .find(|s| s.id == "night")
        .unwrap()
        .name
        .clone();
    assert!(
        state
            .store
            .rename_scene("kitchen-panel", "night", Some(&night), &night, "test")
            .unwrap()
    );
    let (_, _, json) = get(&app, "/api/v0/displays/kitchen-panel").await;
    let v: serde_json::Value = serde_json::from_slice(&json).unwrap();
    let named = v["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "night")
        .unwrap();
    assert_eq!(named["name"], night.as_str(), "{v}");
    let (_, _, json) = get(&app, "/api/v0/displays/kitchen-panel/scenes/board").await;
    let board = String::from_utf8(json).unwrap();
    assert!(
        board.contains("Pots on the stove") && !board.contains("\"Timers\""),
        "{board}"
    );
    assert!(css.contains(".v-empty::before"), "{css}");

    // The display page may load fonts, pictures and sounds only from this server.
    let (_, h, _) = get(&app, "/d/kitchen-panel").await;
    let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(
        csp.contains("media-src 'self'") && csp.contains("font-src 'self'"),
        "{csp}"
    );

    // Checked on every load too: art changed on disk after the install no longer loads, and the
    // theme falls back to the default.
    std::fs::write(
        stored.join("art/arch.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
    )
    .unwrap();
    state.store.set_active_theme("lantern", "test").unwrap();
    let (_, _, css) = get(&app, "/theme.css").await;
    let css = String::from_utf8(css).unwrap();
    assert!(
        !css.contains("Sample Serif") && css.contains("--dd-base-color-paper:#f4f1ea"),
        "{css}"
    );
}

#[test]
fn a_theme_that_breaks_a_rule_is_refused_with_the_reason() {
    let swap = |path: &'static str, bytes: Vec<u8>| -> Vec<(&'static str, Vec<u8>)> {
        files()
            .into_iter()
            .map(|(p, b)| {
                if p == path {
                    (p, bytes.clone())
                } else {
                    (p, b)
                }
            })
            .collect()
    };
    let manifest = |from: &str, to: &str| -> Vec<(&'static str, Vec<u8>)> {
        swap("den-pack.toml", MANIFEST.replacen(from, to, 1).into_bytes())
    };
    for (files, why) in [
        (swap("art/arch.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>".to_vec()), "<script> isn't accepted"),
        (swap("art/arch.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"><image href=\"https://example.com/a.png\"/></svg>".to_vec()), "<image> isn't accepted"),
        (swap("fonts/sample.woff2", b"\x00\x01\x00\x00 a TrueType font, renamed".to_vec()), "not a WOFF2 font"),
        (swap("sounds/chime.wav", wav(5000)), "plays for 5000 ms"),
        (swap("sounds/chime.wav", b"ID3 an mp3, renamed".to_vec()), "not an Ogg Opus or WAV"),
        (manifest("OFL-1.1", "proprietary"), "license must be OFL-1.1 or Apache-2.0"),
        (manifest("den-dash/pack@1", "den-dash/pack@0"), "needs format = \"den-dash/pack@1\""),
        (manifest("card-top =", "sidebar ="), "theme.art.sidebar is not a place for art"),
        (manifest("art/arch.svg", "art/arch.png"), "ending in .svg"),
        (manifest("art/arch.svg", "../arch.svg"), "relative path"),
        (swap("tokens.toml", TOKENS.replace("gold = \"#c9ab78\"", "gold = \"#e9c88f\"").into_bytes()), "too bright for a dim scene"),
        (files().into_iter().filter(|(p, _)| *p != "fonts/OFL.txt").collect(), "fonts/OFL.txt is not in commit"),
        (swap("words.toml", b"[scenes]\nnite = \"Candlelight\"\n".to_vec()), "words.toml: [scenes] nite: there is no such scene"),
        (swap("words.toml", b"[cards]\ntimer = \"Pots\"\n".to_vec()), "no such card kind"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        let e = install_files(&store, tmp.path(), &files).expect_err(why);
        assert!(e.contains(why), "{why}: {e}");
        assert!(store.installed_pack("lantern").unwrap().is_none());
    }
}
