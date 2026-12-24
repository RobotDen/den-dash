//! Album covers and other pictures from a service on the house network, for the display. The
//! display never loads them from the service itself: the host fetches them through the bound
//! [`LocalEndpoint`] (so only that address is reached, with the host's own token) and serves them
//! from the portal. Only raster images are passed on, recognised by their bytes, not by what the
//! service claims: PNG, JPEG, GIF and WebP. SVG and everything else are refused, because a
//! picture served from the portal's own origin must not be able to carry script.

use crate::egress::{LocalEndpoint, Refused, Resolve};
use hyper::body::Bytes;
use std::sync::Arc;

/// The largest picture passed on.
pub const MAX_ART: usize = 2 * 1024 * 1024;
/// The largest picture passed on when a person zooms into an enlarged one.
pub const MAX_LARGE_ART: usize = 12 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Art {
    /// The media type, from the bytes.
    pub mime: &'static str,
    pub bytes: Bytes,
}

#[derive(Debug, PartialEq)]
pub enum ArtError {
    Refused(Refused),
    /// The service answered with a status other than 200.
    Status(u16),
    /// The answer isn't a PNG, JPEG, GIF or WebP image.
    NotAnImage,
}

impl std::fmt::Display for ArtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArtError::Refused(r) => r.fmt(f),
            ArtError::Status(s) => write!(f, "the service answered {s}"),
            ArtError::NotAnImage => write!(f, "not a PNG, JPEG, GIF or WebP image"),
        }
    }
}

/// Fetch the picture at `url`, which the service handed out and which must be on the bound
/// address, with the headers the host adds for that service.
pub async fn fetch(
    endpoint: &LocalEndpoint,
    resolver: Arc<dyn Resolve>,
    url: &str,
    headers: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
) -> Result<Art, ArtError> {
    fetch_up_to(endpoint, resolver, url, headers, MAX_ART).await
}

/// [`fetch`], for a picture of at most `max` bytes.
pub async fn fetch_up_to(
    endpoint: &LocalEndpoint,
    resolver: Arc<dyn Resolve>,
    url: &str,
    headers: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
    max: usize,
) -> Result<Art, ArtError> {
    let res = endpoint
        .get_url(resolver, url, headers, max)
        .await
        .map_err(ArtError::Refused)?;
    if res.status != 200 {
        return Err(ArtError::Status(res.status));
    }
    let mime = sniff(&res.body).ok_or(ArtError::NotAnImage)?;
    Ok(Art {
        mime,
        bytes: res.body,
    })
}

/// The media type of a raster image, from its first bytes.
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::get;
    use std::net::{Ipv4Addr, SocketAddr};

    struct Here;
    impl Resolve for Here {
        fn resolve(&self, _: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
            Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))])
        }
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-invented-picture";

    async fn server() -> u16 {
        let app = Router::new()
            .route("/imageproxy", get(|| async { PNG }))
            .route(
                "/svg",
                get(|| async {
                    "<svg xmlns='http://www.w3.org/2000/svg'><script>x</script></svg>"
                }),
            )
            .route(
                "/missing",
                get(|| async { (axum::http::StatusCode::NOT_FOUND, "no") }),
            )
            .route("/huge", get(|| async { vec![0xffu8; MAX_ART + 10] }));
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        port
    }

    #[test]
    fn only_raster_images_are_recognised() {
        assert_eq!(sniff(PNG), Some("image/png"));
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        for not in [&b"<svg"[..], b"<?xml", b"<html>", b"", b"RIFF\0\0\0\0WAVE"] {
            assert_eq!(sniff(not), None);
        }
    }

    #[tokio::test]
    async fn a_cover_is_fetched_through_the_bound_address_only() {
        let port = server().await;
        let ep = LocalEndpoint::parse(&format!("http://music.example:{port}")).unwrap();
        let r: Arc<dyn Resolve> = Arc::new(Here);
        let art = fetch(
            &ep,
            r.clone(),
            &format!("http://music.example:{port}/imageproxy?path=a"),
            &[],
        )
        .await
        .unwrap();
        assert_eq!((art.mime, &art.bytes[..]), ("image/png", PNG));

        for (url, want) in [
            (format!("http://elsewhere.example:{port}/imageproxy"), "off"),
            (
                format!("http://music.example:{}/imageproxy", port + 1),
                "off",
            ),
            (format!("http://music.example:{port}/svg"), "image"),
            (format!("http://music.example:{port}/missing"), "404"),
            (format!("http://music.example:{port}/huge"), "cap"),
        ] {
            let e = fetch(&ep, r.clone(), &url, &[]).await.unwrap_err();
            let ok = match want {
                "off" => matches!(e, ArtError::Refused(Refused::OffEndpoint(_))),
                "image" => e == ArtError::NotAnImage,
                "404" => e == ArtError::Status(404),
                _ => e == ArtError::Refused(Refused::BodyTooLarge),
            };
            assert!(ok, "{url}: {e:?}");
        }
    }
}
