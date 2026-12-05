//! Plain words for what goes wrong with a service binding: what happened, and what to do next.
//!
//! The settings page shows a binding's last error through [`binding`]. What it reads is never a
//! raw error: the host's fixed refusal messages (`integration_host::refused`), a socket's fixed
//! failure messages (`integration_socket`), `HTTP <status>`, or a first-party component's own
//! message. Each known one becomes a sentence a person can act on; anything else becomes a general
//! one, and the details stay in the server's log. No address or secret is ever part of the
//! result: none of the inputs carry one, and the words here name only the service.

/// What happened, and the next step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plain {
    pub what: String,
    pub next: String,
}

fn plain(what: impl Into<String>, next: impl Into<String>) -> Plain {
    Plain {
        what: what.into(),
        next: next.into(),
    }
}

/// The first-party services this knows by name, from a binding's provider (`pack/integration`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Service {
    HomeAssistant,
    Ical,
    Immich,
    MusicAssistant,
    Other,
}

impl Service {
    fn of(provider: &str) -> Self {
        match provider.split('/').next().unwrap_or("") {
            "home-assistant" => Self::HomeAssistant,
            "ical" => Self::Ical,
            "immich" => Self::Immich,
            "music-assistant" => Self::MusicAssistant,
            _ => Self::Other,
        }
    }

    /// The port its address usually carries, for the "nothing listens there" step.
    fn usual_port(self) -> Option<&'static str> {
        match self {
            Self::HomeAssistant => Some("8123"),
            Self::Immich => Some("2283"),
            Self::MusicAssistant => Some("8095"),
            _ => None,
        }
    }
}

/// What went wrong with a binding, in plain words. `name` is the provider's display name (Home
/// Assistant, Immich, ...), `error` the last error the host recorded, and `cause` what the host
/// saw go wrong on the wire, if anything; `cause` is the more specific of the two.
pub fn binding(name: &str, provider: &str, error: &str, cause: Option<&str>) -> Plain {
    let service = Service::of(provider);
    // A calendar binding can have several feeds: "feed 2: HTTP 404; feed 3: ...". The first one
    // that failed is the one explained, named by its place in the list when there are several.
    let (feed, error) = match error.strip_prefix("feed ") {
        Some(rest) if service == Service::Ical => {
            let first = rest.split("; ").next().unwrap_or(rest);
            match first.split_once(": ") {
                Some((n, e)) if n.chars().all(|c| c.is_ascii_digit()) => {
                    let several = error.contains("; feed ") || n != "1";
                    (several.then(|| n.to_string()), e)
                }
                _ => (None, error),
            }
        }
        _ => (None, error),
    };
    let key = cause.unwrap_or(error).to_ascii_lowercase();
    let mut p = explain(name, service, &key)
        .or_else(|| explain(name, service, &error.to_ascii_lowercase()))
        .unwrap_or_else(|| {
            tracing::debug!("binding error shown in general words: {error}");
            if service == Service::Ical {
                return plain(
                    "The calendar can't be read right now.",
                    "Check the calendar is still shared, and copy its iCal address again into this binding \
                     (Edit); the server's log has the details.",
                );
            }
            plain(
                format!("{name} isn't working right now."),
                format!(
                    "Open {name} in a browser on this network to check it's running. If it is, edit this \
                     binding and save it again; the server's log has the details."
                ),
            )
        });
    if let Some(n) = feed {
        p.what = format!("Calendar address {n}: {}", lower_first(&p.what));
    }
    p
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        // Keep a name's capital ("Den Dash", "Immich"); only a plain first word is lowered.
        Some(f) if s.starts_with("The ") || s.starts_with("That ") || s.starts_with("Nothing ") => {
            f.to_lowercase().chain(c).collect()
        }
        _ => s.to_string(),
    }
}

fn explain(name: &str, service: Service, key: &str) -> Option<Plain> {
    let has = |s: &str| key.contains(s);
    let ical = service == Service::Ical;

    // The binding names a provider no installed pack has (removed since).
    if has("provider ") && has(" is not installed") {
        return Some(plain(
            "The integration this binding uses isn't installed any more.",
            "Remove this binding on Settings and bind the capability again, or install its pack again.",
        ));
    }
    // Its code couldn't be loaded at all (integration_host::start_failure): nothing was tried.
    // Only one of the host's own reasons is repeated; anything else that begins the same way (a
    // component's error, say) gets a fixed sentence.
    if let Some(reason) = key.strip_prefix(crate::integration_host::START_FAILED) {
        let reason = reason.trim();
        let what = match crate::integration_host::START_REASONS
            .iter()
            .find(|r| **r == reason)
        {
            Some(r) => format!("Could not start this integration: {r}."),
            None => "Could not start this integration.".to_string(),
        };
        return Some(plain(
            what,
            "Restart Den Dash (on the one-line install: sudo systemctl restart den-dash), and update it to \
             the latest release if that doesn't help. The journal has the details: journalctl -u den-dash.",
        ));
    }

    // A name that doesn't resolve.
    if has("could not be found") || has("could not resolve") {
        return Some(if ical {
            plain(
                "Den Dash can't find the calendar's server: the name in the address doesn't exist.",
                "Check the address for typos, or copy the calendar's iCal address again from its sharing settings.",
            )
        } else {
            plain(
                format!(
                    "Den Dash can't find {name}'s server: the name in its address doesn't resolve on this network."
                ),
                "Check the address for typos. If the name works only on some devices, use the server's IP address \
                 instead, like http://192.0.2.10:8123.",
            )
        });
    }
    // A certificate that isn't trusted: said plainly, never skipped.
    if has("certificate is not trusted") {
        return Some(if ical {
            plain(
                "The calendar's HTTPS certificate isn't trusted by this machine.",
                "Use the iCal address your calendar service gives you. Den Dash reads calendars only over HTTPS \
                 it can trust, and doesn't skip certificate checks.",
            )
        } else {
            plain(
                format!(
                    "{name}'s HTTPS certificate isn't trusted by this machine: it may be self-signed, expired, or \
                     made for another name."
                ),
                format!(
                    "Use {name}'s http:// address on the house network instead, or give it a certificate from an \
                     authority this machine trusts. Den Dash doesn't skip certificate checks."
                ),
            )
        });
    }
    // Music Assistant 2.7 and later need a token: none in the binding (one bound before the field
    // existed), or one the server turned down.
    if service == Service::MusicAssistant
        && (has("sign-in secret is not set") || has("refused the token"))
    {
        let what = if has("refused the token") {
            "Music Assistant needs a token: it turned down the one in this binding (it's wrong, or it \
             expired or was deleted)."
        } else {
            "Music Assistant needs a token: Music Assistant 2.7 and later answer nothing without one."
        };
        return Some(plain(
            what,
            "In Music Assistant, open Settings, then Profile, create a long-lived access token, and paste it \
             into this binding's Access token (Edit).",
        ));
    }
    // A binding with no secret where its integration signs in with one.
    if has("sign-in secret is not set") {
        return Some(plain(
            format!("{name} needs a token or key to sign in, and this binding has none."),
            format!("Create one in {name} and paste it into this binding (Edit)."),
        ));
    }
    // Turned away for its credentials.
    if has("refused the access token")
        || has("refused the api key")
        || has("without signing in")
        || has("http 401")
        || has("http 403")
    {
        return Some(match service {
            Service::HomeAssistant => plain(
                "Home Assistant turned down the access token: it's wrong, or it was deleted.",
                "In Home Assistant, open your profile, then Security, create a long-lived access token, and paste \
                 it into this binding (Edit).",
            ),
            Service::Immich => plain(
                "Immich turned down the API key: it's wrong, or it was deleted.",
                "In Immich, open Account settings, then API keys, create a key, and paste it into this binding (Edit).",
            ),
            Service::Ical => plain(
                "The calendar's server turned the address down: the private address may have been reset.",
                "Copy the calendar's secret iCal address again and paste it into this binding (Edit).",
            ),
            _ => plain(
                format!("{name} turned down the sign-in."),
                format!("Make a new token or key in {name} and paste it into this binding (Edit)."),
            ),
        });
    }
    // A calendar too big to read whole: the parser's limits.
    if ical && (has("more than") || has("nest too deeply") || has("line is too long")) {
        return Some(plain(
            "The calendar is larger or more deeply nested than Den Dash reads.",
            "Use a calendar with fewer events, or split it into several calendars.",
        ));
    }
    // Something answers, but not the service. For a calendar: anything that doesn't parse as one
    // (a web page, a sign-in page, an empty answer).
    if has("not an icalendar feed")
        || (ical && (has("not a property") || has("never closed") || has("does not close")))
    {
        return Some(plain(
            "That address answers, but not with a calendar.",
            "Use the calendar's iCal (.ics) address, not the page you see the calendar on. In Google Calendar it's \
             under the calendar's settings, Integrate calendar, Secret address in iCal format.",
        ));
    }
    if has("not as the service's live connection")
        || (has("not json") && !ical)
        || (has("http 404") && !ical)
    {
        return Some(plain(
            format!("Something answers at that address, but it isn't {name}."),
            format!(
                "Check the host and port point to {name} itself (the address you open it at in a browser), not \
                 another program or a proxy's sign-in page."
            ),
        ));
    }
    if ical && has("http 404") {
        return Some(plain(
            "The calendar isn't at that address any more.",
            "Copy the calendar's iCal address again from its sharing settings and paste it into this binding (Edit).",
        ));
    }
    // Only a three-digit status is repeated: nothing else from the input is.
    if let Some(status) = key
        .split("http ")
        .nth(1)
        .and_then(|s| s.get(..3))
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Some(plain(
            format!("{name} answered with an error (HTTP {status})."),
            format!(
                "This is often brief: wait a few minutes. If it lasts, check {name} is working in a browser."
            ),
        ));
    }
    // Nothing at all, neither data nor an error, for a minute (integration_host's STILL_WAITING),
    // by where it's stuck.
    if has("nothing has come from the service yet") {
        use crate::integration_host as host;
        let stage = |s: &str| has(s);
        if stage(host::STAGE_STALLED) {
            return Some(plain(
                "Den Dash has stopped checking its integrations.",
                "Restart Den Dash. If it happens again, its log says what it was doing; pass that to whoever looks \
                 after it.",
            ));
        }
        if stage(host::STAGE_CONNECTING) {
            return Some(if service == Service::MusicAssistant {
                plain(
                    "Den Dash can't finish connecting to Music Assistant: there has been no answer at all.",
                    "Check that the address is Music Assistant itself, with its port (8095 by default), and that it \
                     opens in a browser on the same network as Den Dash. Running Music Assistant as a Home \
                     Assistant add-on, check that port 8095 is exposed under the add-on's Network settings: the \
                     Home Assistant address and port don't reach it.",
                )
            } else {
                plain(
                    format!(
                        "Den Dash can't finish connecting to {name}: there has been no answer at all."
                    ),
                    format!(
                        "Check that the address is {name} itself, with its port, and that it opens in a browser on \
                         the same network as Den Dash. A firewall or proxy in between can hold the connection \
                         without answering."
                    ),
                )
            });
        }
        if !stage(host::STAGE_SILENT) {
            return Some(plain(
                format!("Den Dash hasn't been able to ask {name} for anything yet."),
                "Restart Den Dash. If it lasts, its log has a line naming this binding and where it is stuck.",
            ));
        }
        // Connected and silent: said as for NO_ANSWER, below.
    }
    // Connected, then silence (integration_host's NO_ANSWER): it took the connection and never
    // answered, for Music Assistant most often a sign-in it didn't reply to.
    if has("hasn't answered since connecting") || has(crate::integration_host::STAGE_SILENT) {
        return Some(if service == Service::MusicAssistant {
            plain(
                "Music Assistant took the connection but hasn't answered Den Dash's sign-in.",
                "Check the address is Music Assistant itself (its web interface, port 8095 by default) and that it \
                 runs normally; restarting it often helps. Music Assistant 2.7 and later also need the binding's \
                 Access token.",
            )
        } else {
            plain(
                format!("{name} took the connection but hasn't answered since."),
                format!(
                    "Check the address is {name} itself, not a proxy, and that {name} runs normally; restarting it \
                     often helps."
                ),
            )
        });
    }
    // Nothing listens there.
    if has("refused the connection") {
        let port = service
            .usual_port()
            .map(|p| format!(" ({name}'s is usually {p})"))
            .unwrap_or_default();
        return Some(plain(
            format!(
                "Nothing at that address accepted the connection: {name} isn't running there, or listens on another port."
            ),
            format!("Check {name} is running, and that the address has the right port{port}."),
        ));
    }
    // Nothing answers.
    if has("took too long") {
        return Some(plain(
            format!(
                "{name} didn't answer in time: it may be off, asleep, or not reachable from this machine."
            ),
            format!(
                "Open the address in a browser on the machine Den Dash runs on. If it doesn't load there, check {name} \
                 is on and on the same network; a firewall can block it too."
            ),
        ));
    }
    if has("could not connect") || has("not connected to the service") || has("handshake failed") {
        return Some(plain(
            format!(
                "Den Dash can't reach {name}: it may be off, or not reachable from this machine."
            ),
            format!(
                "Open the address in a browser on the machine Den Dash runs on. If it doesn't load there, check {name} \
                 is on and on the same network; a firewall can block it too."
            ),
        ));
    }
    if has("closed while signing in") {
        return Some(plain(
            format!("{name} closed the connection while Den Dash was signing in."),
            format!(
                "Check the token or key in this binding is still valid in {name} (Edit, then paste a new one). If \
                 it is, {name} may be restarting: wait a minute."
            ),
        ));
    }
    if has("redirected") {
        return Some(plain(
            "The address sends Den Dash on to another one, which it doesn't follow.",
            "Open the address in a browser, and bind the address it ends up at.",
        ));
    }
    if has("not on the public internet") {
        return Some(plain(
            "A calendar feed is read from the public internet, and this address points into a private network.",
            "Use the iCal address your calendar service gives you.",
        ));
    }
    if has("never contacted") {
        return Some(plain(
            "That address is one Den Dash never contacts (link-local, multicast or broadcast).",
            format!("Use {name}'s own address on the house network."),
        ));
    }
    if has("larger than") || has("too much to read") {
        return Some(plain(
            format!("{name} sent more than Den Dash reads at once."),
            if ical {
                "Use a calendar with fewer events, or split it into several calendars.".to_string()
            } else {
                format!("Check the address points to {name} itself.")
            },
        ));
    }
    if has("connected; no data yet") {
        return Some(plain(
            format!("Connected to {name}; waiting for its first data."),
            "Nothing to do: this goes once it answers.",
        ));
    }
    None
}

/// A working binding's note, in plain words, when it is one this knows; anything else is not
/// shown (a component's own words are never repeated).
pub fn note(provider: &str, note: &str) -> Option<&'static str> {
    match (Service::of(provider), note) {
        (Service::Immich, "no favourites") => Some(
            "Nothing to show from Immich yet: no album is named in this binding, and there are no favourites. \
             Name albums under Albums, mark favourites in Immich, or choose Whole library under Without albums.",
        ),
        (Service::Immich, "memories unavailable") => Some(
            "\u{201c}On this day\u{201d} isn't available: Immich didn't give its memories. The albums show as usual. \
             If you want it, check the API key has the memory.read permission in Immich.",
        ),
        _ => None,
    }
}

/// What a card may say about a working binding's note, calmly, on any screen: only the notes this
/// knows, and nothing an admin alone should read.
pub fn card_hint(provider: &str, note: &str) -> Option<&'static str> {
    match (Service::of(provider), note) {
        (Service::Immich, "no favourites") => Some("Pick an album or mark favourites in Immich"),
        _ => None,
    }
}

/// An action's error from a first-party component, in plain words where one is known; anything
/// else as it is (the component's action messages are already short and address-free).
pub fn action(provider: &str, error: &str) -> String {
    match (Service::of(provider), error) {
        (Service::MusicAssistant, "no such player") => {
            "That player isn't on the Music Assistant server now: check the speaker is on and shows in Music \
             Assistant, then try again."
                .into()
        }
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HA: &str = "home-assistant/hub";
    const IMMICH: &str = "immich/photos";
    const ICAL: &str = "ical/feeds";
    const MA: &str = "music-assistant/server";

    fn what(name: &str, provider: &str, error: &str, cause: Option<&str>) -> String {
        binding(name, provider, error, cause).what
    }

    #[test]
    fn every_known_message_gets_plain_words_and_a_next_step() {
        let cases: &[(&str, &str, &str, Option<&str>, &str)] = &[
            (
                "Home Assistant",
                HA,
                "its host could not be found",
                None,
                "can't find",
            ),
            (
                "Home Assistant",
                HA,
                "it refused the connection",
                None,
                "accepted the connection",
            ),
            (
                "Home Assistant",
                HA,
                "dialling took too long",
                None,
                "in time",
            ),
            (
                "Home Assistant",
                HA,
                "its certificate is not trusted",
                None,
                "isn't trusted",
            ),
            (
                "Home Assistant",
                HA,
                "Home Assistant refused the access token",
                None,
                "access token",
            ),
            (
                "Home Assistant",
                HA,
                "it answered, but not as the service's live connection",
                None,
                "isn't Home Assistant",
            ),
            (
                "Immich",
                IMMICH,
                "Immich refused the API key (albums)",
                None,
                "API key",
            ),
            (
                "Immich",
                IMMICH,
                "Immich: albums: no answer",
                Some("it refused the connection"),
                "accepted the connection",
            ),
            (
                "Immich",
                IMMICH,
                "Immich: albums: the answer is not JSON",
                None,
                "isn't Immich",
            ),
            (
                "Immich",
                IMMICH,
                "Immich: albums: no answer",
                Some("its certificate is not trusted"),
                "isn't trusted",
            ),
            (
                "iCal feeds",
                ICAL,
                "feed 1: not an iCalendar feed (no VCALENDAR)",
                None,
                "not with a calendar",
            ),
            (
                "iCal feeds",
                ICAL,
                "feed 1: HTTP 404",
                None,
                "isn't at that address",
            ),
            (
                "iCal feeds",
                ICAL,
                "feed 1: HTTP 403",
                None,
                "turned the address down",
            ),
            (
                "iCal feeds",
                ICAL,
                "feed 1: its host could not be found",
                None,
                "can't find",
            ),
            (
                "Music Assistant",
                MA,
                "not connected to the service right now",
                None,
                "can't reach",
            ),
            (
                "Home Assistant",
                HA,
                "the connection closed while signing in",
                None,
                "while Den Dash was signing in",
            ),
        ];
        for (name, provider, error, cause, want) in cases {
            let p = binding(name, provider, error, *cause);
            assert!(p.what.contains(want), "{error}: {p:?}");
            assert!(!p.next.is_empty(), "{error}: no next step");
            assert!(!p.what.contains("feed 1"), "{error}: {p:?}");
        }
    }

    #[test]
    fn a_connection_that_never_answers_says_so() {
        let p = binding(
            "Music Assistant",
            MA,
            crate::integration_host::NO_ANSWER,
            None,
        );
        assert!(
            p.what.contains("hasn't answered Den Dash's sign-in"),
            "{p:?}"
        );
        assert!(p.next.contains("restarting it"), "{p:?}");
        let p = binding(
            "Home Assistant",
            HA,
            crate::integration_host::NO_ANSWER,
            None,
        );
        assert!(
            p.what.starts_with("Home Assistant took the connection"),
            "{p:?}"
        );
    }

    #[test]
    fn a_binding_still_waiting_says_where_it_is_stuck() {
        use crate::integration_host as host;
        let waiting = |stage: &str| format!("{}: {stage}", host::STILL_WAITING);
        let p = binding(
            "Music Assistant",
            MA,
            &waiting(host::STAGE_CONNECTING),
            None,
        );
        assert!(
            p.what
                .contains("can't finish connecting to Music Assistant"),
            "{p:?}"
        );
        assert!(
            p.next.contains("8095") && p.next.contains("add-on's Network settings"),
            "{p:?}"
        );
        let p = binding("Home Assistant", HA, &waiting(host::STAGE_CONNECTING), None);
        assert!(
            p.what.contains("can't finish connecting to Home Assistant"),
            "{p:?}"
        );
        assert!(!p.next.contains("8095"), "{p:?}");
        // Connected and silent reads as the service not answering.
        let p = binding("Music Assistant", MA, &waiting(host::STAGE_SILENT), None);
        assert!(
            p.what.contains("hasn't answered Den Dash's sign-in"),
            "{p:?}"
        );
        let p = binding("Music Assistant", MA, &waiting(host::STAGE_STALLED), None);
        assert!(
            p.what.contains("stopped checking its integrations"),
            "{p:?}"
        );
        for stage in [
            host::STAGE_NOT_STARTED,
            host::STAGE_NO_CONNECTION,
            host::STAGE_NOT_POLLED,
            host::STAGE_POLLING,
            host::STAGE_POLLED_EMPTY,
        ] {
            let p = binding("Immich", "immich/server", &waiting(stage), None);
            assert!(
                p.what.contains("hasn't been able to ask Immich"),
                "{stage}: {p:?}"
            );
            assert!(p.next.contains("Restart Den Dash"), "{stage}: {p:?}");
        }
    }

    #[test]
    fn music_assistant_says_it_needs_a_token() {
        for (error, says) in [
            (
                "Music Assistant refused the token",
                "turned down the one in this binding",
            ),
            (
                "the sign-in secret is not set",
                "answer nothing without one",
            ),
        ] {
            let p = binding("Music Assistant", MA, error, None);
            assert!(p.what.starts_with("Music Assistant needs a token"), "{p:?}");
            assert!(p.what.contains(says), "{p:?}");
            assert!(p.next.contains("Settings, then Profile"), "{p:?}");
            assert!(!p.what.contains("isn't working"), "{p:?}");
        }
    }

    #[test]
    fn an_integration_that_could_not_start_says_so() {
        let p = binding(
            "iCal feeds",
            ICAL,
            "could not start: this machine refused to run its code",
            None,
        );
        assert_eq!(
            p.what,
            "Could not start this integration: this machine refused to run its code."
        );
        assert!(p.next.contains("journalctl -u den-dash"), "{p:?}");
        // Every reason the host gives is said; anything else that starts the same way is not.
        for r in crate::integration_host::START_REASONS {
            let w = what("Immich", IMMICH, &format!("could not start: {r}"), None);
            assert_eq!(w, format!("Could not start this integration: {r}."));
        }
        let w = what(
            "Immich",
            IMMICH,
            "could not start: open /home/someone/secret.key failed",
            None,
        );
        assert_eq!(w, "Could not start this integration.");
    }

    #[test]
    fn a_calendar_with_several_feeds_names_which_one() {
        let w = what(
            "iCal feeds",
            ICAL,
            "feed 2: HTTP 404; feed 3: HTTP 500",
            None,
        );
        assert!(
            w.starts_with("Calendar address 2: the calendar isn't"),
            "{w}"
        );
    }

    #[test]
    fn only_a_status_number_is_repeated() {
        let w = what("Immich", IMMICH, "HTTP 503", None);
        assert!(w.contains("(HTTP 503)"), "{w}");
        // "http " followed by anything but a status: general words, nothing repeated.
        let w = what("Immich", IMMICH, "see http abc/secret-ish", None);
        assert!(
            !w.contains("abc") && w.contains("Immich isn't working"),
            "{w}"
        );
    }

    #[test]
    fn anything_else_is_general_and_never_repeated() {
        let p = binding("Immich", IMMICH, "something odd: secret-ish detail", None);
        assert!(
            !p.what.contains("secret-ish") && !p.next.contains("secret-ish"),
            "{p:?}"
        );
        assert!(p.what.contains("Immich isn't working"));
    }

    #[test]
    fn only_known_notes_are_shown() {
        assert!(
            note(IMMICH, "memories unavailable")
                .unwrap()
                .contains("On this day")
        );
        assert_eq!(note(IMMICH, "anything else: /some/path"), None);
        assert!(
            note(IMMICH, "no favourites")
                .unwrap()
                .contains("Whole library")
        );
        assert_eq!(
            card_hint(IMMICH, "no favourites"),
            Some("Pick an album or mark favourites in Immich")
        );
        assert_eq!(card_hint(IMMICH, "memories unavailable"), None);
        assert_eq!(card_hint(HA, "no favourites"), None);
        for n in ["no favourites", "memories unavailable"] {
            assert!(
                !note(IMMICH, n).unwrap().contains("  "),
                "{n}: a run of spaces"
            );
        }
        assert_eq!(note(HA, "memories unavailable"), None);
    }

    #[test]
    fn a_missing_player_is_said_plainly_and_other_action_errors_stay() {
        assert!(action(MA, "no such player").contains("isn't on the Music Assistant server"));
        assert_eq!(
            action(MA, "volume must be 0 to 100"),
            "volume must be 0 to 100"
        );
    }
}
