//! The host-owned WebSocket for component integrations (D1).
//!
//! A component can't hold a connection: every call is a fresh, network-less instance with a time
//! limit (D29, D30). So when an integration declares `connection = { kind = "websocket", ... }`, the
//! host keeps the socket and offers it as this interface, the same for every plugin. A first-party
//! integration gets nothing a third-party one couldn't (D1: no private back door).
//!
//! - **Who dials.** The connection is opened through a [`Dial`] the integration host supplies, which
//!   applies the egress rules (the admin-bound local endpoint, or public hosts only). This module
//!   never resolves or connects by itself.
//! - **Secrets stay out of the sandbox.** A `first_message` (an authentication frame with the
//!   secret filled in by the host) is written right after the handshake, before the component hears
//!   of the connection, and is never handed to it.
//! - **Events.** The [`Handler`] is told [`Event::Open`], the inbound text frames, and
//!   [`Event::Closed`]; whatever frames it returns are written to the socket. It runs on a blocking
//!   thread, since it calls the component. Frames that arrive while it runs are handed over
//!   together next time ([`Event::Messages`]), so a busy service costs one call per batch, not
//!   one per frame. A batch holds at most [`MAX_BATCH`] frames and `max_message` bytes in all.
//! - **Stopping.** A handler that answers [`Reply::stop`] (a refused sign-in, say) ends the
//!   connection for good: it is not dialled again, so a wrong token isn't retried until the
//!   service bans the address. The owner starts a new connection when the settings change.
//! - **Staying up.** After a drop the socket is dialled again with jittered exponential backoff
//!   (1 s doubling to 60 s, back to 1 s once a connection has lasted a minute). A ping every 30 s,
//!   and no traffic at all for 75 s, means the link is dead and is dropped.
//! - **Limits.** Inbound frames above `max_message` close the connection; binary frames are
//!   ignored.

use futures_util::{FutureExt, SinkExt, StreamExt};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// A byte stream to the server (TCP, or TLS over TCP), opened under the egress rules.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub type BoxStream = Box<dyn Stream>;

/// Opens the stream for a connection. The integration host supplies one that goes through egress.
pub trait Dial: Send + Sync + 'static {
    fn dial(&self) -> Pin<Box<dyn Future<Output = Result<BoxStream, String>> + Send + '_>>;
}

/// What the integration hears about its connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Open,
    /// One inbound text frame.
    Message(String),
    /// Several inbound text frames, in order, that arrived while the handler was busy.
    Messages(Vec<String>),
    Closed(String),
}

/// The most frames handed to the handler in one [`Event::Messages`].
pub const MAX_BATCH: usize = 256;

/// What the handler answers: frames to write, and whether to end the connection for good.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    pub send: Vec<String>,
    /// Close the connection after writing `send`, and don't dial again.
    pub stop: bool,
}

impl From<Vec<String>> for Reply {
    fn from(send: Vec<String>) -> Self {
        Self { send, stop: false }
    }
}

/// The integration's side of the connection.
pub trait Handler: Send + Sync + 'static {
    fn on_event(&self, event: Event) -> Reply;
}

#[derive(Clone)]
pub struct Spec {
    /// Which integration this is, for the log (the provider, such as `music-assistant/server`):
    /// never an address or a secret.
    pub label: String,
    /// The `ws://` or `wss://` URL for the handshake (host, path); the stream itself comes from the
    /// [`Dial`].
    pub url: String,
    /// Written right after the handshake and never shown to the component (authentication).
    pub first_message: Option<String>,
    /// The largest inbound frame accepted, in bytes.
    pub max_message: usize,
}

/// `first_message` carries a secret, so it never appears in debug output.
impl std::fmt::Debug for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spec")
            .field("label", &self.label)
            .field("url", &self.url)
            .field(
                "first_message",
                &self.first_message.as_ref().map(|_| "(redacted)"),
            )
            .field("max_message", &self.max_message)
            .finish()
    }
}

impl Spec {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            label: String::new(),
            url: url.into(),
            first_message: None,
            max_message: 4 * 1024 * 1024,
        }
    }
}

/// Timings, adjustable for tests.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub backoff_start: Duration,
    pub backoff_max: Duration,
    /// A connection that lasted this long resets the backoff.
    pub stable_after: Duration,
    pub ping_every: Duration,
    /// No traffic for this long and the link counts as dead.
    pub dead_after: Duration,
    pub connect_timeout: Duration,
    /// Connected, but nothing to show for this long: the binding says the service hasn't
    /// answered (a sign-in it never replied to, say) rather than waiting for good.
    pub first_answer: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            backoff_start: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            stable_after: Duration::from_secs(60),
            ping_every: Duration::from_secs(30),
            dead_after: Duration::from_secs(75),
            connect_timeout: Duration::from_secs(10),
            first_answer: Duration::from_secs(30),
        }
    }
}

/// A live, self-reconnecting connection. Dropping it closes the socket and stops reconnecting.
pub struct Connection {
    outbox: mpsc::UnboundedSender<String>,
    connected: Arc<AtomicBool>,
    /// Why the last attempt failed before the connection was up: one of the fixed messages below
    /// (or a dialler's own fixed message), never what the server or the library said.
    failure: Arc<std::sync::Mutex<Option<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Connection {
    /// Start connecting in the background.
    pub fn spawn(
        spec: Spec,
        dial: Arc<dyn Dial>,
        handler: Arc<dyn Handler>,
        timing: Timing,
    ) -> Self {
        let (outbox, inbox) = mpsc::unbounded_channel();
        let connected = Arc::new(AtomicBool::new(false));
        let failure = Arc::new(std::sync::Mutex::new(None));
        let task = tokio::spawn(run(
            spec,
            dial,
            handler,
            timing,
            inbox,
            connected.clone(),
            failure.clone(),
        ));
        Self {
            outbox,
            connected,
            failure,
            task,
        }
    }

    /// Why the last attempt to connect failed, while it isn't connected.
    pub fn failure(&self) -> Option<String> {
        if self.is_connected() {
            return None;
        }
        self.failure.lock().ok().and_then(|f| f.clone())
    }

    /// Write frames to the socket. Refused while it is down: an action is not queued to run later.
    pub fn send(&self, frames: Vec<String>) -> Result<(), String> {
        if !self.is_connected() {
            return Err("not connected".into());
        }
        for f in frames {
            self.outbox
                .send(f)
                .map_err(|_| "the connection has stopped".to_string())?;
        }
        Ok(())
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

/// Delays between attempts: doubling from `start` to `max`, each with up to 20% taken off at
/// random so many displays don't reconnect in step.
#[derive(Debug)]
pub struct Backoff {
    next: Duration,
    start: Duration,
    max: Duration,
}

impl Backoff {
    pub fn new(start: Duration, max: Duration) -> Self {
        Self {
            next: start,
            start,
            max,
        }
    }

    /// The next delay, without jitter.
    pub fn step(&mut self) -> Duration {
        let d = self.next;
        self.next = (self.next * 2).min(self.max);
        d
    }

    pub fn reset(&mut self) {
        self.next = self.start;
    }

    fn jittered(&mut self) -> Duration {
        let d = self.step();
        let mut b = [0u8; 1];
        let cut = if getrandom::fill(&mut b).is_ok() {
            b[0] as f64 / 255.0 * 0.2
        } else {
            0.0
        };
        d.mul_f64(1.0 - cut)
    }
}

async fn run(
    spec: Spec,
    dial: Arc<dyn Dial>,
    handler: Arc<dyn Handler>,
    timing: Timing,
    mut inbox: mpsc::UnboundedReceiver<String>,
    connected: Arc<AtomicBool>,
    failure: Arc<std::sync::Mutex<Option<String>>>,
) {
    let mut backoff = Backoff::new(timing.backoff_start, timing.backoff_max);
    loop {
        let started = tokio::time::Instant::now();
        let mut stop = false;
        let reason = match session(
            &spec, &*dial, &handler, timing, &mut inbox, &connected, &mut stop,
        )
        .await
        {
            Ok(()) => "closed by the server".to_string(),
            Err(e) => e,
        };
        let was_up = connected.swap(false, Ordering::SeqCst);
        if let Ok(mut f) = failure.lock() {
            // A connection that was up and ended says nothing about why the next one may fail.
            *f = (!was_up).then(|| reason.clone());
        }
        if was_up {
            // The handler already said to stop; what it answers now changes nothing.
            call(&handler, Event::Closed(reason.clone())).await;
        }
        let label = &spec.label;
        if was_up {
            tracing::info!("integration socket {label}: disconnected: {reason}");
        } else {
            tracing::info!("integration socket {label}: could not connect: {reason}");
        }
        if stop {
            tracing::info!(
                "integration socket {label}: stopped by the integration; not dialling again"
            );
            return;
        }
        if started.elapsed() >= timing.stable_after {
            backoff.reset();
        }
        // Frames queued while down are dropped, not replayed on the next connection.
        while inbox.try_recv().is_ok() {}
        tokio::time::sleep(backoff.jittered()).await;
    }
}

/// A failed WebSocket handshake as a fixed message: an HTTP answer that isn't an upgrade means
/// something answers at the address, but not the service's live connection (a web page, another
/// program, a proxy's login). What it said isn't repeated.
fn handshake_refused(label: &str, e: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error;
    tracing::debug!("integration socket {label}: handshake failed: {e}");
    match e {
        Error::Http(r) if matches!(r.status().as_u16(), 401 | 403) => {
            "it refused the connection without signing in".into()
        }
        Error::Http(_) => "it answered, but not as the service's live connection".into(),
        _ => "the handshake failed".into(),
    }
}

/// One connection, from dialling to its end.
async fn session(
    spec: &Spec,
    dial: &dyn Dial,
    handler: &Arc<dyn Handler>,
    timing: Timing,
    inbox: &mut mpsc::UnboundedReceiver<String>,
    connected: &AtomicBool,
    stop: &mut bool,
) -> Result<(), String> {
    let stream = tokio::time::timeout(timing.connect_timeout, dial.dial())
        .await
        .map_err(|_| "dialling took too long".to_string())??;
    let config = WebSocketConfig::default()
        .max_message_size(Some(spec.max_message))
        .max_frame_size(Some(spec.max_message));
    let (ws, _) = tokio::time::timeout(
        timing.connect_timeout,
        tokio_tungstenite::client_async_with_config(spec.url.as_str(), stream, Some(config)),
    )
    .await
    .map_err(|_| "the handshake took too long".to_string())?
    .map_err(|e| handshake_refused(&spec.label, &e))?;
    let (mut sink, mut source) = ws.split();

    if let Some(first) = &spec.first_message {
        // Time-limited like the dial and the handshake: a server that takes the connection and
        // then reads nothing can't hold the first attempt open for good.
        tokio::time::timeout(
            timing.connect_timeout,
            sink.send(Message::text(first.clone())),
        )
        .await
        .map_err(|_| "signing in took too long".to_string())?
        .map_err(|e| {
            // Before the connection is up, what failed is kept to show (a fixed message);
            // what the library said goes only to the log.
            tracing::debug!("integration socket {}: signing in failed: {e}", spec.label);
            "the connection closed while signing in".to_string()
        })?;
    }
    connected.store(true, Ordering::SeqCst);
    tracing::info!("integration socket {}: connected", spec.label);
    let reply = call(handler, Event::Open).await;
    write(&mut sink, reply.send).await?;
    if reply.stop {
        *stop = true;
        return Err("stopped by the integration".into());
    }

    let mut ping = tokio::time::interval(timing.ping_every);
    ping.reset();
    let mut last_heard = tokio::time::Instant::now();
    // A frame that didn't fit in the last batch: it starts the next one.
    let mut carry: Option<String> = None;
    loop {
        let first = match carry.take() {
            Some(t) => t,
            None => tokio::select! {
                frame = source.next() => {
                    let Some(frame) = frame else { return Ok(()) };
                    let frame = frame.map_err(|e| format!("read failed: {e}"))?;
                    last_heard = tokio::time::Instant::now();
                    match frame {
                        Message::Text(t) => t.to_string(),
                        Message::Close(_) => return Ok(()),
                        // Pings are answered by the library; pongs and binary frames carry nothing here.
                        _ => continue,
                    }
                }
                out = inbox.recv() => {
                    let Some(out) = out else { return Ok(()) };
                    sink.send(Message::text(out)).await.map_err(|e| format!("write failed: {e}"))?;
                    continue;
                }
                _ = ping.tick() => {
                    if last_heard.elapsed() >= timing.dead_after {
                        return Err("no answer from the server".into());
                    }
                    sink.send(Message::Ping(Vec::new().into())).await.map_err(|e| format!("write failed: {e}"))?;
                    continue;
                }
            },
        };
        // Take whatever else has already arrived, so one call covers the batch: at most
        // MAX_BATCH frames and `max_message` bytes in all, so a flood can't pile up in memory.
        let mut size = first.len();
        let mut texts = vec![first];
        let mut after: Option<Result<(), String>> = None;
        while texts.len() < MAX_BATCH {
            match source.next().now_or_never() {
                Some(Some(Ok(Message::Text(t)))) => {
                    last_heard = tokio::time::Instant::now();
                    if size + t.len() > spec.max_message {
                        carry = Some(t.to_string());
                        break;
                    }
                    size += t.len();
                    texts.push(t.to_string());
                }
                Some(Some(Ok(Message::Close(_)))) | Some(None) => {
                    after = Some(Ok(()));
                    break;
                }
                Some(Some(Ok(_))) => {}
                Some(Some(Err(e))) => {
                    after = Some(Err(format!("read failed: {e}")));
                    break;
                }
                None => break,
            }
        }
        let event = if texts.len() == 1 {
            Event::Message(texts.remove(0))
        } else {
            Event::Messages(texts)
        };
        let reply = call(handler, event).await;
        write(&mut sink, reply.send).await?;
        if reply.stop {
            *stop = true;
            return Err("stopped by the integration".into());
        }
        if let Some(end) = after {
            return end;
        }
    }
}

async fn write<S>(sink: &mut S, frames: Vec<String>) -> Result<(), String>
where
    S: futures_util::Sink<Message> + Unpin,
    S::Error: std::fmt::Display,
{
    for f in frames {
        sink.send(Message::text(f))
            .await
            .map_err(|e| format!("write failed: {e}"))?;
    }
    Ok(())
}

/// Run the handler on a blocking thread (it calls the component).
async fn call(handler: &Arc<dyn Handler>, event: Event) -> Reply {
    let h = handler.clone();
    tokio::task::spawn_blocking(move || h.on_event(event))
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
