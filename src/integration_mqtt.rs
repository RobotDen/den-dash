//! The host-owned MQTT subscription for component integrations: read-only.
//!
//! A broker on the house network is reached like every other house service: through the
//! admin-bound address ([`crate::egress::LocalEndpoint`], `mqtt://` or `mqtts://`), resolved and
//! checked before every connection, with the broker's certificate verified for `mqtts`. The
//! [`Dial`] the integration host supplies does that; this module never resolves or connects by
//! itself, which is why it speaks MQTT 3.1.1 here with only `rumqttc`'s packet codec and not its
//! client.
//!
//! - **Subscribe only.** The host signs in (user name and password from secret settings, never
//!   shown to the component), subscribes to the admin's allow-listed topic filters at QoS 0, and
//!   passes each message on. There is no way to publish: frames a component returns are dropped.
//! - **Topics are the admin's.** Filters are checked ([`filters`]): at most [`MAX_FILTERS`], plain
//!   text, `+` only as a whole level, `#` only as the last level, at least one named level (so no
//!   `#`, `+/#` or `+`: nothing that is the whole broker in disguise), nothing starting with `$`.
//!   Every message's topic is checked again against them, whatever the broker sends.
//! - **Bounded.** A message larger than its `max_payload` ends the connection. Keep-alive pings;
//!   silence for too long, or a refused sign-in, drops the link, and it is dialled again with
//!   backoff.
//!
//! The component hears [`Event::Open`], [`Event::Message`] with `{"topic", "payload"}` (the
//! payload as text), and [`Event::Closed`]. Retained messages the broker sends before it confirms
//! the subscription can arrive before `Open`.

use crate::integration_socket::{Backoff, BoxStream, Dial, Event, Handler, Reply, Timing};
use bytes::BytesMut;
use rumqttc::mqttbytes::v4::{
    ConnAck, Connect, Packet, PubAck, Subscribe, SubscribeFilter, SubscribeReasonCode,
};
use rumqttc::mqttbytes::{Error as CodecError, QoS};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The most topic filters one binding may subscribe to.
pub const MAX_FILTERS: usize = 16;
/// The longest topic filter, in bytes.
pub const MAX_FILTER_BYTES: usize = 128;
/// How many more connect timeouts a component's time on early messages may add to the wait for
/// the subscription's acknowledgement.
const MAX_GRACE: u32 = 4;
/// The default largest message accepted.
pub const MAX_PAYLOAD: usize = 64 * 1024;

/// Check an admin's topic filters: whitespace- or comma-separated, each a valid MQTT filter that
/// can't subscribe to everything or to the broker's own `$` topics.
pub fn filters(text: &str) -> Result<Vec<String>, String> {
    let list: Vec<String> = text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if list.is_empty() {
        return Err("name at least one topic".into());
    }
    if list.len() > MAX_FILTERS {
        return Err(format!("at most {MAX_FILTERS} topics"));
    }
    for f in &list {
        if !filter_ok(f) {
            return Err(format!(
                "{f:?} is not a topic Den Dash subscribes to: plain levels separated by /, at least one of them named, + for one whole level, # only at the end"
            ));
        }
    }
    Ok(list)
}

fn filter_ok(f: &str) -> bool {
    if f.is_empty() || f.len() > MAX_FILTER_BYTES || f.starts_with('$') {
        return false;
    }
    if f.contains(|c: char| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let levels: Vec<&str> = f.split('/').collect();
    // At least one named level: wildcards alone (`#`, `/#`, `+/#`, `+`) are the whole broker, or
    // all of a level of it, in disguise.
    if levels.iter().all(|l| matches!(*l, "" | "+" | "#")) {
        return false;
    }
    let last = levels.len() - 1;
    levels.iter().enumerate().all(|(i, l)| match *l {
        "+" => true,
        "#" => i == last,
        _ => !l.contains(['+', '#']),
    })
}

/// Whether `topic` matches the MQTT `filter`.
pub fn matches(filter: &str, topic: &str) -> bool {
    if topic.starts_with('$') {
        return false;
    }
    let mut t = topic.split('/');
    for f in filter.split('/') {
        match f {
            "#" => return true,
            "+" => {
                if t.next().is_none() {
                    return false;
                }
            }
            level => {
                if t.next() != Some(level) {
                    return false;
                }
            }
        }
    }
    t.next().is_none()
}

#[derive(Clone)]
pub struct Spec {
    pub client_id: String,
    /// User name and password, from secret settings.
    pub login: Option<(String, String)>,
    /// Checked with [`filters`].
    pub filters: Vec<String>,
    pub max_payload: usize,
}

/// Never prints the password.
impl std::fmt::Debug for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spec")
            .field("client_id", &self.client_id)
            .field(
                "login",
                &self.login.as_ref().map(|(u, _)| (u, "<redacted>")),
            )
            .field("filters", &self.filters)
            .field("max_payload", &self.max_payload)
            .finish()
    }
}

/// A live, self-reconnecting subscription. Dropping it closes the link and stops reconnecting.
pub struct Connection {
    connected: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Connection {
    pub fn spawn(
        spec: Spec,
        dial: Arc<dyn Dial>,
        handler: Arc<dyn Handler>,
        timing: Timing,
    ) -> Self {
        let connected = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(run(spec, dial, handler, timing, connected.clone()));
        Self { connected, task }
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(
    spec: Spec,
    dial: Arc<dyn Dial>,
    handler: Arc<dyn Handler>,
    timing: Timing,
    connected: Arc<AtomicBool>,
) {
    let mut backoff = Backoff::new(timing.backoff_start, timing.backoff_max);
    let stopped = AtomicBool::new(false);
    loop {
        let started = tokio::time::Instant::now();
        let reason = match session(&spec, &*dial, &handler, timing, &connected, &stopped).await {
            Ok(()) => "closed by the broker".to_string(),
            Err(e) => e,
        };
        if connected.swap(false, Ordering::SeqCst) {
            call(&handler, Event::Closed(reason.clone())).await;
        }
        tracing::info!("integration mqtt: {reason}");
        if stopped.load(Ordering::SeqCst) {
            // The component asked to stop (a refused sign-in, say): don't dial again.
            return;
        }
        if started.elapsed() >= timing.stable_after {
            backoff.reset();
        }
        tokio::time::sleep(backoff.step()).await;
    }
}

async fn write(stream: &mut BoxStream, p: Packet) -> Result<(), String> {
    let mut out = BytesMut::new();
    p.write(&mut out, usize::MAX)
        .map_err(|_| "could not encode a packet".to_string())?;
    stream
        .write_all(&out)
        .await
        .map_err(|_| "write failed".to_string())
}

/// Read one packet, waiting for more bytes as needed.
async fn read(stream: &mut BoxStream, buf: &mut BytesMut, max: usize) -> Result<Packet, String> {
    loop {
        match Packet::read(buf, max) {
            Ok(p) => return Ok(p),
            Err(CodecError::InsufficientBytes(_)) => {}
            Err(CodecError::PayloadSizeLimitExceeded(_)) => {
                return Err("the broker sent a message larger than allowed".into());
            }
            Err(_) => return Err("the broker sent something unreadable".into()),
        }
        let n = stream
            .read_buf(buf)
            .await
            .map_err(|_| "read failed".to_string())?;
        if n == 0 {
            return Err("closed by the broker".into());
        }
    }
}

async fn session(
    spec: &Spec,
    dial: &dyn Dial,
    handler: &Arc<dyn Handler>,
    timing: Timing,
    connected: &AtomicBool,
    stopped: &AtomicBool,
) -> Result<(), String> {
    let mut stream = tokio::time::timeout(timing.connect_timeout, dial.dial())
        .await
        .map_err(|_| "dialling took too long".to_string())??;
    // The packet cap: room for the topic and headers around the largest payload. The payload
    // itself is held to `max_payload` exactly, in `deliver`.
    let max = spec.max_payload + 1024;
    let mut buf = BytesMut::new();

    let mut connect = Connect::new(spec.client_id.clone());
    connect.keep_alive = timing.ping_every.as_secs().clamp(5, 600) as u16;
    connect.clean_session = true;
    if let Some((u, p)) = &spec.login {
        connect.set_login(u.clone(), p.clone());
    }
    write(&mut stream, Packet::Connect(connect)).await?;
    let ack = tokio::time::timeout(timing.connect_timeout, read(&mut stream, &mut buf, max))
        .await
        .map_err(|_| "the broker did not answer the sign-in".to_string())??;
    match ack {
        Packet::ConnAck(ConnAck {
            code: rumqttc::mqttbytes::v4::ConnectReturnCode::Success,
            ..
        }) => {}
        Packet::ConnAck(_) => return Err("the broker refused the sign-in".into()),
        _ => return Err("the broker answered the sign-in with something else".into()),
    }

    let mut sub = Subscribe::new_many(
        spec.filters
            .iter()
            .map(|f| SubscribeFilter::new(f.clone(), QoS::AtMostOnce)),
    );
    sub.pkid = 1;
    write(&mut stream, Packet::Subscribe(sub)).await?;
    // One deadline for the broker's part of the wait, so a broker that keeps sending other packets
    // can't hold the link here, never open and never redialled. Time the component spends on
    // retained messages that arrive first moves the deadline on: a slow component with many
    // retained topics isn't the broker failing to answer. But only so far: a broker that publishes
    // forever and never acknowledges is still cut, at most `MAX_GRACE` connect timeouts later.
    let start = tokio::time::Instant::now();
    let latest = start + timing.connect_timeout * (1 + MAX_GRACE);
    let mut deadline = start + timing.connect_timeout;
    loop {
        // Checked here as well: a read that is ready at once (a broker that keeps sending) would
        // otherwise never reach the timeout.
        if tokio::time::Instant::now() >= deadline {
            return Err("the broker did not answer the subscription".into());
        }
        let p = tokio::time::timeout_at(deadline, read(&mut stream, &mut buf, max))
            .await
            .map_err(|_| "the broker did not answer the subscription".to_string())??;
        match p {
            Packet::SubAck(a) if a.pkid == 1 => {
                if a.return_codes.contains(&SubscribeReasonCode::Failure) {
                    return Err("the broker refused a topic".into());
                }
                break;
            }
            Packet::Publish(p) => {
                let began = tokio::time::Instant::now();
                deliver(spec, handler, &mut stream, p, stopped).await?;
                deadline = (deadline + began.elapsed()).min(latest);
            }
            _ => {}
        }
    }
    connected.store(true, Ordering::SeqCst);
    heed(call(handler, Event::Open).await, stopped)?;

    let mut ping = tokio::time::interval(timing.ping_every);
    ping.reset();
    let mut last_heard = tokio::time::Instant::now();
    loop {
        tokio::select! {
            p = read(&mut stream, &mut buf, max) => {
                last_heard = tokio::time::Instant::now();
                match p? {
                    Packet::Publish(p) => deliver(spec, handler, &mut stream, p, stopped).await?,
                    Packet::Disconnect => return Ok(()),
                    _ => {}
                }
            }
            _ = ping.tick() => {
                if last_heard.elapsed() >= timing.dead_after {
                    return Err("no answer from the broker".into());
                }
                write(&mut stream, Packet::PingReq).await?;
            }
        }
    }
}

/// Pass one message to the component, if its topic is one the admin allowed.
async fn deliver(
    spec: &Spec,
    handler: &Arc<dyn Handler>,
    stream: &mut BoxStream,
    p: rumqttc::mqttbytes::v4::Publish,
    stopped: &AtomicBool,
) -> Result<(), String> {
    match p.qos {
        QoS::AtLeastOnce => write(stream, Packet::PubAck(PubAck::new(p.pkid))).await?,
        // Subscriptions are QoS 0, so the broker should never send this; it is passed on like QoS
        // 0, without taking part in the QoS 2 exchange.
        QoS::ExactlyOnce => {
            tracing::debug!("integration mqtt: a QoS 2 message on a QoS 0 subscription")
        }
        QoS::AtMostOnce => {}
    }
    if p.payload.len() > spec.max_payload {
        return Err("the broker sent a message larger than allowed".into());
    }
    if !spec.filters.iter().any(|f| matches(f, &p.topic)) {
        return Ok(());
    }
    let text = serde_json::json!({
        "topic": p.topic,
        "payload": String::from_utf8_lossy(&p.payload),
    })
    .to_string();
    heed(call(handler, Event::Message(text)).await, stopped)
}

/// What the component answered: frames are dropped (MQTT connections are read-only), and a stop
/// ends the link for good.
fn heed(reply: Reply, stopped: &AtomicBool) -> Result<(), String> {
    if !reply.send.is_empty() {
        tracing::warn!(
            "integration mqtt: a component asked to send; MQTT connections are read-only"
        );
    }
    if reply.stop {
        stopped.store(true, Ordering::SeqCst);
        return Err("the integration stopped the connection".into());
    }
    Ok(())
}

async fn call(handler: &Arc<dyn Handler>, event: Event) -> Reply {
    let h = handler.clone();
    tokio::task::spawn_blocking(move || h.on_event(event))
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
