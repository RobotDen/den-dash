//! An optional network allowlist for screens (`--display-networks`): when it is set, the routes a
//! screen uses (a display's page, where a new screen shows its pairing code; the display API; and
//! the pictures it shows) answer only connections from those networks, and from this machine. Off
//! by default: then nothing here changes anything.
//!
//! - **What is checked** is the connection's own address, never a header: `X-Forwarded-For` and the
//!   like are ignored. Behind a reverse proxy every request comes from the proxy, so it can't tell
//!   screens apart: a proxy on this machine is loopback and always allowed. Limit screens at the
//!   proxy (docs/reverse-proxy.md).
//! - **Who it holds:** screens and pairing, and anyone else who isn't the signed-in admin or an agent
//!   with a valid token. The admin's preview and agents (each already authenticated) aren't held to
//!   it. A paired screen's cookie is held on every route, not only a screen's: taken off the house
//!   network, it reads nothing (not `/api/v0/people`, say).
//! - **A request with no address** (it didn't come through the listener) is refused while the list
//!   is set: it can't be shown to be on an allowed network.

use crate::web::AppState;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

/// One network: an address and how many leading bits of it must match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Net {
    addr: IpAddr,
    prefix: u8,
}

impl Net {
    /// `192.0.2.0/24`, `2001:db8::/32`, or a single address (all its bits).
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        let (a, p) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = a
            .parse()
            .map_err(|_| format!("{s:?}: not an address or network like 192.0.2.0/24"))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match p {
            None => max,
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|n| *n <= max)
                .ok_or_else(|| format!("{s:?}: the prefix is 0 to {max}"))?,
        };
        // An IPv4 network written as IPv6 (::ffff:192.0.2.0/120) is that IPv4 network, as peers are.
        if let (IpAddr::V6(_), v4 @ IpAddr::V4(_)) = (addr, addr.to_canonical()) {
            if prefix < 96 {
                return Err(format!(
                    "{s:?}: write an IPv4 network as IPv4, like 192.0.2.0/24"
                ));
            }
            return Ok(Self {
                addr: v4,
                prefix: prefix - 96,
            });
        }
        Ok(Self { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(n), IpAddr::V4(a)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(n) & mask == u32::from(a) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(n) & mask == u128::from(a) & mask
            }
            _ => false,
        }
    }
}

/// The networks screens may connect from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Networks(Vec<Net>);

impl Networks {
    /// A comma-separated list, as `--display-networks` takes it. Empty is an error: leave the
    /// option out to turn the allowlist off.
    pub fn parse(s: &str) -> Result<Self, String> {
        let nets = s
            .split(',')
            .filter(|p| !p.trim().is_empty())
            .map(Net::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if nets.is_empty() {
            return Err("name at least one network, like 192.0.2.0/24".into());
        }
        Ok(Self(nets))
    }

    /// Whether a connection from `ip` may reach a screen's routes: one of the networks, or this
    /// machine itself (a kiosk on the Den Dash machine).
    pub fn allows(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        ip.is_loopback() || self.0.iter().any(|n| n.contains(ip))
    }
}

/// Whether `path` is one a screen uses: a display's page (and its pairing), the display API, the
/// pictures it shows.
fn screens_path(path: &str) -> bool {
    path.starts_with("/d/")
        || path == "/api/v0/displays"
        || path.starts_with("/api/v0/displays/")
        || path.starts_with("/media/")
}

/// The guard, on every route: when the allowlist is set, a connection from outside it gets 403, with
/// nothing about the display, on a screen's routes, and on any route when it shows a paired screen's
/// cookie.
pub async fn guard(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    use crate::api_caller::{Caller, caller, presents_bearer};
    let Some(nets) = st.display_networks() else {
        return next.run(req).await;
    };
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    if peer.is_some_and(|ip| nets.allows(ip)) {
        return next.run(req).await;
    }
    let held = screens_path(req.uri().path());
    // Elsewhere only a paired screen's cookie is held. A bearer makes the request an agent's, whatever
    // cookie comes with it (as in `caller`), and the route checks its token itself.
    if !held
        && (presents_bearer(req.headers())
            || crate::display_web::device_token(req.headers()).is_none())
    {
        return next.run(req).await;
    }
    // The admin's preview and agents are already authenticated; a paired screen, a new screen
    // pairing and a stranger are held to the networks.
    match caller(&st, req.headers()) {
        Ok(Some(Caller::Admin | Caller::Agent(_))) => next.run(req).await,
        // Off a screen's route, a cookie that pairs nothing is nobody's: the route answers that.
        Ok(None) if !held => next.run(req).await,
        _ => {
            tracing::info!("a screen's route refused: not from an allowed network");
            (
                StatusCode::FORBIDDEN,
                "Den Dash shows displays only to screens on its allowed networks.\n",
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_match_their_addresses_only() {
        let n = Networks::parse("192.0.2.0/24, 2001:db8::/32,198.51.100.7").unwrap();
        for ok in [
            "192.0.2.1",
            "192.0.2.255",
            "2001:db8::1",
            "198.51.100.7",
            "127.0.0.1",
            "::1",
        ] {
            assert!(n.allows(ok.parse().unwrap()), "{ok}");
        }
        // An IPv4 address as IPv6 (a dual-stack listener) is the same address.
        assert!(n.allows("::ffff:192.0.2.9".parse().unwrap()));
        for no in [
            "192.0.3.1",
            "198.51.100.8",
            "2001:db9::1",
            "203.0.113.5",
            "::ffff:203.0.113.5",
        ] {
            assert!(!n.allows(no.parse().unwrap()), "{no}");
        }
        assert!(
            Networks::parse("0.0.0.0/0")
                .unwrap()
                .allows("203.0.113.5".parse().unwrap())
        );
        // An IPv4 network written as IPv6 is the IPv4 network.
        let m = Networks::parse("::ffff:192.0.2.0/120,::ffff:198.51.100.7").unwrap();
        assert_eq!(m, Networks::parse("192.0.2.0/24,198.51.100.7").unwrap());
        assert!(m.allows("192.0.2.9".parse().unwrap()));
        assert!(m.allows("::ffff:192.0.2.9".parse().unwrap()));
        assert!(!m.allows("192.0.3.9".parse().unwrap()));
    }

    #[test]
    fn a_bad_list_is_refused_not_ignored() {
        for bad in [
            "",
            " , ",
            "192.0.2.0/33",
            "2001:db8::/129",
            "den.example",
            "192.0.2.0/x",
            "192.0.2",
            "::ffff:0.0.0.0/95",
        ] {
            assert!(Networks::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_a_screen_s_routes_are_held() {
        for p in [
            "/d/kitchen",
            "/d/kitchen/attach",
            "/api/v0/displays",
            "/api/v0/displays/k/scenes/s",
            "/media/b/1",
        ] {
            assert!(screens_path(p), "{p}");
        }
        for p in [
            "/",
            "/admin",
            "/settings",
            "/mcp",
            "/healthz",
            "/theme.css",
            "/api/v0/displaysx",
            "/ui/app.js",
        ] {
            assert!(!screens_path(p), "{p}");
        }
    }
}
