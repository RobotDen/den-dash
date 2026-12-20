//! The integration walkthroughs in docs/integrations/, followed step by step: a fresh install set up
//! with the sample household, the admin signed in with a one-time code, and each service bound on
//! the settings pages through the same forms a person fills in. Fake servers with invented data
//! stand in for Home Assistant, Immich and Music Assistant, and a fixture fetcher for the iCal
//! feed. Each test then reads the kitchen panel's "family" scene and checks it shows the fake
//! service's data.
//!
//! The docs and the tests are checked against each other: every field a walkthrough tells you to
//! fill in must be on the form, with the value the test types, and every \`code\` item under
//! "What you should now see" must be on the screen. With \`DEN_DASH_WALKTHROUGH_SHOTS\` set to a
//! headless Chrome or Chromium, each test also takes the walkthrough's screenshot from the same run
//! and writes it to docs/integrations/img/, drawn by a screen paired with the display.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::egress::Resolve;
use den_dash::integration_host::{Fetch, Fetched, Integrations};
use den_dash::integration_socket::Timing;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

const SETUP_CODE: &str = "0123456789abcdef";
const DISPLAY: &str = "kitchen-panel";
const SCENE: &str = "family";

// --- the walkthrough documents ---------------------------------------------------------------------

fn doc(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("docs/integrations/{name}.md"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The text of a document's \`## heading\` section, up to the next \`## \`.
fn section<'a>(doc: &'a str, heading: &str) -> &'a str {
    let start = doc
        .find(&format!("\n## {heading}"))
        .unwrap_or_else(|| panic!("the walkthrough has no \"## {heading}\" section"));
    let rest = &doc[start + 1..];
    let end = rest[3..].find("\n## ").map_or(rest.len(), |i| i + 3);
    &rest[..end]
}

/// The rows of every table in \`text\`, header and separator rows left out: the cells, trimmed.
fn table_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for line in text.lines().map(str::trim) {
        if !line.starts_with('|') || line.starts_with("|---") || line.starts_with("| ---") {
            continue;
        }
        let cells: Vec<String> = line
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_string())
            .collect();
        if cells.first().is_some_and(|c| c == "Field") {
            continue;
        }
        rows.push(cells);
    }
    rows
}

/// Every \`code\` span in \`text\`.
fn code_spans(text: &str) -> Vec<String> {
    text.split('\u{60}')
        .enumerate()
        .filter(|(i, _)| i % 2 == 1)
        .map(|(_, s)| s.to_string())
        .collect()
}

/// One binding a walkthrough makes: the capability's heading on the settings page, the provider
/// as the "Bind to" list names it, and the fields typed in (label as the form shows it, value).
struct Bind<'a> {
    capability: &'a str,
    capability_label: &'a str,
    provider: &'a str,
    fields: &'a [(&'a str, &'a str)],
}

/// The walkthrough tells you to do what the test does: it names the capability and the provider
/// option, and its tables list exactly the fields the test fills in, each literal value (in code
/// spans) being the one typed. A secret is not written in the walkthrough; the test types its own.
fn check_steps(name: &str, binds: &[Bind<'_>], secrets: &[&str]) {
    let d = doc(name);
    let steps = section(&d, "Steps");
    let rows = table_rows(steps);
    for b in binds {
        assert!(
            steps.contains(&format!("**{}**", b.capability_label)),
            "{name}: the steps don't name the {} capability",
            b.capability_label
        );
        for (label, value) in b.fields {
            let row = rows
                .iter()
                .find(|r| r[0] == *label)
                .unwrap_or_else(|| panic!("{name}: no table row for the field {label:?}"));
            // The value the test types is the one the row says "This walkthrough uses `…`" for;
            // a secret's row describes it instead.
            let used = row[1]
                .split_once("This walkthrough uses \u{60}")
                .and_then(|(_, r)| r.split_once('\u{60}'))
                .map(|(v, _)| v);
            if secrets.contains(label) {
                assert!(
                    used.is_none(),
                    "{name}: the walkthrough shows a value for the secret {label:?}"
                );
            } else {
                assert_eq!(
                    used,
                    Some(*value),
                    "{name}: the walkthrough should say \"This walkthrough uses \u{60}{value}\u{60}\" for {label:?}"
                );
            }
        }
    }
    for r in &rows {
        assert!(
            binds
                .iter()
                .any(|b| b.fields.iter().any(|(l, _)| *l == r[0])),
            "{name}: the walkthrough lists a field {:?} the test doesn't fill in",
            r[0]
        );
    }
}

/// Everything in code spans under "What you should now see" that is on the display.
fn expected_on_screen(name: &str) -> Vec<String> {
    let d = doc(name);
    let see = section(&d, "What you should now see");
    let items = code_spans(see);
    assert!(
        !items.is_empty(),
        "{name}: nothing to look for on the screen"
    );
    assert!(
        see.contains(&format!("](img/{name}.png)")),
        "{name}: the walkthrough doesn't show its screenshot"
    );
    items
}

// --- an install, driven over HTTP ------------------------------------------------------------------

/// Points each fake service's host name at the port it listens on, on this machine. A name given
/// port 0 doesn't exist.
#[derive(Default)]
struct Hosts(HashMap<String, u16>);

impl Resolve for Hosts {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        if self.0.get(host) == Some(&0) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no such host",
            ));
        }
        let port = self.0.get(host).copied().unwrap_or(port);
        Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))])
    }
}

/// Serves fixture feeds by address, with a status other than 200 where one is given, or the
/// host's own refusal where one is; nothing else is reachable.
#[derive(Default)]
struct Feeds(
    HashMap<String, String>,
    HashMap<String, u16>,
    HashMap<String, String>,
);

impl Fetch for Feeds {
    fn get<'a>(
        &'a self,
        url: &'a str,
        _: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = Result<Fetched, String>> + Send + 'a>> {
        Box::pin(async move {
            if let Some(e) = self.2.get(url) {
                return Err(e.clone());
            }
            match self.0.get(url) {
                Some(body) => Ok(Fetched {
                    status: self.1.get(url).copied().unwrap_or(200),
                    body: body.clone().into_bytes(),
                }),
                None => Err("could not connect".into()),
            }
        })
    }
}

struct Install {
    _dir: tempfile::TempDir,
    router: Router,
    cookie: String,
}

struct Resp {
    status: StatusCode,
    location: Option<String>,
    cookie: Option<String>,
    /// Every Set-Cookie header, in order.
    cookies: Vec<String>,
    body: String,
}

impl Resp {
    /// The value the response sets for the cookie `name`.
    fn cookie_named(&self, name: &str) -> Option<String> {
        self.cookies.iter().find_map(|c| {
            c.split(';')
                .next()?
                .strip_prefix(&format!("{name}="))
                .map(str::to_string)
        })
    }
}

async fn send(app: &Router, req: Request<Body>) -> Resp {
    let res = app.clone().oneshot(req).await.unwrap();
    let h = |n: header::HeaderName| {
        res.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let (status, location, cookie) = (res.status(), h(header::LOCATION), h(header::SET_COOKIE));
    let cookies = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_string))
        .collect();
    let body = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec())
        .unwrap_or_default();
    Resp {
        status,
        location,
        cookie,
        cookies,
        body,
    }
}

fn get(uri: &str, cookie: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

fn post(uri: &str, cookie: &str, form: &[(&str, &str)]) -> Request<Body> {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");
    Request::post(uri)
        .header(header::COOKIE, cookie)
        .header(header::HOST, "den-dash.example")
        .header(header::ORIGIN, "http://den-dash.example")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

impl Install {
    /// A fresh install: set up with the sample household on the setup page, then the admin
    /// signed in with a one-time code (what \`den-dash admin code\` prints).
    async fn new(hosts: Hosts, feeds: Feeds) -> Install {
        Self::with_compiler(hosts, feeds, Path::new(env!("CARGO_BIN_EXE_den-dash"))).await
    }

    /// The same, with another program compiling its components: one that always fails stands in
    /// for a machine where an integration's code can't be loaded.
    async fn with_compiler(hosts: Hosts, feeds: Feeds, compiler: &Path) -> Install {
        let dir = tempfile::tempdir().unwrap();
        let ints = Integrations::new(&dir.path().join("components"), compiler, Arc::new(feeds))
            .unwrap()
            .with_resolver(Arc::new(hosts))
            .with_socket_timing(Timing {
                backoff_start: Duration::from_millis(50),
                backoff_max: Duration::from_millis(200),
                connect_timeout: Duration::from_secs(2),
                ..Timing::default()
            });
        let ints = Arc::new(ints);
        let state = AppState::with_integrations(
            Store::open_in_memory().unwrap(),
            Some(SETUP_CODE.into()),
            None,
            Box::new(den_dash::intent::Providers::new(ints.clone())),
            ints,
        );
        // What the server does in the background (src/main.rs): poll and connect what is bound.
        {
            let state = state.clone();
            tokio::spawn(async move {
                loop {
                    if let (Ok(reg), Ok(b)) = (state.registry(), state.store.bindings()) {
                        state.integrations.poll_due(&reg, &b);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            });
        }
        let app = web::router(state.clone());

        let r = send(
            &app,
            post(
                "/setup",
                "",
                &[("code", SETUP_CODE), ("start", "sample-household")],
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);

        state.store.add_admin_code("fedcba9876543210", 60).unwrap();
        let r = send(&app, post("/admin", "", &[("code", "fedcba9876543210")])).await;
        assert_eq!(r.location.as_deref(), Some("/settings"), "{}", r.body);
        let cookie = r.cookie.unwrap().split(';').next().unwrap().to_string();
        Install {
            _dir: dir,
            router: app,
            cookie,
        }
    }

    /// Bind a capability the way the walkthrough says: on /settings, choose the provider under
    /// the capability and press Next; fill in the form; Save.
    async fn bind(&self, b: &Bind<'_>, secrets: &[(&str, &str)]) {
        let settings = send(&self.router, get("/settings", &self.cookie)).await;
        assert_eq!(settings.status, StatusCode::OK);
        assert!(
            settings
                .body
                .contains(&format!("<h3>{}</h3>", b.capability_label)),
            "the settings page has no {} heading",
            b.capability_label
        );
        assert!(
            settings
                .body
                .contains(&format!("<option value=\"{}\">", b.provider)),
            "the settings page doesn't offer {}",
            b.provider
        );
        let form = send(
            &self.router,
            get(
                &format!(
                    "/settings/bind?capability={}&provider={}",
                    b.capability,
                    enc(b.provider)
                ),
                &self.cookie,
            ),
        )
        .await;
        assert_eq!(form.status, StatusCode::OK, "{}", form.body);
        let page = self.form_fields(&form.body);
        let mut fill: Vec<(String, String)> = vec![
            ("capability".into(), b.capability.into()),
            ("provider".into(), b.provider.into()),
            ("editing".into(), String::new()),
            ("default".into(), "1".into()),
        ];
        for (name, value) in &page {
            if name == "id" || name == "label" {
                fill.push((name.clone(), value.clone()));
            }
        }
        for (label, value) in b.fields {
            let field = page_field(&form.body, label);
            let value = secrets
                .iter()
                .find(|(l, _)| l == label)
                .map_or(*value, |(_, v)| *v);
            fill.push((field, value.to_string()));
        }
        let fill: Vec<(&str, &str)> = fill.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let r = send(&self.router, post("/settings/bind", &self.cookie, &fill)).await;
        assert_eq!(
            (r.status, r.location.as_deref()),
            (StatusCode::SEE_OTHER, Some("/settings")),
            "saving the binding: {}",
            r.body
        );
    }

    /// Wait until the settings page shows `text` with the binding `id`.
    async fn settings_say(&self, id: &str, text: &str) {
        let mut line = String::new();
        for _ in 0..300 {
            let page = send(&self.router, get("/settings", &self.cookie))
                .await
                .body;
            line = page
                .split("<li>")
                .find(|l| l.contains(&format!("({id})")))
                .unwrap_or_default()
                .to_string();
            if line.contains(text) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the settings page doesn't say {text:?} for {id}: {line}");
    }

    /// The prefilled values of the form's text inputs, by name.
    fn form_fields(&self, html: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for part in html.split("<input ").skip(1) {
            let attr = |a: &str| {
                part.split_once(&format!("{a}=\""))
                    .and_then(|(_, r)| r.split_once('"'))
                    .map(|(v, _)| v.to_string())
            };
            if let Some(n) = attr("name") {
                out.push((n, attr("value").unwrap_or_default()));
            }
        }
        out
    }

    /// The scene as the display gets it.
    async fn scene(&self) -> String {
        let r = send(
            &self.router,
            get(
                &format!("/api/v0/displays/{DISPLAY}/scenes/{SCENE}"),
                &self.cookie,
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.body
    }

    /// Wait until the scene shows everything the walkthrough says it should.
    async fn shows(&self, name: &str) {
        let want = expected_on_screen(name);
        let mut scene = String::new();
        for _ in 0..300 {
            scene = self.scene().await;
            if want.iter().all(|w| scene.contains(&json_text(w))) {
                self.screenshot(name).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let missing: Vec<&String> = want
            .iter()
            .filter(|w| !scene.contains(&json_text(w)))
            .collect();
        panic!("{name}: the display doesn't show {missing:?}\n{scene}");
    }

    /// Pair a new screen with the display, as a person does: the screen opens /d/<display> and
    /// shows a code, the admin enters it on Settings → Displays, and the screen's next visit claims
    /// its device token. Returns the `dd_display` cookie the screen then sends.
    async fn pair_screen(&self) -> String {
        let first = send(&self.router, get(&format!("/d/{DISPLAY}"), "")).await;
        assert_eq!(first.status, StatusCode::OK, "{}", first.body);
        let pairing = first
            .cookie_named("dd_pairing")
            .expect("an unpaired screen gets a pairing cookie");
        let code = pairing
            .split_once('.')
            .expect("a pairing cookie with its code")
            .1;
        let ok = send(
            &self.router,
            post(
                &format!("/settings/displays/{DISPLAY}/pair"),
                &self.cookie,
                &[("code", code)],
            ),
        )
        .await;
        assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
        let claimed = send(
            &self.router,
            get(&format!("/d/{DISPLAY}"), &format!("dd_pairing={pairing}")),
        )
        .await;
        assert_eq!(claimed.status, StatusCode::SEE_OTHER, "{}", claimed.body);
        let device = claimed
            .cookie_named("dd_display")
            .filter(|t| !t.is_empty())
            .expect("the paired screen's device token");
        format!("dd_display={device}")
    }

    /// With DEN_DASH_WALKTHROUGH_SHOTS naming a headless Chrome, take the walkthrough's
    /// screenshot of the display as a screen paired with it draws it: not the admin's preview,
    /// which shows a preview note and the cards a screen leaves out. The kitchen panel is in safe
    /// mode, so the screen is shown as it rests on the wall, locked.
    async fn screenshot(&self, name: &str) {
        let Some(chrome) = std::env::var_os("DEN_DASH_WALKTHROUGH_SHOTS") else {
            return;
        };
        let cookie = header::HeaderValue::from_str(&self.pair_screen().await).unwrap();
        let app = self.router.clone().layer(axum::middleware::map_request(
            move |mut req: Request<Body>| {
                let cookie = cookie.clone();
                async move {
                    req.headers_mut().insert(header::COOKIE, cookie);
                    req
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let out: PathBuf =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("docs/integrations/img/{name}.png"));
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        let url = format!("http://127.0.0.1:{port}/d/{DISPLAY}?scene={SCENE}");
        // Never wait on Chrome for long: a stuck one fails the test in a minute, not CI's whole
        // timeout.
        let png = tokio::time::timeout(
            Duration::from_secs(60),
            screen_shot(Path::new(&chrome), &url),
        )
        .await
        .expect("Chrome took over a minute for the screenshot");
        std::fs::write(&out, png).unwrap();
        server.abort();
    }
}

/// A 1280x800 screenshot of `url` in a headless Chrome, taken once the screen's script has taken
/// over from the server's page (it marks the page `dd-app`) and its fonts are in. Chrome's own
/// `--screenshot` can't wait for that: it shoots at the page's load, before the script's first
/// read is back, and a paired screen's open event stream keeps a virtual-time budget from ever
/// running out. So this drives Chrome through its DevTools protocol, as the board's shots do.
async fn screen_shot(chrome: &Path, url: &str) -> Vec<u8> {
    use std::io::BufRead;
    let profile = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(chrome)
        .args([
            "--headless",
            "--no-sandbox",
            "--hide-scrollbars",
            "--window-size=1280,800",
            "--remote-debugging-port=0",
        ])
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .arg("about:blank")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map(Chrome)
        .expect("Chrome starts");
    // Chrome says where its DevTools listen on stderr; the rest of stderr is drained, unread.
    let stderr = child.0.stderr.take().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut tx = Some(tx);
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            if let Some(at) = line.find("ws://")
                && let Some(tx) = tx.take()
            {
                let _ = tx.send(line[at..].trim().to_string());
            }
        }
    });
    let ws_url = rx.await.expect("Chrome said nothing of its DevTools");
    let host = ws_url
        .trim_start_matches("ws://")
        .split('/')
        .next()
        .unwrap()
        .to_string();
    let tcp = tokio::net::TcpStream::connect(&host).await.unwrap();
    let (ws, _) = tokio_tungstenite::client_async(ws_url.as_str(), tcp)
        .await
        .unwrap();
    let mut cdp = DevTools { ws, next: 0 };
    let target = cdp
        .call("Target.createTarget", json!({ "url": "about:blank" }), None)
        .await;
    let attached = cdp
        .call(
            "Target.attachToTarget",
            json!({ "targetId": target["targetId"], "flatten": true }),
            None,
        )
        .await;
    let session = attached["sessionId"].as_str().unwrap().to_string();
    let s = Some(session.as_str());
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": 1280, "height": 800, "deviceScaleFactor": 1, "mobile": false }),
        s,
    )
    .await;
    cdp.call("Page.navigate", json!({ "url": url }), s).await;
    let mut taken_over = false;
    for _ in 0..150 {
        let r = cdp
            .call(
                "Runtime.evaluate",
                json!({ "returnByValue": true,
                    "expression": "document.documentElement.classList.contains('dd-app')" }),
                s,
            )
            .await;
        if r["result"]["value"] == true {
            taken_over = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        taken_over,
        "the screen's script never took over from the server's page in 30 seconds"
    );
    cdp.call(
        "Runtime.evaluate",
        json!({ "awaitPromise": true, "expression": "document.fonts.ready.then(() => true)" }),
        s,
    )
    .await;
    // The cards fit their text to their size once drawn, and pictures load: a moment for both.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let shot = cdp
        .call("Page.captureScreenshot", json!({ "format": "png" }), s)
        .await;
    drop(child);
    base64_decode(shot["data"].as_str().unwrap())
}

/// A Chrome that is killed when dropped, also when the test gives up on it.
struct Chrome(std::process::Child);

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Chrome's DevTools protocol over its WebSocket: one call at a time.
struct DevTools {
    ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    next: u64,
}

impl DevTools {
    /// Call `method` (on a page's `session`, or on the browser) and return its result; events
    /// that arrive meanwhile are passed over.
    async fn call(&mut self, method: &str, params: Value, session: Option<&str>) -> Value {
        self.next += 1;
        let mut m = json!({ "id": self.next, "method": method, "params": params });
        if let Some(s) = session {
            m["sessionId"] = s.into();
        }
        self.ws.send(Message::text(m.to_string())).await.unwrap();
        loop {
            let Some(Ok(Message::Text(t))) = self.ws.next().await else {
                panic!("Chrome's DevTools closed during {method}");
            };
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["id"] == self.next {
                assert!(v.get("error").is_none(), "{method}: {v}");
                return v["result"].clone();
            }
        }
    }
}

/// Standard base64, as DevTools sends a screenshot.
fn base64_decode(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text
        .bytes()
        .filter(|c| *c != b'=' && !c.is_ascii_whitespace())
    {
        let v = ALPHABET
            .iter()
            .position(|a| *a == c)
            .expect("base64 from DevTools") as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

#[test]
fn base64_from_devtools_decodes() {
    assert_eq!(base64_decode("aGVsbG8="), b"hello");
    assert_eq!(base64_decode("aGk="), b"hi");
    assert_eq!(base64_decode("AAEC/w=="), [0, 1, 2, 255]);
    assert_eq!(base64_decode(""), b"");
}

/// A form field's name, by the label the form shows for it.
fn page_field(html: &str, label: &str) -> String {
    let at = html
        .find(&format!("<label>{label}"))
        .unwrap_or_else(|| panic!("the form has no field labelled {label:?}\n{html}"));
    let rest = &html[at..];
    let name = rest
        .split_once("name=\"")
        .and_then(|(_, r)| r.split_once('"'))
        .unwrap()
        .0;
    name.to_string()
}

/// \`s\` as it appears inside a JSON string.
fn json_text(s: &str) -> String {
    let j = serde_json::to_string(s).unwrap();
    j[1..j.len() - 1].to_string()
}

async fn ws_listener() -> (tokio::net::TcpListener, u16) {
    let l = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

fn now_plus(secs: i64) -> String {
    let t = time::OffsetDateTime::now_utc() + time::Duration::seconds(secs);
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

fn today_plus(days: i64) -> String {
    let d = time::OffsetDateTime::now_utc().date() + time::Duration::days(days);
    format!("{d}T00:00:00+00:00")
}

// --- Home Assistant --------------------------------------------------------------------------------

const HA_TOKEN: &str = "invented-long-lived-token";

/// A fake Home Assistant with an invented weather entity and a running kitchen timer.
async fn fake_home_assistant() -> u16 {
    let (listener, port) = ws_listener().await;
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let send = |v: Value| Message::text(v.to_string());
                ws.send(send(json!({ "type": "auth_required" })))
                    .await
                    .unwrap();
                let Some(Ok(Message::Text(auth))) = ws.next().await else {
                    return;
                };
                let auth: Value = serde_json::from_str(&auth).unwrap();
                if auth["access_token"] != HA_TOKEN {
                    let _ = ws
                        .send(send(
                            json!({ "type": "auth_invalid", "message": "Invalid access token" }),
                        ))
                        .await;
                    return;
                }
                ws.send(send(json!({ "type": "auth_ok" }))).await.unwrap();
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let f: Value = serde_json::from_str(&text).unwrap();
                    let id = f["id"].clone();
                    let result = |r: Value| {
                        send(json!({ "id": id, "type": "result", "success": true, "result": r }))
                    };
                    let answer = match (f["type"].as_str(), f["service"].as_str()) {
                        (Some("get_states"), _) => json!([
                            { "entity_id": "weather.maple_street", "state": "partlycloudy",
                              "attributes": { "friendly_name": "Maple Street", "temperature": 14.0,
                                              "temperature_unit": "°C", "humidity": 62 } },
                            { "entity_id": "timer.pasta", "state": "active",
                              "attributes": { "friendly_name": "Pasta", "duration": "0:10:00",
                                              "finishes_at": now_plus(8 * 60) } },
                        ]),
                        (Some("call_service"), Some("get_forecasts")) => json!({ "response": {
                            "weather.maple_street": { "forecast": [
                                { "datetime": today_plus(0), "condition": "partlycloudy", "temperature": 16.0, "templow": 9.0 },
                                { "datetime": today_plus(1), "condition": "rainy", "temperature": 12.0, "templow": 8.0, "precipitation_probability": 80 },
                                { "datetime": today_plus(2), "condition": "sunny", "temperature": 18.0, "templow": 10.0 },
                            ] } } }),
                        _ => Value::Null,
                    };
                    if ws.send(result(answer)).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn home_assistant_walkthrough() {
    let port = fake_home_assistant().await;
    let mut hosts = Hosts::default();
    hosts.0.insert("homeassistant.example".into(), port);
    let house = Install::new(hosts, Feeds::default()).await;

    let fields: &[(&str, &str)] = &[
        (
            "Home Assistant address",
            "http://homeassistant.example:8123",
        ),
        ("Access token", "your long-lived access token"),
    ];
    let secrets = [("Access token", HA_TOKEN)];
    let binds = [
        Bind {
            capability: "weather",
            capability_label: "Weather",
            provider: "home-assistant/hub",
            fields,
        },
        Bind {
            capability: "timers",
            capability_label: "Timers",
            provider: "home-assistant/hub",
            fields,
        },
    ];
    check_steps("home-assistant", &binds, &["Access token"]);
    for b in &binds {
        house.bind(b, &secrets).await;
    }
    house.shows("home-assistant").await;
    house.settings_say("weather-hub", "Working").await;
    house.settings_say("timers-hub", "Working").await;
}

/// A token Home Assistant refuses: the settings page says so next to the binding, as the
/// walkthrough's "If it doesn't work" section tells you to look.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_home_assistant_token_shows_on_the_settings_page() {
    let port = fake_home_assistant().await;
    let mut hosts = Hosts::default();
    hosts.0.insert("homeassistant.example".into(), port);
    let house = Install::new(hosts, Feeds::default()).await;
    let fields: &[(&str, &str)] = &[
        (
            "Home Assistant address",
            "http://homeassistant.example:8123",
        ),
        ("Access token", ""),
    ];
    let weather = Bind {
        capability: "weather",
        capability_label: "Weather",
        provider: "home-assistant/hub",
        fields,
    };
    house
        .bind(&weather, &[("Access token", "not-the-token")])
        .await;
    house
        .settings_say(
            "weather-hub",
            "Not working: Home Assistant turned down the access token",
        )
        .await;
    assert!(
        !send(&house.router, get("/settings", &house.cookie))
            .await
            .body
            .contains("not-the-token"),
        "the token is never shown"
    );
    let d = doc("home-assistant");
    assert!(
        section(&d, "If it doesn't work").contains("Home Assistant turned down the access token")
    );
}

// --- iCal ----------------------------------------------------------------------------------------

/// The private address the test "pastes"; the walkthrough never shows one.
const FEED: &str = "https://calendar.example/private-sample-address/family.ics";

fn ics_day(days: i64) -> String {
    let d = time::OffsetDateTime::now_utc().date() + time::Duration::days(days);
    format!("{:04}{:02}{:02}", d.year(), u8::from(d.month()), d.day())
}

fn family_feed() -> String {
    let event = |uid: &str, day: i64, title: &str| {
        format!(
            "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261201T000000Z\r\nDTSTART:{d}T120000Z\r\nDTEND:{d}T130000Z\r\nSUMMARY:{title}\r\nEND:VEVENT\r\n",
            d = ics_day(day)
        )
    };
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//invented//walkthrough//EN\r\nX-WR-CALNAME:Family\r\n{}{}END:VCALENDAR\r\n",
        event("swim-gala", 1, "Swim gala"),
        event("library", 2, "Library books due"),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn ical_walkthrough() {
    let mut feeds = Feeds::default();
    feeds.0.insert(FEED.into(), family_feed());
    let house = Install::new(Hosts::default(), feeds).await;
    let binds = [Bind {
        capability: "calendar",
        capability_label: "Calendar",
        provider: "ical/feeds",
        fields: &[
            ("Feed addresses", "your calendar's secret iCal address"),
            ("Time zone", "Europe/Berlin"),
            ("Days ahead", "14"),
        ],
    }];
    check_steps("ical", &binds, &["Feed addresses"]);
    house.bind(&binds[0], &[("Feed addresses", FEED)]).await;
    house.shows("ical").await;
    house.settings_say("calendar-feeds", "Working").await;
}

/// The two mistakes the walkthrough warns about get a message that says what to do, and the form
/// keeps what was typed (secrets excepted).
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_form_says_what_to_do_and_keeps_what_was_typed() {
    let house = Install::new(Hosts::default(), Feeds::default()).await;
    let r = send(
        &house.router,
        post(
            "/settings/bind",
            &house.cookie,
            &[
                ("capability", "calendar"),
                ("provider", "ical/feeds"),
                ("editing", ""),
                ("id", "family-calendar"),
                ("label", "Family"),
                (
                    "s_feeds",
                    "webcal://calendar.example/private-sample-address/family.ics",
                ),
                ("s_time_zone", "Europe/Berlin"),
                ("s_days", ""),
            ],
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body.contains("write https:// in place of webcal://"),
        "{}",
        r.body
    );
    assert!(
        !r.body.contains("private-sample-address"),
        "a secret is never sent back"
    );
    assert!(r.body.contains("value=\"family-calendar\""), "{}", r.body);
    assert!(r.body.contains("value=\"Family\""));
    assert!(r.body.contains("value=\"Europe/Berlin\""));
    assert!(
        !r.body.contains("name=\"default\" value=\"1\" checked"),
        "unticked stays unticked"
    );

    let r = send(
        &house.router,
        post(
            "/settings/bind",
            &house.cookie,
            &[
                ("capability", "media_player"),
                ("provider", "music-assistant/server"),
                ("editing", ""),
                ("id", "media-player-server"),
                ("label", "Music Assistant"),
                ("s_address", "music.example:8095"),
                ("s_token", "invented-token"),
                ("default", "1"),
            ],
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body
            .contains("write the whole address, starting with http:// (or https://)"),
        "{}",
        r.body
    );
    assert!(r.body.contains("value=\"music.example:8095\""));
    for name in ["ical", "music-assistant"] {
        let d = doc(name);
        let help = section(&d, "If it doesn't work");
        assert!(
            help.contains("write https:// in place of webcal://")
                || help.contains("write the whole address"),
            "{name}: the walkthrough doesn't quote the form's message"
        );
    }
}

// --- Immich --------------------------------------------------------------------------------------

const IMMICH_KEY: &str = "invented-api-key";
const PHOTO: &[u8] = include_bytes!("fixtures/walkthrough-photo.png");

/// A fake Immich: one album, "Garden", with one invented picture.
async fn fake_immich() -> u16 {
    use axum::extract::Path as UrlPath;
    use axum::http::HeaderMap;
    use axum::routing::get as route;
    fn authed(h: &HeaderMap) -> bool {
        h.get("x-api-key").and_then(|v| v.to_str().ok()) == Some(IMMICH_KEY)
    }
    let app = Router::new()
        .route(
            "/api/albums",
            route(|h: HeaderMap| async move {
                if !authed(&h) {
                    return (StatusCode::UNAUTHORIZED, String::new());
                }
                let albums = json!([
                    { "id": "a-garden", "albumName": "Garden" },
                    { "id": "a-receipts", "albumName": "Receipts" },
                ]);
                (StatusCode::OK, albums.to_string())
            }),
        )
        .route(
            "/api/albums/{id}",
            route(|h: HeaderMap, UrlPath(id): UrlPath<String>| async move {
                if !authed(&h) || id != "a-garden" {
                    return (StatusCode::UNAUTHORIZED, String::new());
                }
                let asset = json!({ "id": "p-hills", "type": "IMAGE",
                    "fileCreatedAt": "2026-09-12T18:40:00.000Z",
                    "exifInfo": { "exifImageWidth": 640, "exifImageHeight": 480,
                                  "description": "Evening over the hills" } });
                (StatusCode::OK, json!({ "assets": [asset] }).to_string())
            }),
        )
        .route("/api/memories", route(|| async { "[]" }))
        .route(
            "/api/assets/{id}/thumbnail",
            route(|h: HeaderMap| async move {
                if !authed(&h) {
                    return (StatusCode::UNAUTHORIZED, Vec::new());
                }
                (StatusCode::OK, PHOTO.to_vec())
            }),
        );
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn immich_walkthrough() {
    let port = fake_immich().await;
    let mut hosts = Hosts::default();
    hosts.0.insert("photos.example".into(), port);
    let house = Install::new(hosts, Feeds::default()).await;
    let binds = [Bind {
        capability: "photos",
        capability_label: "Photos",
        provider: "immich/photos",
        fields: &[
            ("Immich address", "http://photos.example:2283"),
            ("API key", "the API key you created"),
            ("Albums", "Garden"),
            ("Time zone", "Europe/Berlin"),
        ],
    }];
    check_steps("immich", &binds, &["API key"]);
    house.bind(&binds[0], &[("API key", IMMICH_KEY)]).await;
    house.shows("immich").await;
    house.settings_say("photos-photos", "Working").await;
}

// --- Music Assistant -----------------------------------------------------------------------------

fn player(id: &str, name: &str, state: &str, title: &str) -> Value {
    json!({ "player_id": id, "display_name": name, "state": state, "powered": true,
            "available": true, "volume_level": 35,
            "current_media": { "title": title, "artist": "The Invented Trio", "album": "Breakfast Hours" } })
}

const MA_TOKEN: &str = "invented-music-assistant-token";

/// A fake Music Assistant with a kitchen speaker playing and an idle one in the den. It signs in
/// as Music Assistant 2.7 and later do: nothing is answered before `auth` with the right token, a
/// wrong one gets error 23.
async fn fake_music_assistant() -> u16 {
    let (listener, port) = ws_listener().await;
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let send = |v: Value| Message::text(v.to_string());
                let hello = json!({ "server_id": "invented", "server_version": "2.10.0", "schema_version": 65 });
                if ws.send(send(hello)).await.is_err() {
                    return;
                }
                let mut signed_in = false;
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let f: Value = serde_json::from_str(&text).unwrap();
                    let id = f["message_id"].clone();
                    if f["command"] == "auth" || !signed_in {
                        let ok = f["command"] == "auth" && f["args"]["token"] == MA_TOKEN;
                        signed_in |= ok;
                        let answer = if ok {
                            json!({ "message_id": id, "result": { "authenticated": true } })
                        } else if f["command"] == "auth" {
                            json!({ "message_id": id, "error_code": 23, "details": "Invalid or expired token" })
                        } else {
                            json!({ "message_id": id, "error_code": 20, "details": "Authentication required" })
                        };
                        if ws.send(send(answer)).await.is_err() {
                            return;
                        }
                        continue;
                    }
                    let result = match f["command"].as_str() {
                        Some("players/all") => json!([
                            player(
                                "kitchen",
                                "Kitchen speaker",
                                "playing",
                                "Morning Toast Shuffle"
                            ),
                            player("den", "Den", "idle", ""),
                        ]),
                        _ => Value::Null,
                    };
                    if ws
                        .send(send(json!({ "message_id": id, "result": result })))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn music_assistant_walkthrough() {
    let port = fake_music_assistant().await;
    let mut hosts = Hosts::default();
    hosts.0.insert("music.example".into(), port);
    let house = Install::new(hosts, Feeds::default()).await;
    let binds = [Bind {
        capability: "media_player",
        capability_label: "Media player",
        provider: "music-assistant/server",
        fields: &[
            ("Music Assistant address", "http://music.example:8095"),
            ("Access token", "your long-lived access token"),
        ],
    }];
    check_steps("music-assistant", &binds, &["Access token"]);
    house.bind(&binds[0], &[("Access token", MA_TOKEN)]).await;
    house.shows("music-assistant").await;
    house.settings_say("media-player-server", "Working").await;
}

/// A token Music Assistant turns down: Settings says it needs a token and where to make one, in
/// the walkthrough's words, never "isn't working" and never the token; the card says the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_music_assistant_token_says_it_needs_a_token() {
    let port = fake_music_assistant().await;
    let mut hosts = Hosts::default();
    hosts.0.insert("music.example".into(), port);
    let house = Install::new(hosts, Feeds::default()).await;
    let ma = Bind {
        capability: "media_player",
        capability_label: "Media player",
        provider: "music-assistant/server",
        fields: &[
            ("Music Assistant address", "http://music.example:8095"),
            ("Access token", ""),
        ],
    };
    house.bind(&ma, &[("Access token", "not-the-token")]).await;
    house
        .settings_say("media-player-server", "Music Assistant needs a token")
        .await;
    let page = send(&house.router, get("/settings", &house.cookie))
        .await
        .body;
    assert!(page.contains("Settings, then Profile"), "where to make one");
    assert!(!page.contains("not-the-token"), "the token is never shown");
    let line = page
        .split("<li>")
        .find(|l| l.contains("(media-player-server)"))
        .unwrap();
    assert!(!line.contains("isn't working"), "{line}");
    // The kitchen panel's family scene has the now-playing card.
    let scene = house.scene().await;
    assert!(scene.contains("Music Assistant needs a token"), "{scene}");
    assert!(!scene.contains("not-the-token"));
    let d = doc("music-assistant");
    assert!(section(&d, "If it doesn't work").contains("Music Assistant needs a token"));
}

/// A binding needs the token: the form refuses to save one without it.
#[tokio::test(flavor = "multi_thread")]
async fn the_music_assistant_form_needs_the_token() {
    let house = Install::new(Hosts::default(), Feeds::default()).await;
    let r = send(
        &house.router,
        post(
            "/settings/bind",
            &house.cookie,
            &[
                ("capability", "media_player"),
                ("provider", "music-assistant/server"),
                ("editing", ""),
                ("id", "media-player-server"),
                ("label", "Music Assistant"),
                ("s_address", "http://music.example:8095"),
                ("s_token", ""),
                ("default", "1"),
            ],
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(r.body.contains("Access token"), "{}", r.body);
}

// --- when it doesn't work: plain words and a next step, never the address -----------------------

/// A port nothing listens on: bound, then let go.
async fn nothing_listening() -> u16 {
    let (l, port) = ws_listener().await;
    drop(l);
    port
}

/// Accepts connections and never says a word.
async fn silent() -> u16 {
    let (l, port) = ws_listener().await;
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((tcp, _)) = l.accept().await {
            held.push(tcp);
        }
    });
    port
}

/// A web page at every path: some other program, or a proxy's sign-in page.
async fn web_page() -> u16 {
    let (l, port) = ws_listener().await;
    let app = Router::new().fallback(|| async {
        axum::response::Html("<!doctype html><title>Sign in</title><p>Welcome</p>")
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    port
}

/// TLS with a certificate made just now for `name`, signed by itself: no machine trusts it.
async fn self_signed(name: &str) -> u16 {
    let made = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let cert = made.cert.der().clone();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(made.key_pair.serialize_der().into());
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let (l, port) = ws_listener().await;
    tokio::spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let _ = acceptor.accept(tcp).await;
            });
        }
    });
    port
}

impl Install {
    /// Wait until the settings page says `what` for binding `id`, then check it also says what to
    /// do, and that neither line repeats the address's host or a secret.
    async fn says_plainly(&self, id: &str, what: &str, never: &[&str]) {
        let mut status = String::new();
        // A fresh install compiles its component first: that can take a while in a debug build.
        for _ in 0..1200 {
            let page = send(&self.router, get("/settings", &self.cookie))
                .await
                .body;
            let line = page
                .split("<li>")
                .find(|l| l.contains(&format!("({id})")))
                .unwrap_or_default();
            status = line
                .find("Not working:")
                .map(|i| line[i..].split("</li>").next().unwrap_or("").to_string())
                .unwrap_or_else(|| format!("(no status yet) {line}"))
                .replace("&#39;", "'")
                .replace("&quot;", "\"");
            if status.contains(what) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            status.contains(what),
            "{id}: wanted {what:?}, the page says {status:?}"
        );
        assert!(
            status.contains("What to do:"),
            "{id}: no next step: {status}"
        );
        for n in never {
            assert!(
                !status.contains(n),
                "{id}: the status repeats {n:?}: {status}"
            );
        }
    }
}

/// Bind Home Assistant's weather at `address`, with the right token.
async fn bind_home_assistant(hosts: Hosts, address: &str) -> Install {
    let house = Install::new(hosts, Feeds::default()).await;
    let fields: &[(&str, &str)] = &[("Home Assistant address", address), ("Access token", "")];
    let weather = Bind {
        capability: "weather",
        capability_label: "Weather",
        provider: "home-assistant/hub",
        fields,
    };
    house.bind(&weather, &[("Access token", HA_TOKEN)]).await;
    house
}

/// What the doc's troubleshooting section must say, word for word, so the page and the doc agree.
fn doc_says(name: &str, what: &str) {
    let d = doc(name);
    let s = section(&d, "If it doesn't work");
    assert!(
        s.contains(what),
        "docs/integrations/{name}.md doesn't say {what:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn home_assistant_failures_are_said_plainly_with_what_to_do() {
    const HOST: &str = "homeassistant.example";
    let cases: Vec<(u16, &str, &str)> = vec![
        (0, "http", "Den Dash can't find Home Assistant's server"),
        (
            nothing_listening().await,
            "http",
            "Nothing at that address accepted the connection",
        ),
        (
            silent().await,
            "http",
            "Home Assistant didn't answer in time",
        ),
        (
            web_page().await,
            "http",
            "Something answers at that address, but it isn't Home Assistant",
        ),
        (
            self_signed(HOST).await,
            "https",
            "Home Assistant's HTTPS certificate isn't trusted",
        ),
    ];
    for (port, scheme, what) in cases {
        let mut hosts = Hosts::default();
        hosts.0.insert(HOST.into(), port);
        let address = format!("{scheme}://{HOST}:8123");
        let house = bind_home_assistant(hosts, &address).await;
        house
            .says_plainly("weather-hub", what, &[HOST, HA_TOKEN])
            .await;
        doc_says("home-assistant", what);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn immich_failures_are_said_plainly_with_what_to_do() {
    const HOST: &str = "photos.example";
    let real = fake_immich().await;
    let cases: Vec<(u16, &str, &str, &str)> = vec![
        (
            real,
            "http",
            "not-the-key",
            "Immich turned down the API key",
        ),
        (0, "http", IMMICH_KEY, "Den Dash can't find Immich's server"),
        (
            nothing_listening().await,
            "http",
            IMMICH_KEY,
            "Nothing at that address accepted the connection",
        ),
        (
            web_page().await,
            "http",
            IMMICH_KEY,
            "Something answers at that address, but it isn't Immich",
        ),
        (
            self_signed(HOST).await,
            "https",
            IMMICH_KEY,
            "Immich's HTTPS certificate isn't trusted",
        ),
    ];
    for (port, scheme, key, what) in cases {
        let mut hosts = Hosts::default();
        hosts.0.insert(HOST.into(), port);
        let house = Install::new(hosts, Feeds::default()).await;
        let address = format!("{scheme}://{HOST}:2283");
        let fields: &[(&str, &str)] = &[
            ("Immich address", &address),
            ("API key", ""),
            ("Albums", "Garden"),
            ("Time zone", "Europe/Berlin"),
        ];
        let photos = Bind {
            capability: "photos",
            capability_label: "Photos",
            provider: "immich/photos",
            fields,
        };
        house.bind(&photos, &[("API key", key)]).await;
        house
            .says_plainly("photos-photos", what, &[HOST, key])
            .await;
        doc_says("immich", what);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ical_failures_are_said_plainly_with_what_to_do() {
    let page = "https://calendar.example/private-sample-address/page.html";
    let gone = "https://calendar.example/private-sample-address/gone.ics";
    let reset = "https://calendar.example/private-sample-address/reset.ics";
    let nowhere = "https://nowhere.example/private-sample-address/family.ics";
    let feeds = || {
        let mut f = Feeds::default();
        f.0.insert(page.into(), "<!doctype html><title>Family</title>".into());
        f.0.insert(gone.into(), "Not Found".into());
        f.1.insert(gone.into(), 404);
        f.0.insert(reset.into(), "Forbidden".into());
        f.1.insert(reset.into(), 403);
        f.2.insert(nowhere.into(), "its host could not be found".into());
        f
    };
    let cases = [
        (page, "That address answers, but not with a calendar"),
        (gone, "The calendar isn't at that address any more"),
        (reset, "The calendar's server turned the address down"),
        (nowhere, "Den Dash can't find the calendar's server"),
    ];
    for (feed, what) in cases {
        let house = Install::new(Hosts::default(), feeds()).await;
        let fields: &[(&str, &str)] = &[
            ("Feed addresses", ""),
            ("Time zone", "Europe/Berlin"),
            ("Days ahead", "14"),
        ];
        let calendar = Bind {
            capability: "calendar",
            capability_label: "Calendar",
            provider: "ical/feeds",
            fields,
        };
        house.bind(&calendar, &[("Feed addresses", feed)]).await;
        house
            .says_plainly(
                "calendar-feeds",
                what,
                &["private-sample-address", "calendar.example"],
            )
            .await;
        doc_says("ical", what);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_is_refused_on_the_form_without_repeating_it() {
    let house = Install::new(Hosts::default(), Feeds::default()).await;
    let cases = [
        (
            "homeassistant.example:8123",
            "write the whole address, starting with http://",
        ),
        (
            "http://user:invented-pass@homeassistant.example:8123",
            "take the user name and password out",
        ),
        ("http://169.254.169.254:8123", "one Den Dash never contacts"),
    ];
    for (address, want) in cases {
        let r = send(
            &house.router,
            post(
                "/settings/bind",
                &house.cookie,
                &[
                    ("capability", "weather"),
                    ("provider", "home-assistant/hub"),
                    ("editing", ""),
                    ("id", "weather-hub"),
                    ("label", "Home Assistant"),
                    ("s_address", address),
                    ("s_token", HA_TOKEN),
                ],
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{address}");
        let error = r
            .body
            .split("<p class=\"error\">")
            .nth(1)
            .and_then(|e| e.split("</p>").next())
            .unwrap_or_default();
        assert!(error.contains(want), "{address}: {error}");
        assert!(
            !error.contains("invented-pass") && !error.contains("169.254"),
            "{error}"
        );
        assert!(!r.body.contains(HA_TOKEN), "a secret is never sent back");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_integration_that_cant_start_says_so_on_its_card_and_in_settings() {
    let mut feeds = Feeds::default();
    feeds.0.insert(FEED.into(), family_feed());
    let house = Install::with_compiler(Hosts::default(), feeds, Path::new("/bin/false")).await;
    // Before binding, the sample calendar is bound, and works.
    let fields: &[(&str, &str)] = &[
        ("Feed addresses", ""),
        ("Time zone", "Europe/Berlin"),
        ("Days ahead", "14"),
    ];
    let calendar = Bind {
        capability: "calendar",
        capability_label: "Calendar",
        provider: "ical/feeds",
        fields,
    };
    house.bind(&calendar, &[("Feed addresses", FEED)]).await;
    house
        .says_plainly(
            "calendar-feeds",
            "Could not start this integration: this machine refused to run its code.",
            &["private-sample-address", "/bin/false", "components"],
        )
        .await;

    // The card says the same, and where to look: never that nothing is connected.
    let want =
        "Could not start this integration: this machine refused to run its code. See Settings.";
    let mut scene = String::new();
    for _ in 0..200 {
        scene = house.scene().await;
        if scene.contains(&json_text(want)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(scene.contains(&json_text(want)), "{scene}");
    assert!(!scene.contains("No calendar is connected"), "{scene}");
    assert!(!scene.contains("/bin/false") && !scene.contains("private-sample-address"));
}
