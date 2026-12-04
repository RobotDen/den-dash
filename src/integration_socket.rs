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
//! - **Events.** The [`Handler`] is told [`Event::Open`], each inbound text frame, and
//!   [`Event::Closed`]; whatever frames it returns are written to the socket. It runs on a blocking
//!   thread, since it calls the component.
//! - **Staying up.** After a drop the socket is dialled again with jittered exponential backoff
//!   (1 s doubling to 60 s, back to 1 s once a connection has lasted a minute). A ping every 30 s,
//!   and no traffic at all for 75 s, means the link is dead and is dropped.
//! - **Limits.** Inbound frames above `max_message` close the connection; binary frames are
//!   ignored.

use futures_util::{SinkExt, StreamExt};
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
    Message(String),
    Closed(String),
}

/// The integration's side of the connection. Returns the frames to write.
pub trait Handler: Send + Sync + 'static {
    fn on_event(&self, event: Event) -> Vec<String>;
}

#[derive(Debug, Clone)]
pub struct Spec {
    /// The `ws://` or `wss://` URL for the handshake (host, path); the stream itself comes from the
    /// [`Dial`].
    pub url: String,
    /// Written right after the handshake and never shown to the component (authentication).
    pub first_message: Option<String>,
    /// The largest inbound frame accepted, in bytes.
    pub max_message: usize,
}

impl Spec {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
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
        }
    }
}

/// A live, self-reconnecting connection. Dropping it closes the socket and stops reconnecting.
pub struct Connection {
    outbox: mpsc::UnboundedSender<String>,
    connected: Arc<AtomicBool>,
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
        let task = tokio::spawn(run(spec, dial, handler, timing, inbox, connected.clone()));
        Self {
            outbox,
            connected,
            task,
        }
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
) {
    let mut backoff = Backoff::new(timing.backoff_start, timing.backoff_max);
    loop {
        let started = tokio::time::Instant::now();
        let reason = match session(&spec, &*dial, &handler, timing, &mut inbox, &connected).await {
            Ok(()) => "closed by the server".to_string(),
            Err(e) => e,
        };
        let was_up = connected.swap(false, Ordering::SeqCst);
        if was_up {
            call(&handler, Event::Closed(reason.clone())).await;
        }
        tracing::info!("integration socket: {reason}");
        if started.elapsed() >= timing.stable_after {
            backoff.reset();
        }
        // Frames queued while down are dropped, not replayed on the next connection.
        while inbox.try_recv().is_ok() {}
        tokio::time::sleep(backoff.jittered()).await;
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
    .map_err(|e| format!("handshake failed: {e}"))?;
    let (mut sink, mut source) = ws.split();

    if let Some(first) = &spec.first_message {
        sink.send(Message::text(first.clone()))
            .await
            .map_err(|e| format!("write failed: {e}"))?;
    }
    connected.store(true, Ordering::SeqCst);
    for f in call(handler, Event::Open).await {
        sink.send(Message::text(f))
            .await
            .map_err(|e| format!("write failed: {e}"))?;
    }

    let mut ping = tokio::time::interval(timing.ping_every);
    ping.reset();
    let mut last_heard = tokio::time::Instant::now();
    loop {
        tokio::select! {
            frame = source.next() => {
                let Some(frame) = frame else { return Ok(()) };
                let frame = frame.map_err(|e| format!("read failed: {e}"))?;
                last_heard = tokio::time::Instant::now();
                match frame {
                    Message::Text(t) => {
                        for f in call(handler, Event::Message(t.to_string())).await {
                            sink.send(Message::text(f)).await.map_err(|e| format!("write failed: {e}"))?;
                        }
                    }
                    Message::Close(_) => return Ok(()),
                    // Pings are answered by the library; pongs and binary frames carry nothing here.
                    _ => {}
                }
            }
            out = inbox.recv() => {
                let Some(out) = out else { return Ok(()) };
                sink.send(Message::text(out)).await.map_err(|e| format!("write failed: {e}"))?;
            }
            _ = ping.tick() => {
                if last_heard.elapsed() >= timing.dead_after {
                    return Err("no answer from the server".into());
                }
                sink.send(Message::Ping(Vec::new().into())).await.map_err(|e| format!("write failed: {e}"))?;
            }
        }
    }
}

/// Run the handler on a blocking thread (it calls the component).
async fn call(handler: &Arc<dyn Handler>, event: Event) -> Vec<String> {
    let h = handler.clone();
    tokio::task::spawn_blocking(move || h.on_event(event))
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
