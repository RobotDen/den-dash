use super::*;

/// A minimal WOFF2 header: the signature, a flavour, the file's length and one table.
pub fn woff2(len: usize) -> Vec<u8> {
    let mut b = vec![0u8; len];
    b[0..4].copy_from_slice(b"wOF2");
    b[4..8].copy_from_slice(b"\x00\x01\x00\x00");
    b[8..12].copy_from_slice(&(len as u32).to_be_bytes());
    b[12..14].copy_from_slice(&1u16.to_be_bytes());
    b
}

/// A PCM WAV of ms milliseconds, mono, 16 bit, 8 kHz, silent.
pub fn wav(ms: u32) -> Vec<u8> {
    let data = 8000 * 2 * ms / 1000;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&8000u32.to_le_bytes());
    b.extend_from_slice(&16000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    b.resize(b.len() + data as usize, 0);
    b
}

fn ogg_page(granule: u64, payload: &[u8]) -> Vec<u8> {
    let mut b = b"OggS\x00\x00".to_vec();
    b.extend_from_slice(&granule.to_le_bytes());
    b.extend_from_slice(&[0u8; 12]); // serial, sequence, checksum
    b.push(1);
    b.push(payload.len() as u8);
    b.extend_from_slice(payload);
    b
}

/// An Ogg Opus stream of ms milliseconds (its pages' granule positions; the packets are stand-ins).
pub fn opus(ms: u64) -> Vec<u8> {
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend_from_slice(&312u16.to_le_bytes()); // pre-skip
    head.extend_from_slice(&48000u32.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    let mut b = ogg_page(0, &head);
    b.extend(ogg_page(0, b"OpusTags\x00\x00\x00\x00\x00\x00\x00\x00"));
    b.extend(ogg_page(312 + ms * 48, &[0xfc; 40]));
    b
}

#[test]
fn a_woff2_font_is_recognised_by_its_content() {
    assert!(check_woff2(&woff2(64)).is_ok());
    let mut wrong_length = woff2(64);
    wrong_length[11] = 1;
    for (bytes, why) in [
        (b"wOFF\x00\x01\x00\x00".repeat(8), "not a WOFF2 font"),
        (wrong_length, "another length"),
        (woff2(MAX_FONT_BYTES + 1), "larger than"),
    ] {
        let e = check_woff2(&bytes).unwrap_err();
        assert!(e.contains(why), "{e}");
    }
    // A TrueType font renamed .woff2 is still not one.
    assert!(check_woff2(&[0, 1, 0, 0].repeat(20)).is_err());
}

#[test]
fn a_sound_is_a_short_opus_or_wav_cue() {
    assert_eq!(check_sound(&wav(500)).unwrap(), SoundKind::Wav);
    assert_eq!(check_sound(&opus(1200)).unwrap(), SoundKind::Opus);
    let e = check_sound(&wav(3500)).unwrap_err();
    assert!(e.contains("plays for 3500 ms"), "{e}");
    let e = check_sound(&opus(4000)).unwrap_err();
    assert!(e.contains("plays for 4000 ms"), "{e}");
    // MP3, a WAV that isn't PCM, a truncated WAV, an Ogg stream that isn't Opus.
    assert!(check_sound(b"ID3\x04\x00\x00\x00\x00\x00\x00").is_err());
    let mut float = wav(200);
    float[20] = 3;
    assert!(check_sound(&float).unwrap_err().contains("not PCM"));
    let mut short = wav(200);
    short.truncate(100);
    assert!(check_sound(&short).is_err());
    // A granule position near the top of u64 (the file's own number): refused as too long, never
    // an overflow that wraps to a short sound or a panic.
    let mut huge = opus(200);
    let last = huge.len() - (27 + 1 + 40);
    huge[last + 6..last + 14].copy_from_slice(&(u64::MAX - 1).to_le_bytes());
    let e = check_sound(&huge).unwrap_err();
    assert!(e.contains("plays for"), "{e}");
    let mut vorbis = opus(200);
    vorbis[28..36].copy_from_slice(b"\x01vorbis\x00");
    assert!(check_sound(&vorbis).unwrap_err().contains("no OpusHead"));
}

const ART: &str = r##"<?xml version="1.0"?>
<!-- a comment that goes -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">
  <title>A roof tile &amp; its shadow</title>
  <defs><linearGradient id="clay"><stop offset="0" stop-color="#a8431f"/></linearGradient></defs>
  <path d="M0 20 Q10 0 20 20" fill="url(#clay)" stroke="currentColor"/>
  <use href="#clay" transform="translate(20 0)"/>
</svg>"##;

#[test]
fn art_is_written_out_again_without_comments_or_whitespace() {
    let svg = sanitize_svg(ART.as_bytes()).unwrap();
    assert_eq!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 40 20\"><title>A roof tile &amp; its shadow</title><defs><linearGradient id=\"clay\"><stop offset=\"0\" stop-color=\"#a8431f\"/></linearGradient></defs><path d=\"M0 20 Q10 0 20 20\" fill=\"url(#clay)\" stroke=\"currentColor\"/><use href=\"#clay\" transform=\"translate(20 0)\"/></svg>"
    );
    // What Den Dash writes is accepted again, unchanged.
    assert_eq!(sanitize_svg(svg.as_bytes()).unwrap(), svg);
}

#[test]
fn art_that_could_run_or_reach_out_is_refused() {
    let wrap = |inner: &str| format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{inner}</svg>");
    for (bad, why) in [
        (wrap("<script>alert(1)</script>"), "<script>"),
        (
            wrap("<foreignObject><div/></foreignObject>"),
            "<foreignObject>",
        ),
        (
            wrap("<image href=\"https://example.com/x.png\"/>"),
            "<image>",
        ),
        (
            wrap("<a href=\"https://example.com\"><path d=\"M0 0\"/></a>"),
            "<a>",
        ),
        (wrap("<style>path{fill:red}</style>"), "<style>"),
        (wrap("<path d=\"M0 0\" style=\"fill:red\"/>"), "style"),
        (wrap("<path d=\"M0 0\" onclick=\"x()\"/>"), "onclick"),
        (
            wrap("<rect width=\"1\"><animate attributeName=\"x\"/></rect>"),
            "<animate>",
        ),
        (wrap("<set attributeName=\"fill\" to=\"red\"/>"), "<set>"),
        (wrap("<use href=\"other.svg#a\"/>"), "own parts"),
        (wrap("<use href=\"data:image/svg+xml,x\"/>"), "own parts"),
        (wrap("<use xlink:href=\"javascript:x()\"/>"), "own parts"),
        (
            wrap("<path d=\"M0 0\" fill=\"url(https://example.com/a)\"/>"),
            "own parts",
        ),
        (
            wrap("<path d=\"M0 0\" fill=\"url(other.svg#a)\"/>"),
            "own parts",
        ),
        (wrap("<rect width=\"url(#a)\"/>"), "own parts"),
        (wrap("<path d=\"M0 0\" fill=\"red;x:y\"/>"), "plain value"),
        (wrap("text where none belongs"), "text outside"),
        (wrap("<![CDATA[x]]>"), "CDATA"),
        (wrap("<svg/>"), "inside the art"),
        (
            "<!DOCTYPE svg [<!ENTITY x \"y\">]><svg/>".to_string(),
            "DOCTYPE",
        ),
        (
            "<svg xmlns=\"http://www.w3.org/2000/svg\">&x;</svg>".to_string(),
            "",
        ),
        ("<g/>".to_string(), "one <svg>"),
        ("<svg/><svg/>".to_string(), "one <svg>"),
        ("<svg>".to_string(), "not a complete SVG"),
        (
            "<svg xmlns=\"http://example.com/other\"/>".to_string(),
            "own parts",
        ),
    ] {
        let e = sanitize_svg(bad.as_bytes()).expect_err(&bad);
        assert!(e.contains(why), "{bad}: {e}");
    }
    assert!(sanitize_svg(&vec![b' '; MAX_ART_BYTES + 1]).is_err());
    // A drawing of uses of uses, or of too many parts, is refused.
    let uses = wrap(&"<use href=\"#a\"/>".repeat(MAX_ART_USES + 1));
    assert!(
        sanitize_svg(uses.as_bytes())
            .unwrap_err()
            .contains("<use> elements")
    );
    let parts = wrap(&"<g/>".repeat(MAX_ART_ELEMENTS));
    assert!(
        sanitize_svg(parts.as_bytes())
            .unwrap_err()
            .contains("elements")
    );
    assert!(sanitize_svg(wrap(&"<use href=\"#a\"/>".repeat(MAX_ART_USES)).as_bytes()).is_ok());
}

#[test]
fn fonts_name_a_family_a_weight_and_a_licence_that_allows_shipping() {
    let f = FontEntry {
        family: "Fraunces".into(),
        file: "fonts/fraunces.woff2".into(),
        weight: "100 900".into(),
        style: "normal".into(),
        license: "OFL-1.1".into(),
        license_file: "fonts/OFL.txt".into(),
    };
    assert!(f.validate().is_ok());
    for (change, why) in [
        (
            FontEntry {
                license: "proprietary".into(),
                ..f.clone()
            },
            "license must be",
        ),
        (
            FontEntry {
                family: "x\";}".into(),
                ..f.clone()
            },
            "family name",
        ),
        (
            FontEntry {
                weight: "bold".into(),
                ..f.clone()
            },
            "weight",
        ),
        (
            FontEntry {
                weight: "100 900 1000".into(),
                ..f.clone()
            },
            "weight",
        ),
        (
            FontEntry {
                style: "oblique 10deg".into(),
                ..f.clone()
            },
            "style",
        ),
    ] {
        let e = change.validate().unwrap_err();
        assert!(e.contains(why), "{e}");
    }
}

#[test]
fn every_built_in_theme_s_words_name_what_exists() {
    let all = crate::pack::builtin();
    for p in &all {
        crate::pack::check_words(p, &all).unwrap();
    }
}

#[test]
fn words_rename_only_what_exists() {
    let scenes = vec!["board".to_string(), "night".to_string()];
    let kinds = vec!["timers".to_string(), "ledger/balances".to_string()];
    let v = Vocabulary::parse(
        "[scenes]\nnight = \"Candlelight\"\n[cards]\n\"ledger/balances\" = \"Coins of the house\"\n[empty]\ntimers = \"No pots on the stove.\"\n",
    )
    .unwrap();
    assert!(v.check(&scenes, &kinds).is_ok());
    assert_eq!(v.scenes["night"], "Candlelight");
    for (text, why) in [
        ("[scenes]\nnite = \"x\"\n", "no such scene"),
        ("[cards]\ntimer = \"x\"\n", "no such card kind"),
        ("[cards]\ntimers = \"\"\n", "plain text"),
        ("[cards]\ntimers = \"a\\u0007b\"\n", "plain text"),
        ("[words]\nx = \"y\"\n", "unknown field"),
    ] {
        let e = Vocabulary::parse(text)
            .and_then(|v| v.check(&scenes, &kinds))
            .unwrap_err();
        assert!(e.contains(why), "{text}: {e}");
    }
}
