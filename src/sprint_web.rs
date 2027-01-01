//! Settings → Sprint (D54, ADR 0007): what the house does in a clean-up sprint. An adult picks the
//! speakers it is announced on, the music, and the light scenes, from what the bound services have
//! now. Every change is a same-origin form `POST` behind the admin session.

use crate::capability::model::{Found, FoundKind, is_item_id};
use crate::capability::{Binding, Capability, Data};
use crate::intent::{self, Actor, Outcome, Request};
use crate::pack::Registry;
use crate::settings::admin;
use crate::store::StoreError;
use crate::store::sprints::{House, Target};
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use std::fmt::Write as _;
use std::sync::Arc;

const ACTOR: &str = "admin";
const PAGE: &str = "/settings/sprint";

type Fields = Vec<(String, String)>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(sprint_page).post(save))
        .route("/settings/sprint/try", post(try_speakers))
        .route("/settings/sprint/search", post(search))
}

/// What can be picked now.
#[derive(Default)]
struct Offered {
    speakers: Vec<Target>,
    players: Vec<Target>,
    items: Vec<Target>,
    scenes: Vec<Target>,
    /// The media players' bindings that can search their service (D65), each with whether several
    /// are bound (so what they find is labelled with the binding).
    searchable: Vec<(Binding, bool)>,
}

/// The longest search.
const MAX_QUERY: usize = 200;

/// Each bound service that carries out what a sprint asks of it, and what it has now.
fn offered(st: &AppState, reg: &Registry) -> Result<Offered, StoreError> {
    let mut out = Offered::default();
    let bindings = st.store.bindings()?;
    let several = |c: Capability| bindings.iter().filter(|b| b.capability == c).count() > 1;
    for b in &bindings {
        let intent = match b.capability {
            Capability::Voice => "voice.announce",
            Capability::MediaPlayer => "media_player.play_item",
            Capability::Lights => "lights.activate_scene",
            _ => continue,
        };
        let connection = reg
            .integration(&b.provider)
            .and_then(|i| i.entry.connection.as_ref());
        let acts = connection.is_some_and(|c| c.on_act.contains_key(intent));
        let searches = connection.is_some_and(|c| c.on_act.contains_key("media_player.search"));
        let data = st.integrations.read(b).and_then(|r| r.data);
        let (true, Some(data)) = (acts, data) else {
            continue;
        };
        let from = several(b.capability).then_some(b);
        match data {
            Data::Voice(v) => {
                let all = v.satellites.into_iter().map(|s| (s.id, s.name));
                out.speakers.extend(all.map(|x| target(b, from, x)));
            }
            Data::MediaPlayer(m) => {
                let all = m.players.into_iter().map(|p| (p.id, p.name));
                out.players.extend(all.map(|x| target(b, from, x)));
                let all = m.library.into_iter().map(|i| {
                    let name = match i.by {
                        Some(by) => format!("{} ({by})", i.name),
                        None => i.name,
                    };
                    (i.id, name)
                });
                out.items.extend(all.map(|x| target(b, from, x)));
                if searches {
                    out.searchable.push((b.clone(), from.is_some()));
                }
            }
            Data::Lights(l) => {
                let all = l.scenes.into_iter().map(|s| (s.id, s.name));
                out.scenes.extend(all.map(|x| target(b, from, x)));
            }
            _ => {}
        }
    }
    Ok(out)
}

/// `(id, name)` of binding `b`; with its label where several are bound for the same thing.
fn target(b: &Binding, from: Option<&Binding>, (id, name): (String, String)) -> Target {
    Target {
        binding: b.id.clone(),
        id,
        name: match from {
            Some(b) => format!("{}: {name}", b.label),
            None => name,
        },
    }
}

fn same(a: &Target, b: &Target) -> bool {
    a.binding == b.binding && a.id == b.id
}

fn value(t: &Target) -> String {
    format!("{}|{}", t.binding, t.id)
}

/// `offered`, and what is chosen already but isn't there now (its service doesn't answer, say), so
/// saving the page doesn't drop it.
fn with_chosen<'a>(
    offered: &'a [Target],
    chosen: impl Iterator<Item = &'a Target>,
) -> Vec<(&'a Target, bool)> {
    let mut out: Vec<(&Target, bool)> = offered.iter().map(|t| (t, true)).collect();
    for c in chosen {
        if !offered.iter().any(|t| same(t, c)) {
            out.push((c, false));
        }
    }
    out
}

fn select(name: &str, none: &str, offered: &[Target], chosen: Option<&Target>) -> String {
    let mut s = format!(
        "<select name=\"{name}\"><option value=\"\">{}</option>",
        esc(none)
    );
    for (t, here) in with_chosen(offered, chosen.into_iter()) {
        let _ = write!(
            s,
            "<option value=\"{}\"{}>{}{}</option>",
            esc(&value(t)),
            if chosen.is_some_and(|c| same(c, t)) {
                " selected"
            } else {
                ""
            },
            esc(&t.name),
            if here { "" } else { " (not there now)" }
        );
    }
    s.push_str("</select>");
    s
}

/// A search's result as a choice: its binding, its id, and a name that says what it is.
fn found_target(b: &Binding, labelled: bool, f: crate::capability::model::FoundItem) -> Target {
    let kind = match f.kind {
        FoundKind::Artist => "artist",
        FoundKind::Album => "album",
        FoundKind::Track => "track",
        FoundKind::Playlist => "playlist",
        FoundKind::Radio => "radio",
    };
    let name = match f.by {
        Some(by) => format!("{} ({kind}, {})", plain(&f.name), plain(&by)),
        None => format!("{} ({kind})", plain(&f.name)),
    };
    target(b, labelled.then_some(b), (f.id, name))
}

/// A name as a service gave it, without control characters or the invisible ones that turn text
/// around (bidi marks, embeddings, overrides and isolates), which could make one item look like
/// another on the page.
fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// What a search found, as the page carries it to Save: the choice as JSON, so an id or a name with
/// any character in it comes back whole.
fn found_value(t: &Target) -> String {
    serde_json::to_string(t).unwrap_or_default()
}

/// One `found` field back: only for a binding that searches, an item id (never an address), and a
/// name of 1 to 500 characters, made [`plain`]. Anything else is dropped, so picking it is refused.
fn found_field(v: &str, have: &Offered) -> Option<Target> {
    let t: Target = serde_json::from_str(v).ok()?;
    let name = plain(&t.name);
    let ok = have.searchable.iter().any(|(b, _)| b.id == t.binding)
        && is_item_id(&t.id)
        && !name.is_empty()
        && name.chars().count() <= 500;
    ok.then_some(Target { name, ..t })
}

/// The page: with `shown`, what the form had (a search keeps what was picked but not saved yet),
/// else what is saved; `found` is what a search found for `query`.
fn render(
    st: &AppState,
    shown: Option<&House>,
    found: &[Target],
    query: &str,
    message: Option<(&str, &str)>,
) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let have = offered(st, &reg)?;
    let house = match shown {
        Some(h) => h.clone(),
        None => st.store.sprint_house()?,
    };
    let mut body = String::from(
        "<h1>Clean-up sprint</h1><p><a href=\"/settings\">Settings</a></p>\
         <p class=\"muted\">What the house does when someone starts a clean-up sprint. Nothing, until you \
         pick something here. It is held to what whoever starts the sprint may do: a guest's screen \
         that may not switch lights doesn't switch them this way either.</p>",
    );
    if let Some((class, m)) = message {
        let _ = write!(body, "<p class=\"{class}\">{}</p>", esc(m));
    }
    let _ = write!(
        body,
        "<form method=\"post\" action=\"{PAGE}\"><h2>Say it out loud</h2>"
    );
    let speakers = with_chosen(&have.speakers, house.speakers.iter());
    if speakers.is_empty() {
        body.push_str(
            "<p class=\"muted\">No speakers to say it on: bind Home Assistant for Voice satellites on \
             Settings, and its satellites show here.</p>",
        );
    } else {
        body.push_str(
            "<p class=\"muted\">The start, five minutes left, one minute left, and the end.</p><p>",
        );
        for (t, here) in &speakers {
            let _ = write!(
                body,
                "<label><input type=\"checkbox\" name=\"speaker\" value=\"{}\"{}> {}{}</label><br>",
                esc(&value(t)),
                if house.speakers.iter().any(|c| same(c, t)) {
                    " checked"
                } else {
                    ""
                },
                esc(&t.name),
                if *here { "" } else { " (not there now)" }
            );
        }
        body.push_str("</p>");
    }
    body.push_str("<h2>Music</h2>");
    if have.players.is_empty() && house.player.is_none() {
        body.push_str(
            "<p class=\"muted\">No players: bind Music Assistant for Media player on Settings, and its \
             players and playlists show here.</p>",
        );
    } else {
        if !have.searchable.is_empty() {
            let _ = write!(
                body,
                "<p><label>Search <input name=\"q\" value=\"{}\" maxlength=\"{MAX_QUERY}\"></label> \
                 <button formaction=\"{PAGE}/search\">Search</button></p><p class=\"muted\">What it \
                 finds joins the list under Play, beside the library.</p>",
                esc(query)
            );
        }
        for t in found {
            let _ = write!(
                body,
                "<input type=\"hidden\" name=\"found\" value=\"{}\">",
                esc(&found_value(t))
            );
        }
        let items: Vec<Target> = found.iter().chain(&have.items).cloned().collect();
        let _ = write!(
            body,
            "<p><label>Play {}</label> <label>on {}</label></p><p class=\"muted\">It takes the place of \
             what plays there, at the volume the player has, and pauses at the end.</p>",
            select("item", "nothing", &items, house.item.as_ref()),
            select("player", "no player", &have.players, house.player.as_ref()),
        );
    }
    body.push_str("<h2>Lights</h2>");
    if have.scenes.is_empty() && house.start_scene.is_none() && house.end_scene.is_none() {
        body.push_str(
            "<p class=\"muted\">No scenes: bind Home Assistant for Lights and scenes on Settings, and \
             its scenes show here.</p>",
        );
    } else {
        let _ = write!(
            body,
            "<p><label>Scene at the start {}</label></p><p><label>Scene at the end {}</label></p>\
             <p class=\"muted\">The lights stay as the scene leaves them: pick one for the end to change \
             them back.</p>",
            select(
                "start_scene",
                "leave the lights",
                &have.scenes,
                house.start_scene.as_ref()
            ),
            select(
                "end_scene",
                "leave the lights",
                &have.scenes,
                house.end_scene.as_ref()
            ),
        );
    }
    body.push_str("<p><button type=\"submit\">Save</button></p></form>");
    if !house.speakers.is_empty() {
        let _ = write!(
            body,
            "<form method=\"post\" action=\"{PAGE}/try\"><button>Say something on the saved speakers \
             now</button></form>"
        );
    }
    Ok(page(&reg, "Clean-up sprint", &body))
}

async fn sprint_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None, &[], "", None)?).into_response())
}

/// What a search found, as the form carried it back (checked: [`found_field`]).
fn found_fields(f: &Fields, have: &Offered) -> Vec<Target> {
    f.iter()
        .filter(|(n, _)| n == "found")
        .filter_map(|(_, v)| found_field(v, have))
        .collect()
}

/// The form's choices, each one offered now, found by a search on the page, or chosen already, and
/// music only as a pair of what to play and a player on the same service.
fn read(f: &Fields, have: &Offered, was: &House) -> Result<House, &'static str> {
    let h = choices(f, have, was)?;
    match (&h.player, &h.item) {
        (Some(p), Some(i)) if p.binding != i.binding => {
            Err("that player can't play that: pick both from the same service")
        }
        (Some(_), None) | (None, Some(_)) => Err("music needs both what to play and a player"),
        _ => Ok(h),
    }
}

/// The form's choices as [`read`] checks each one, whether or not they go together yet: what a
/// search shows while music is half picked.
fn choices(f: &Fields, have: &Offered, was: &House) -> Result<House, &'static str> {
    let found = found_fields(f, have);
    let items: Vec<Target> = have.items.iter().chain(&found).cloned().collect();
    let pick = |v: &str, from: &[Target], old: &[Target]| {
        from.iter()
            .chain(old)
            .find(|t| value(t) == v)
            .cloned()
            .ok_or("that isn't there any more: pick again")
    };
    let one = |k: &str, from: &[Target], old: &Option<Target>| match f
        .iter()
        .find(|(n, _)| n == k)
        .map(|(_, v)| v.as_str())
    {
        None | Some("") => Ok(None),
        Some(v) => pick(v, from, old.as_slice()).map(Some),
    };
    let mut speakers: Vec<Target> = Vec::new();
    for (_, v) in f.iter().filter(|(n, _)| n == "speaker") {
        let t = pick(v, &have.speakers, &was.speakers)?;
        if !speakers.iter().any(|s| same(s, &t)) {
            speakers.push(t);
        }
    }
    Ok(House {
        speakers,
        player: one("player", &have.players, &was.player)?,
        item: one("item", &items, &was.item)?,
        start_scene: one("start_scene", &have.scenes, &was.start_scene)?,
        end_scene: one("end_scene", &have.scenes, &was.end_scene)?,
    })
}

async fn save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<Fields>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let have = offered(&st, st.registry()?.as_ref())?;
    match read(&f, &have, &st.store.sprint_house()?) {
        Ok(h) => {
            st.store.set_sprint_house(&h, ACTOR)?;
            Ok(Redirect::to(PAGE).into_response())
        }
        Err(m) => Ok((
            StatusCode::BAD_REQUEST,
            Html(render(
                &st,
                None,
                &found_fields(&f, &have),
                "",
                Some(("error", m)),
            )?),
        )
            .into_response()),
    }
}

/// Search the media players' services (D65) as the admin, and show the page with what they found
/// in the list of what to play. Nothing is saved: the form's other choices stay as they were typed.
async fn search(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<Fields>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let have = offered(&st, &reg)?;
    let shown = choices(&f, &have, &st.store.sprint_house()?).ok();
    let query = f
        .iter()
        .find(|(n, _)| n == "q")
        .map(|(_, v)| v.trim().to_string())
        .unwrap_or_default();
    let page = |found: &[Target], m: (&str, &str)| {
        render(&st, shown.as_ref(), found, &query, Some(m)).map(|h| Html(h).into_response())
    };
    if query.is_empty() || query.chars().count() > MAX_QUERY {
        let m = format!("Type what to search for, up to {MAX_QUERY} characters.");
        return Ok(page(&[], ("error", &m))?);
    }
    let mut found = Vec::new();
    let mut failed = Vec::new();
    for (b, labelled) in &have.searchable {
        let r = Request {
            actor: &Actor::Admin,
            intent: "media_player.search",
            binding: Some(&b.id),
            params: serde_json::json!({ "query": query })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        let why = match intent::request_on(&st.store, &reg, st.executor.as_ref(), r, None)? {
            Outcome::Executed { result } => match serde_json::from_value::<Found>(result) {
                Ok(f) => {
                    found.extend(f.items.into_iter().map(|i| found_target(b, *labelled, i)));
                    continue;
                }
                Err(_) => "its answer couldn't be read".to_string(),
            },
            Outcome::Denied { reason } => reason,
            Outcome::Failed { error } => error,
            Outcome::Proposed { .. } => "it waits for an adult to confirm it".into(),
        };
        failed.push(format!("{}: {why}", b.label));
    }
    let said;
    let m = if !failed.is_empty() {
        said = format!("The search didn't work. {}", failed.join("; "));
        ("error", said.as_str())
    } else if found.is_empty() {
        ("muted", "The search found nothing for that.")
    } else {
        said = format!("Found {}: pick one under Play, then Save.", found.len());
        ("muted", said.as_str())
    };
    Ok(page(&found, m)?)
}

/// Say one fixed sentence on the saved speakers.
async fn try_speakers(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let mut failed = Vec::new();
    for t in &st.store.sprint_house()?.speakers {
        let said =
            crate::sprint::say(&st.store, &reg, st.executor.as_ref(), t, crate::sprint::TRY)?;
        if let Err(why) = said {
            failed.push(format!("{}: {why}", t.name));
        }
    }
    let html = if failed.is_empty() {
        render(&st, None, &[], "", Some(("muted", "Sent to the speakers.")))?
    } else {
        render(&st, None, &[], "", Some(("error", &failed.join("; "))))?
    };
    Ok(Html(html).into_response())
}
