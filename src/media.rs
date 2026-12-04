//! Pictures from a service on the house network, served by the portal: GET /media/<binding>/<id>.
//!
//! A component integration that declares \`media\` lists pictures by id; the host fetches one only
//! when a display asks for it, under the admin-bound address (\`local_url\`), with the host's own
//! token, and passes on only raster images recognised by their bytes (\`crate::art\`). The display
//! never loads anything from the service itself, so its Content-Security-Policy stays \`img-src
//! 'self'\`, and a picture can't carry script.
//!
//! Only ids the binding's cached data currently lists are served, so a display can't use the
//! route to fetch arbitrary assets from the service. And only to whoever may see the binding: the
//! signed-in admin, or a paired screen whose display's audience may see it
//! ([`crate::display_web::request_may_see`]). Anyone else gets the same 404 as for an unknown
//! picture, before anything is fetched.

use crate::art::{self, ArtError};
use crate::capability::Data;
use crate::egress::LocalEndpoint;
use crate::integration_host::header_pairs;
use crate::pack::integration::media_id_ok;
use crate::web::{AppError, AppState};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) async fn media(
    State(st): State<Arc<AppState>>,
    Path((binding, id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let not_found = || Ok((StatusCode::NOT_FOUND, "no such picture\n").into_response());
    if !media_id_ok(&id) || !crate::capability::provider::is_binding_id(&binding) {
        return not_found();
    }
    let Some(b) = st.store.binding(&binding)? else {
        return not_found();
    };
    if !crate::display_web::request_may_see(&st, &headers, &b)? {
        return not_found();
    }
    let reg = st.registry()?;
    let Some(entry) = reg.integration(&b.provider).map(|i| i.entry.clone()) else {
        return not_found();
    };
    let Some(media) = entry.media.as_ref() else {
        return not_found();
    };
    let listed = st
        .integrations
        .read(&b)
        .and_then(|r| r.data)
        .is_some_and(|d| matches!(d, Data::Photos(p) if p.photos.iter().any(|x| x.id == id)));
    if !listed {
        return not_found();
    }
    let size = match q.get("size") {
        Some(s) if media.sizes.contains(s) => s.clone(),
        Some(_) => return Ok((StatusCode::BAD_REQUEST, "unknown size\n").into_response()),
        None => media.sizes.first().cloned().unwrap_or_default(),
    };
    let path = media
        .path
        .replacen("{id}", &id, 1)
        .replacen("{size}", &size, 1);
    let address = b
        .settings
        .get(&media.setting)
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let fetched =
        match LocalEndpoint::parse(address).and_then(|ep| ep.http_url(&path).map(|u| (ep, u))) {
            Ok((ep, url)) => {
                let headers = header_pairs(&crate::integration_host::auth_headers_for(&entry, &b));
                art::fetch(&ep, st.integrations.resolver(), &url, &headers).await
            }
            Err(e) => Err(ArtError::Refused(e)),
        };
    match fetched {
        Ok(a) => Ok((
            [
                (header::CONTENT_TYPE, a.mime),
                (header::CACHE_CONTROL, "private, max-age=3600"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
            ],
            a.bytes,
        )
            .into_response()),
        Err(e) => {
            // The detail goes to the log only; it never names the address or the token.
            tracing::warn!("binding {}: picture {id}: {}", b.id, short(&e));
            Ok((
                StatusCode::BAD_GATEWAY,
                "the picture could not be fetched\n",
            )
                .into_response())
        }
    }
}

fn short(e: &ArtError) -> &'static str {
    match e {
        ArtError::Refused(_) => "the service could not be reached",
        ArtError::Status(_) => "the service did not return it",
        ArtError::NotAnImage => "the answer is not a PNG, JPEG, GIF or WebP image",
    }
}
