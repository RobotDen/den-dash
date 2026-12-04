//! Reading iCalendar text (RFC 5545) into components and properties, defensively: the feed is
//! untrusted, so its size, line length, nesting and number of components are capped.

/// The largest feed accepted, in bytes.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// The longest unfolded content line, in bytes.
pub const MAX_LINE: usize = 64 * 1024;
/// How deeply BEGIN blocks may nest (VCALENDAR > VEVENT > VALARM is 3).
pub const MAX_DEPTH: usize = 6;
/// The most components in one feed, all kinds together.
pub const MAX_COMPONENTS: usize = 50_000;
/// The most properties one component may have.
pub const MAX_PROPS: usize = 300;
/// The most properties in one feed, all components together.
pub const MAX_TOTAL_PROPS: usize = 200_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Prop {
    pub name: String,
    pub params: Vec<(String, String)>,
    pub value: String,
}

impl Prop {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Comp {
    pub name: String,
    pub props: Vec<Prop>,
    pub children: Vec<Comp>,
}

impl Comp {
    pub fn prop(&self, name: &str) -> Option<&Prop> {
        self.props.iter().find(|p| p.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Prop> {
        self.props.iter().filter(move |p| p.name == name)
    }
}

/// Parse a feed into its top-level components (normally one VCALENDAR).
pub fn parse(text: &str) -> Result<Vec<Comp>, String> {
    if text.len() > MAX_BYTES {
        return Err(format!(
            "the feed is larger than {} MiB",
            MAX_BYTES / (1024 * 1024)
        ));
    }
    let mut top: Vec<Comp> = Vec::new();
    let mut stack: Vec<Comp> = Vec::new();
    let mut count = 0usize;
    let mut props = 0usize;
    let mut handle = |line: &str,
                      stack: &mut Vec<Comp>,
                      top: &mut Vec<Comp>|
     -> Result<(), String> {
        if line.is_empty() {
            return Ok(());
        }
        let prop = content_line(line)?;
        match prop.name.as_str() {
            "BEGIN" => {
                if stack.len() >= MAX_DEPTH {
                    return Err("components nest too deeply".into());
                }
                count += 1;
                if count > MAX_COMPONENTS {
                    return Err(format!("more than {MAX_COMPONENTS} components"));
                }
                stack.push(Comp {
                    name: prop.value.trim().to_ascii_uppercase(),
                    ..Comp::default()
                });
            }
            "END" => {
                let name = prop.value.trim().to_ascii_uppercase();
                match stack.pop() {
                    Some(c) if c.name == name => match stack.last_mut() {
                        Some(parent) => parent.children.push(c),
                        None => top.push(c),
                    },
                    _ => return Err(format!("END:{name} does not close what is open")),
                }
            }
            _ => {
                if let Some(c) = stack.last_mut() {
                    props += 1;
                    if props > MAX_TOTAL_PROPS {
                        return Err(format!("more than {MAX_TOTAL_PROPS} properties"));
                    }
                    if c.props.len() >= MAX_PROPS {
                        return Err(format!("a {} has more than {MAX_PROPS} properties", c.name));
                    }
                    c.props.push(prop);
                }
            }
        }
        Ok(())
    };
    // Unfold: a line that starts with a space or a tab continues the one before it.
    let mut current = String::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = raw.strip_prefix([' ', '\t']) {
            if current.len() + rest.len() > MAX_LINE {
                return Err("a line is too long".into());
            }
            current.push_str(rest);
            continue;
        }
        handle(&current, &mut stack, &mut top)?;
        current.clear();
        if raw.len() > MAX_LINE {
            return Err("a line is too long".into());
        }
        current.push_str(raw);
    }
    handle(&current, &mut stack, &mut top)?;
    if let Some(c) = stack.last() {
        return Err(format!("BEGIN:{} is never closed", c.name));
    }
    Ok(top)
}

/// name *(";" param) ":" value. Parameter values may be quoted, and then hold ";" ":" and ",".
fn content_line(line: &str) -> Result<Prop, String> {
    let bad = || "a line is not a property (NAME:value)".to_string();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] != b';' && bytes[i] != b':' {
        i += 1;
    }
    if i == 0 || i == bytes.len() {
        return Err(bad());
    }
    let name = line[..i].to_ascii_uppercase();
    let mut params = Vec::new();
    while bytes[i] == b';' {
        i += 1;
        let k0 = i;
        while i < bytes.len() && bytes[i] != b'=' {
            i += 1;
        }
        if i == bytes.len() {
            return Err(bad());
        }
        let key = line[k0..i].to_ascii_uppercase();
        i += 1;
        let v0 = i;
        let mut quoted = false;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => quoted = !quoted,
                b';' | b':' if !quoted => break,
                _ => {}
            }
            i += 1;
        }
        if i == bytes.len() {
            return Err(bad());
        }
        params.push((key, line[v0..i].trim_matches('"').to_string()));
        if params.len() > 32 {
            return Err("a property has too many parameters".into());
        }
    }
    // bytes[i] is ':' here.
    Ok(Prop {
        name,
        params,
        value: line[i + 1..].to_string(),
    })
}

/// A TEXT value with its escapes undone.
pub fn text(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_folded_lines_params_and_nesting() {
        let feed = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Fam\r\n ily\r\nBEGIN:VEVENT\r\nDTSTART;TZID=\"Europe/Berlin\":20261204T090000\r\nSUMMARY:Swim\\, then lunch\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let top = parse(feed).unwrap();
        assert_eq!(top.len(), 1);
        let cal = &top[0];
        assert_eq!(cal.prop("X-WR-CALNAME").unwrap().value, "Family");
        let ev = &cal.children[0];
        assert_eq!(
            ev.prop("DTSTART").unwrap().param("TZID"),
            Some("Europe/Berlin")
        );
        assert_eq!(text(&ev.prop("SUMMARY").unwrap().value), "Swim, then lunch");
    }

    #[test]
    fn hostile_structure_is_refused() {
        let deep = "BEGIN:X\n".repeat(MAX_DEPTH + 1);
        assert!(parse(&deep).unwrap_err().contains("deeply"));
        assert!(parse("BEGIN:VCALENDAR\nEND:VEVENT\n").is_err());
        assert!(
            parse("BEGIN:VCALENDAR\n")
                .unwrap_err()
                .contains("never closed")
        );
        let long = format!(
            "BEGIN:VCALENDAR\nX:{}\nEND:VCALENDAR\n",
            "a".repeat(MAX_LINE + 1)
        );
        assert!(parse(&long).unwrap_err().contains("too long"));
        let folded = format!(
            "BEGIN:VCALENDAR\nX:a\n{}END:VCALENDAR\n",
            " aaaaaaaa\n".repeat(MAX_LINE / 8)
        );
        assert!(parse(&folded).unwrap_err().contains("too long"));
        let many = format!(
            "BEGIN:VCALENDAR\n{}END:VCALENDAR\n",
            "BEGIN:VEVENT\nEND:VEVENT\n".repeat(MAX_COMPONENTS)
        );
        assert!(parse(&many).unwrap_err().contains("components"));
        assert!(
            parse(&"x".repeat(MAX_BYTES + 1))
                .unwrap_err()
                .contains("larger")
        );
    }
}
