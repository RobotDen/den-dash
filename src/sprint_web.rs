//! Settings → Sprint (D54, ADR 0007): what the house does in a clean-up sprint. An adult picks the
//! speakers it is announced on, the music, and the light scenes, from what the bound services have
//! now. Every change is a same-origin form `POST` behind the admin session.

use crate::capability::{Binding, Capability, Data};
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
}

/// What can be picked now.
#[derive(Default)]
struct Offered {
    speakers: Vec<Target>,
    players: Vec<Target>,
    items: Vec<Target>,
    scenes: Vec<Target>,
}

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
        let acts = reg
            .integration(&b.provider)
            .and_then(|i| i.entry.connection.as_ref())
            .is_some_and(|c| c.on_act.contains_key(intent));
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

fn render(st: &AppState, message: Option<(&str, &str)>) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let have = offered(st, &reg)?;
    let house = st.store.sprint_house()?;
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
        let _ = write!(
            body,
            "<p><label>Play {}</label> <label>on {}</label></p><p class=\"muted\">It takes the place of \
             what plays there, at the volume the player has, and pauses at the end.</p>",
            select("item", "nothing", &have.items, house.item.as_ref()),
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
    Ok(Html(render(&st, None)?).into_response())
}

/// The form's choices, each one offered now or chosen already.
fn read(f: &Fields, have: &Offered, was: &House) -> Result<House, &'static str> {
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
    let h = House {
        speakers,
        player: one("player", &have.players, &was.player)?,
        item: one("item", &have.items, &was.item)?,
        start_scene: one("start_scene", &have.scenes, &was.start_scene)?,
        end_scene: one("end_scene", &have.scenes, &was.end_scene)?,
    };
    match (&h.player, &h.item) {
        (Some(p), Some(i)) if p.binding != i.binding => {
            Err("that player can't play that: pick both from the same service")
        }
        (Some(_), None) | (None, Some(_)) => Err("music needs both what to play and a player"),
        _ => Ok(h),
    }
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
            Html(render(&st, Some(("error", m)))?),
        )
            .into_response()),
    }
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
        render(&st, Some(("muted", "Sent to the speakers.")))?
    } else {
        render(&st, Some(("error", &failed.join("; "))))?
    };
    Ok(Html(html).into_response())
}
