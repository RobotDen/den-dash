//! A theme's files beyond its tokens (format 1, docs/adr/0002-theme-pack-format-1.md): fonts, art,
//! sounds and words. Each kind is recognised by the manifest section that names it and checked by
//! its content, never by its file name alone. Art is parsed, refused unless it keeps to an allowlist,
//! and written out again by Den Dash, so the bytes served are never the pack's own.

use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The largest font file a theme may carry.
pub const MAX_FONT_BYTES: usize = 512 * 1024;
/// The most fonts a theme may carry.
pub const MAX_FONTS: usize = 4;
/// The largest sound file.
pub const MAX_SOUND_BYTES: usize = 256 * 1024;
/// The longest a sound may play, in milliseconds.
pub const MAX_SOUND_MS: u64 = 3000;
/// The largest piece of art.
pub const MAX_ART_BYTES: usize = 64 * 1024;
/// The most elements a piece of art may have, and the most of them that may be a <use>: enough for
/// any decoration, too few for a file of uses of uses to slow a screen.
pub const MAX_ART_ELEMENTS: usize = 2000;
pub const MAX_ART_USES: usize = 32;

/// The places a theme may put art, in the order the page draws them.
pub const ART_SLOTS: &[&str] = &[
    "top-bar-edge",
    "card-top",
    "transition",
    "empty-state",
    "listening",
    "title-edge",
    "foot-time",
    "foot-people",
    "foot-kitchen",
    "foot-play",
    "foot-home",
];
/// The events a theme may give a sound.
pub const SOUND_EVENTS: &[&str] = &["timer-done", "turn-start", "turn-end"];
/// The font licences a pack may ship a font under: both allow bundling and serving it.
pub const FONT_LICENSES: &[&str] = &["OFL-1.1", "Apache-2.0"];

/// A font in a theme's manifest.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FontEntry {
    /// The family name the tokens use (base.font).
    pub family: String,
    /// The WOFF2 file, relative to the pack's root.
    pub file: String,
    /// A weight (400) or a range (100 900).
    #[serde(default = "default_weight")]
    pub weight: String,
    /// normal or italic.
    #[serde(default = "default_style")]
    pub style: String,
    /// OFL-1.1 or Apache-2.0.
    pub license: String,
    /// The licence's text, in the pack.
    pub license_file: String,
}

fn default_weight() -> String {
    "400".into()
}

fn default_style() -> String {
    "normal".into()
}

impl FontEntry {
    pub fn validate(&self) -> Result<(), String> {
        let f = &self.family;
        let family_ok = !f.is_empty()
            && f.len() <= 64
            && f.starts_with(|c: char| c.is_ascii_alphanumeric())
            && f.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_');
        if !family_ok {
            return Err(format!(
                "font {f:?}: a family name is letters, digits, spaces, - and _"
            ));
        }
        let weight_ok = {
            let parts: Vec<&str> = self.weight.split(' ').collect();
            parts.len() <= 2
                && parts
                    .iter()
                    .all(|p| p.parse::<u16>().is_ok_and(|w| (1..=1000).contains(&w)))
        };
        if !weight_ok {
            return Err(format!(
                "font {f}: weight is a number from 1 to 1000, or two (a range), like \"100 900\""
            ));
        }
        if !matches!(self.style.as_str(), "normal" | "italic") {
            return Err(format!("font {f}: style is normal or italic"));
        }
        if !FONT_LICENSES.contains(&self.license.as_str()) {
            return Err(format!(
                "font {f}: license must be {} (a font under another licence can't be shipped in a pack)",
                FONT_LICENSES.join(" or ")
            ));
        }
        Ok(())
    }
}

/// What a sound file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundKind {
    Opus,
    Wav,
}

impl SoundKind {
    pub fn content_type(self) -> &'static str {
        match self {
            SoundKind::Opus => "audio/ogg",
            SoundKind::Wav => "audio/wav",
        }
    }
}

/// A WOFF2 font: its signature, a length that matches the file, and at least one table. The
/// browser's own font sanitiser checks the tables before using it.
pub fn check_woff2(b: &[u8]) -> Result<(), String> {
    if b.len() > MAX_FONT_BYTES {
        return Err(format!("larger than {MAX_FONT_BYTES} bytes"));
    }
    if b.len() < 48 || &b[0..4] != b"wOF2" {
        return Err("not a WOFF2 font".into());
    }
    let length = u32::from_be_bytes([b[8], b[9], b[10], b[11]]) as usize;
    if length != b.len() {
        return Err("a WOFF2 font whose header gives another length".into());
    }
    if u16::from_be_bytes([b[12], b[13]]) == 0 {
        return Err("a WOFF2 font without tables".into());
    }
    Ok(())
}

/// A short sound: Ogg Opus or PCM WAV, at most MAX_SOUND_BYTES and MAX_SOUND_MS.
pub fn check_sound(b: &[u8]) -> Result<SoundKind, String> {
    if b.len() > MAX_SOUND_BYTES {
        return Err(format!("larger than {MAX_SOUND_BYTES} bytes"));
    }
    let (kind, ms) = if b.starts_with(b"OggS") {
        (SoundKind::Opus, opus_ms(b)?)
    } else if b.starts_with(b"RIFF") {
        (SoundKind::Wav, wav_ms(b)?)
    } else {
        return Err("not an Ogg Opus or WAV sound".into());
    };
    if ms > MAX_SOUND_MS {
        return Err(format!(
            "plays for {ms} ms; a theme's sound is a cue of at most {MAX_SOUND_MS} ms"
        ));
    }
    if ms == 0 {
        return Err("a sound with nothing in it".into());
    }
    Ok(kind)
}

fn wav_ms(b: &[u8]) -> Result<u64, String> {
    let bad = |what: &str| format!("not a WAV file Den Dash plays: {what}");
    if b.len() < 12 || &b[8..12] != b"WAVE" {
        return Err(bad("no WAVE header"));
    }
    let riff = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
    if riff + 8 != b.len() {
        return Err(bad("its RIFF length doesn't match the file"));
    }
    let mut at = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<usize> = None;
    while at + 8 <= b.len() {
        let id = &b[at..at + 4];
        let size = u32::from_le_bytes([b[at + 4], b[at + 5], b[at + 6], b[at + 7]]) as usize;
        let body = at + 8;
        let end = body
            .checked_add(size)
            .filter(|e| *e <= b.len())
            .ok_or_else(|| bad("a chunk runs past the end"))?;
        match id {
            b"fmt " => {
                if size < 16 {
                    return Err(bad("a short fmt chunk"));
                }
                let c = &b[body..];
                fmt = Some((
                    u16::from_le_bytes([c[0], c[1]]),
                    u16::from_le_bytes([c[2], c[3]]),
                    u32::from_le_bytes([c[4], c[5], c[6], c[7]]),
                    u16::from_le_bytes([c[14], c[15]]),
                ));
            }
            b"data" => data = Some(size),
            _ => {}
        }
        // Chunks are padded to an even length.
        at = end + (size & 1);
    }
    let (format, channels, rate, bits) = fmt.ok_or_else(|| bad("no fmt chunk"))?;
    let data = data.ok_or_else(|| bad("no data chunk"))?;
    if format != 1 {
        return Err(bad("not PCM"));
    }
    if !matches!(channels, 1 | 2) || !matches!(bits, 8 | 16) || !(8000..=48000).contains(&rate) {
        return Err(bad("PCM of 8 or 16 bits, mono or stereo, 8 to 48 kHz only"));
    }
    let per_second = u64::from(rate) * u64::from(channels) * u64::from(bits / 8);
    // data is at most MAX_SOUND_BYTES, so this can't overflow.
    Ok((data as u64).saturating_mul(1000) / per_second)
}

fn opus_ms(b: &[u8]) -> Result<u64, String> {
    let bad = |what: &str| format!("not an Ogg Opus file Den Dash plays: {what}");
    let mut at = 0;
    let mut first = true;
    let mut pre_skip = 0u64;
    let mut last_granule = 0u64;
    while at < b.len() {
        if b.len() < at + 27 || &b[at..at + 4] != b"OggS" {
            return Err(bad("a broken page"));
        }
        let granule = u64::from_le_bytes(b[at + 6..at + 14].try_into().unwrap());
        let segments = b[at + 26] as usize;
        let table = at + 27;
        if b.len() < table + segments {
            return Err(bad("a broken page"));
        }
        let body: usize = b[table..table + segments].iter().map(|s| *s as usize).sum();
        let start = table + segments;
        let end = start + body;
        if end > b.len() {
            return Err(bad("a page runs past the end"));
        }
        if first {
            let p = &b[start..end];
            if p.len() < 19 || &p[0..8] != b"OpusHead" {
                return Err(bad("no OpusHead"));
            }
            pre_skip = u64::from(u16::from_le_bytes([p[10], p[11]]));
            first = false;
        } else if granule != u64::MAX {
            last_granule = granule;
        }
        at = end;
    }
    if first {
        return Err(bad("empty"));
    }
    // Opus always counts at 48 kHz: 48 samples a millisecond. Divided, never multiplied, as the
    // granule position is the file's own (untrusted) number.
    Ok(last_granule.saturating_sub(pre_skip) / 48)
}

/// The SVG elements art may use.
const SVG_ELEMENTS: &[&str] = &[
    "svg",
    "g",
    "defs",
    "title",
    "desc",
    "path",
    "circle",
    "ellipse",
    "rect",
    "line",
    "polyline",
    "polygon",
    "linearGradient",
    "radialGradient",
    "stop",
    "clipPath",
    "mask",
    "symbol",
    "use",
];

/// The attributes art may use. Anything else (an on... handler, style, class) is refused.
const SVG_ATTRIBUTES: &[&str] = &[
    "xmlns",
    "xmlns:xlink",
    "version",
    "id",
    "viewBox",
    "preserveAspectRatio",
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "fx",
    "fy",
    "fr",
    "width",
    "height",
    "d",
    "points",
    "transform",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "opacity",
    "clip-path",
    "clip-rule",
    "clipPathUnits",
    "mask",
    "maskUnits",
    "maskContentUnits",
    "offset",
    "stop-color",
    "stop-opacity",
    "gradientUnits",
    "gradientTransform",
    "spreadMethod",
    "href",
    "xlink:href",
];

/// Attributes that may point at something: only inside the file, as #id (href) or url(#id).
const SVG_REFERENCES: &[&str] = &["fill", "stroke", "clip-path", "mask"];

/// Check art and write it out again: the SVG must keep to SVG_ELEMENTS and SVG_ATTRIBUTES, with
/// references only inside the file. Comments, processing instructions and whitespace between
/// elements are dropped; text survives only in title and desc. Refused, with the reason, rather
/// than changed quietly.
pub fn sanitize_svg(b: &[u8]) -> Result<String, String> {
    if b.len() > MAX_ART_BYTES {
        return Err(format!("larger than {MAX_ART_BYTES} bytes"));
    }
    let text = std::str::from_utf8(b).map_err(|_| "not UTF-8 text".to_string())?;
    let mut reader = quick_xml::Reader::from_str(text);
    let mut out = String::new();
    let mut open: Vec<String> = Vec::new();
    let mut seen_root = false;
    let (mut elements, mut uses) = (0usize, 0usize);
    let mut count = |name: &str| -> Result<(), String> {
        elements += 1;
        uses += usize::from(name == "use");
        if elements > MAX_ART_ELEMENTS {
            return Err(format!("more than {MAX_ART_ELEMENTS} elements"));
        }
        if uses > MAX_ART_USES {
            return Err(format!("more than {MAX_ART_USES} <use> elements"));
        }
        Ok(())
    };
    loop {
        match reader
            .read_event()
            .map_err(|e| format!("not well-formed XML: {e}"))?
        {
            Event::Decl(_) | Event::Comment(_) | Event::PI(_) => {}
            Event::DocType(_) => return Err("a DOCTYPE (entities aren't accepted)".into()),
            Event::Start(e) => {
                let name = element(&e, open.is_empty(), &mut seen_root)?;
                count(&name)?;
                out.push('<');
                out.push_str(&name);
                attributes(&e, &name, &mut out)?;
                out.push('>');
                open.push(name);
            }
            Event::Empty(e) => {
                let name = element(&e, open.is_empty(), &mut seen_root)?;
                count(&name)?;
                out.push('<');
                out.push_str(&name);
                attributes(&e, &name, &mut out)?;
                out.push_str("/>");
            }
            Event::End(_) => {
                let name = open.pop().ok_or("an end tag without a start")?;
                let _ = write!(out, "</{name}>");
            }
            Event::Text(t) => {
                let s = t.decode().map_err(|e| format!("text: {e}"))?;
                if s.trim().is_empty() {
                    continue;
                }
                if !matches!(open.last().map(String::as_str), Some("title" | "desc")) {
                    return Err("text outside title and desc".into());
                }
                out.push_str(&escape(&s));
            }
            Event::CData(_) => return Err("a CDATA section".into()),
            Event::GeneralRef(r) => {
                // Only the five XML escapes and character references, and only where text may be.
                let name = r.decode().map_err(|e| format!("text: {e}"))?;
                let c = match name.as_ref() {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    _ => match r.resolve_char_ref() {
                        Ok(Some(c)) => c,
                        _ => return Err(format!("an entity reference (&{name};)")),
                    },
                };
                if !matches!(open.last().map(String::as_str), Some("title" | "desc")) {
                    return Err("text outside title and desc".into());
                }
                out.push_str(&escape(&c.to_string()));
            }
            Event::Eof => break,
        }
    }
    if !open.is_empty() || !seen_root {
        return Err("not a complete SVG".into());
    }
    Ok(out)
}

fn element(e: &BytesStart, root: bool, seen_root: &mut bool) -> Result<String, String> {
    let name = std::str::from_utf8(e.name().as_ref())
        .map_err(|_| "an element name that isn't text".to_string())?
        .to_string();
    if !SVG_ELEMENTS.contains(&name.as_str()) {
        return Err(format!("<{name}> isn't accepted in art"));
    }
    if root {
        if name != "svg" || *seen_root {
            return Err("art is one <svg> element".into());
        }
        *seen_root = true;
    } else if name == "svg" {
        return Err("an <svg> inside the art".into());
    }
    Ok(name)
}

fn attributes(e: &BytesStart, element: &str, out: &mut String) -> Result<(), String> {
    for a in e.attributes() {
        let a = a.map_err(|e| format!("<{element}>: {e}"))?;
        let key = std::str::from_utf8(a.key.as_ref())
            .map_err(|_| format!("<{element}>: an attribute name that isn't text"))?;
        if !SVG_ATTRIBUTES.contains(&key) {
            return Err(format!(
                "<{element}>: the attribute {key} isn't accepted in art"
            ));
        }
        let value = a
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|e| format!("<{element} {key}>: {e}"))?;
        check_value(element, key, &value)?;
        let _ = write!(out, " {key}=\"{}\"", escape(&value));
    }
    Ok(())
}

fn check_value(element: &str, key: &str, v: &str) -> Result<(), String> {
    let refuse = || format!("<{element} {key}=\"{v}\">: art may only refer to its own parts (#id)");
    match key {
        "xmlns" => {
            return if v == "http://www.w3.org/2000/svg" {
                Ok(())
            } else {
                Err(refuse())
            };
        }
        "xmlns:xlink" => {
            return if v == "http://www.w3.org/1999/xlink" {
                Ok(())
            } else {
                Err(refuse())
            };
        }
        "href" | "xlink:href" => {
            return if local_id(v.strip_prefix('#').unwrap_or("")) {
                Ok(())
            } else {
                Err(refuse())
            };
        }
        _ => {}
    }
    let lower = v.to_ascii_lowercase();
    if let Some(i) = lower.find("url(") {
        if !SVG_REFERENCES.contains(&key) {
            return Err(refuse());
        }
        let inner = lower[i + 4..].strip_suffix(')').unwrap_or("");
        let whole = lower[..i].trim().is_empty();
        if !whole || !inner.starts_with('#') || !local_id(&v[i + 5..v.len() - 1]) {
            return Err(refuse());
        }
        return Ok(());
    }
    // Nothing else may name a scheme or leave the plain value grammar.
    if v.contains(':') || v.contains('\\') || v.contains(';') || v.chars().any(char::is_control) {
        return Err(format!("<{element} {key}=\"{v}\">: not a plain value"));
    }
    Ok(())
}

fn local_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A theme's files beyond its tokens, each checked: fonts (with their licences), art (written out
/// again), sounds and words.
#[derive(Debug, Clone, Default)]
pub struct ThemeAssets {
    pub fonts: Vec<(FontEntry, std::sync::Arc<Vec<u8>>)>,
    pub art: BTreeMap<String, String>,
    pub sounds: BTreeMap<String, (SoundKind, std::sync::Arc<Vec<u8>>)>,
    pub vocabulary: Option<Vocabulary>,
}

impl ThemeAssets {
    /// Read and check what the manifest's theme names. `read` gives a file's bytes; `text` a
    /// file as UTF-8 text, with the reason when it can't.
    pub fn load(
        entry: &super::ThemeEntry,
        read: &dyn Fn(&str) -> Option<Vec<u8>>,
        text: &dyn Fn(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        let bytes = |p: &str| read(p).ok_or(format!("{p} is missing"));
        let mut out = ThemeAssets::default();
        for f in &entry.fonts {
            let b = bytes(&f.file)?;
            check_woff2(&b).map_err(|e| format!("{}: {e}", f.file))?;
            let licence = text(&f.license_file)?;
            if licence.trim().is_empty() {
                return Err(format!("{}: the font's licence is empty", f.license_file));
            }
            out.fonts.push((f.clone(), std::sync::Arc::new(b)));
        }
        for (slot, p) in &entry.art {
            let svg = sanitize_svg(&bytes(p)?).map_err(|e| format!("{p}: {e}"))?;
            out.art.insert(slot.clone(), svg);
        }
        for (event, p) in &entry.sounds {
            let b = bytes(p)?;
            let kind = check_sound(&b).map_err(|e| format!("{p}: {e}"))?;
            out.sounds
                .insert(event.clone(), (kind, std::sync::Arc::new(b)));
        }
        if let Some(p) = &entry.vocabulary {
            out.vocabulary = Some(Vocabulary::parse(&text(p)?).map_err(|e| format!("{p}: {e}"))?);
        }
        Ok(out)
    }
}

/// A theme's words: renames of defaults (scene names, card titles, empty-state lines).
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Vocabulary {
    #[serde(default)]
    pub scenes: BTreeMap<String, String>,
    #[serde(default)]
    pub cards: BTreeMap<String, String>,
    #[serde(default)]
    pub empty: BTreeMap<String, String>,
}

impl Vocabulary {
    /// Parse the words and check each is plain text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let v: Vocabulary = toml::from_str(text).map_err(|e| e.message().to_string())?;
        for (table, words, max) in [
            ("scenes", &v.scenes, 60),
            ("cards", &v.cards, 60),
            ("empty", &v.empty, 120),
        ] {
            for (key, word) in words {
                if word.trim().is_empty()
                    || word.chars().count() > max
                    || word.contains(char::is_control)
                {
                    return Err(format!(
                        "[{table}] {key}: 1 to {max} characters of plain text"
                    ));
                }
            }
        }
        Ok(v)
    }

    /// Check that each key names something to rename: a scene id and a card kind from
    /// scene_ids and card_kinds. A key that names nothing is refused, so a typo doesn't silently
    /// do nothing.
    pub fn check(&self, scene_ids: &[String], card_kinds: &[String]) -> Result<(), String> {
        for (table, words, known) in [
            ("scenes", &self.scenes, scene_ids),
            ("cards", &self.cards, card_kinds),
            ("empty", &self.empty, card_kinds),
        ] {
            for key in words.keys() {
                if !known.iter().any(|k| k == key) {
                    return Err(format!(
                        "[{table}] {key}: there is no such {} to rename",
                        if table == "scenes" {
                            "scene"
                        } else {
                            "card kind"
                        }
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
