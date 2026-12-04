//! The iCal integration end to end: the built-in pack's real component, compiled by the host,
//! fed invented fixture feeds by a stand-in fetcher (no network), its answer checked and cached,
//! and a card on the binding reading it.

use den_dash::capability::{Binding, Capability};
use den_dash::integration_host::{Fetch, Fetched, Integrations};
use den_dash::pack::Registry;
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

/// A request the fixtures saw: the address and its headers.
type Asked = (String, Vec<(String, String)>);

/// Serves fixture feeds by address, and records what it was asked for (headers included).
#[derive(Default)]
struct Fixtures {
    feeds: HashMap<String, (u16, String)>,
    asked: Mutex<Vec<Asked>>,
}

impl Fetch for Fixtures {
    fn get<'a>(
        &'a self,
        url: &'a str,
        headers: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = Result<Fetched, String>> + Send + 'a>> {
        Box::pin(async move {
            self.asked
                .lock()
                .unwrap()
                .push((url.to_string(), headers.to_vec()));
            match self.feeds.get(url) {
                Some((status, body)) => Ok(Fetched {
                    status: *status,
                    body: body.clone().into_bytes(),
                }),
                None => Err("could not connect".into()),
            }
        })
    }
}

const FAMILY: &str = "https://calendar.example.com/private-sample-token/family.ics";
const SCHOOL: &str = "https://school.example.org/term.ics";

fn feed(name: &str, events: &str) -> String {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:{name}\r\n{events}END:VCALENDAR\r\n")
}

fn binding(feeds: &str) -> Binding {
    let mut settings = serde_json::Map::new();
    settings.insert("feeds".into(), feeds.into());
    settings.insert("time_zone".into(), "Europe/Berlin".into());
    settings.insert("days".into(), serde_json::json!(366));
    Binding {
        id: "family-calendar".into(),
        capability: Capability::Calendar,
        provider: "ical/feeds".into(),
        label: "Family".into(),
        settings,
        is_default: true,
        secret_keys: vec!["feeds".into()],
    }
}

fn host(dir: &Path, fixtures: Arc<Fixtures>) -> Integrations {
    Integrations::new(
        &dir.join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        fixtures,
    )
    .unwrap()
}

#[tokio::test]
async fn feeds_become_checked_calendar_data_and_failures_keep_the_last_good_data() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fx = Fixtures::default();
    fx.feeds.insert(
        FAMILY.into(),
        (200, feed("Family", "BEGIN:VEVENT\r\nUID:bins@example.com\r\nSUMMARY:Bins out\r\nDTSTART;TZID=Europe/Berlin:20260101T190000\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\n")),
    );
    fx.feeds.insert(
        SCHOOL.into(),
        (200, feed("School", "BEGIN:VEVENT\r\nUID:term@example.org\r\nSUMMARY:Term ends\r\nDTSTART;VALUE=DATE:20270701\r\nEND:VEVENT\r\n")),
    );
    let fx = Arc::new(fx);
    let ints = host(tmp.path(), fx.clone());
    let reg = Registry::builtin_only();
    let b = binding(&format!("{FAMILY} {SCHOOL}"));

    assert!(ints.read(&b).is_none(), "nothing before the first poll");
    ints.poll(&reg, &b).await.unwrap();
    let read = ints.read(&b).unwrap();
    assert!(read.error.is_none() && read.updated.is_some());
    let data = serde_json::to_value(read.data.unwrap()).unwrap();
    assert_eq!(
        data["calendars"],
        serde_json::json!([{ "id": "feed-1", "name": "Family" }, { "id": "feed-2", "name": "School" }])
    );
    let events = data["events"].as_array().unwrap();
    assert!(
        events.len() > 40,
        "a weekly event over a year: {}",
        events.len()
    );
    assert!(
        events
            .iter()
            .all(|e| e["title"] == "Bins out" || e["title"] == "Term ends")
    );

    // The addresses were fetched host-side; the component saw none of them, nor any secret.
    let asked: Vec<String> = fx
        .asked
        .lock()
        .unwrap()
        .iter()
        .map(|(u, _)| u.clone())
        .collect();
    assert_eq!(asked, [FAMILY, SCHOOL]);

    // A poll that fails keeps the last good data, marks why, and never names the address.
    let mut broken = Fixtures::default();
    broken.feeds.insert(FAMILY.into(), (500, String::new()));
    let ints2 = host(tmp.path(), Arc::new(broken));
    let b2 = binding(FAMILY);
    let err = ints2.poll(&reg, &b2).await.unwrap_err();
    assert_eq!(err, "feed 1: HTTP 500");
    assert!(!err.contains("example") && !err.contains("token"));
    assert!(ints2.read(&b2).unwrap().data.is_none());
}

#[tokio::test]
async fn new_settings_start_a_fresh_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fx = Fixtures::default();
    fx.feeds.insert(FAMILY.into(), (200, feed("Family", "")));
    let ints = host(tmp.path(), Arc::new(fx));
    let reg = Registry::builtin_only();
    let b = binding(FAMILY);
    ints.poll(&reg, &b).await.unwrap();
    assert!(ints.read(&b).is_some());
    let mut changed = b.clone();
    changed.settings.insert("days".into(), serde_json::json!(7));
    assert!(
        ints.read(&changed).is_none(),
        "data read with other settings is not served"
    );
}

#[test]
fn the_ical_pack_is_built_in_and_its_component_matches_its_pin() {
    let reg = Registry::builtin_only();
    let i = reg.integration("ical/feeds").expect("built in");
    let bytes =
        den_dash::pack::builtin_component("ical", i.entry.component.as_deref().unwrap()).unwrap();
    use sha2::Digest;
    let sum: String = sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(Some(sum.as_str()), i.entry.component_sha256.as_deref());
    // The feed addresses are a secret setting and must be https addresses with host names.
    let s = |v: &str| std::collections::BTreeMap::from([("feeds".to_string(), v.to_string())]);
    assert!(
        i.entry
            .check_settings(&s(&format!("{FAMILY} {SCHOOL}")))
            .is_ok()
    );
    for bad in [
        "http://calendar.example.com/x.ics",
        "https://192.0.2.1/x.ics",
        "webcal://calendar.example.com/x.ics",
        "nonsense",
    ] {
        let e = i.entry.check_settings(&s(bad)).unwrap_err();
        assert!(!e.contains(bad), "the value is never echoed: {e}");
    }
}
