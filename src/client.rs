//! The WebSocket connection: a tokio runtime on its own thread that runs [`Session`], drains the
//! [`CommandQueue`] while connected, and reconnects with exponential back-off (1 s .. 30 s).

use crate::light::LightInfo;
use crate::protocol::{Action, Session};
use crate::queue::CommandQueue;
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use url::Url;

const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const FLUSH_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Stopped,
    Connecting,
    Connected,
    /// Wrong token: no automatic retry, the user has to fix it.
    AuthFailed,
    /// Will retry.
    Disconnected,
}

/// Receives everything the connection learns. Called on the client thread.
pub trait Events: Send + Sync + 'static {
    fn status(&self, status: Status, text: &str);
    fn lights_loaded(&self, lights: Vec<LightInfo>);
    fn light_changed(&self, light: LightInfo);
    fn light_removed(&self, entity_id: &str);
    fn service_failed(&self, entity_id: &str, message: &str);
}

pub struct Target {
    pub url: Url,
    pub token: String,
    /// Check the server certificate; off accepts self-signed ones.
    pub verify_tls: bool,
}

enum Control {
    Connect(Target),
    Stop,
    Shutdown,
}

/// Owns the client thread; dropping it shuts the thread down and joins it.
pub struct Client {
    tx: UnboundedSender<Control>,
    thread: Option<JoinHandle<()>>,
}

impl Client {
    /// Starts the client thread (idle until [`Client::connect`]).
    ///
    /// # Errors
    /// When the thread cannot be spawned.
    pub fn spawn(events: Arc<dyn Events>, queue: Arc<CommandQueue>) -> std::io::Result<Self> {
        // wss:// needs a process-wide rustls provider; Err only means one is installed already.
        #[allow(
            deprecated,
            reason = "ring lacks post-quantum key exchange, but the alternative (aws-lc-rs) needs \
                      CMake and NASM to build on Windows; classic TLS is fine for a LAN HA server"
        )]
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
        let (tx, rx) = unbounded_channel();
        let thread = std::thread::Builder::new()
            .name("hass-client".into())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(run(rx, events.as_ref(), &queue)),
                    Err(e) => events.status(Status::Stopped, &format!("Cannot start: {e}")),
                }
            })?;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }

    pub fn connect(&self, target: Target) {
        // Only fails when the thread is gone, which is reported through its own status.
        let _ = self.tx.send(Control::Connect(target));
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Control::Stop);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.tx.send(Control::Shutdown);
        if let Some(thread) = self.thread.take() {
            // A panic on the client thread has already been reported by the runtime.
            let _ = thread.join();
        }
    }
}

/// Why a connection attempt ended.
enum Ended {
    Control(Option<Control>),
    AuthFailed,
    Lost { reason: String, authenticated: bool },
}

/// The next target after a control message, or `None` to exit the thread.
enum Next {
    Connect(Target),
    Idle,
    Exit,
}

fn next(control: Option<Control>, events: &dyn Events) -> Next {
    match control {
        Some(Control::Connect(t)) => Next::Connect(t),
        Some(Control::Stop) => {
            events.status(Status::Stopped, "Not connected");
            Next::Idle
        }
        Some(Control::Shutdown) | None => Next::Exit,
    }
}

async fn run(mut rx: UnboundedReceiver<Control>, events: &dyn Events, queue: &CommandQueue) {
    let epoch = Instant::now();
    let mut target: Option<Target> = None;
    let mut backoff = BACKOFF_START;
    loop {
        let Some(current) = target.take() else {
            match next(rx.recv().await, events) {
                Next::Connect(t) => {
                    target = Some(t);
                    backoff = BACKOFF_START;
                }
                Next::Idle => {}
                Next::Exit => return,
            }
            continue;
        };

        events.status(
            Status::Connecting,
            &format!("Connecting to {}", current.url),
        );
        match serve(&current, &mut rx, events, queue, epoch).await {
            Ended::Control(control) => match next(control, events) {
                Next::Connect(t) => {
                    target = Some(t);
                    backoff = BACKOFF_START;
                }
                Next::Idle => {}
                Next::Exit => return,
            },
            Ended::AuthFailed => {} // wait for new settings
            Ended::Lost {
                reason,
                authenticated,
            } => {
                if authenticated {
                    backoff = BACKOFF_START;
                }
                events.status(
                    Status::Disconnected,
                    &format!("{reason}, retrying in {} s", backoff.as_secs()),
                );
                tokio::select! {
                    () = sleep(backoff) => target = Some(current),
                    control = rx.recv() => match next(control, events) {
                        Next::Connect(t) => { target = Some(t); backoff = BACKOFF_START; continue; }
                        Next::Idle => continue,
                        Next::Exit => return,
                    },
                }
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
    }
}

fn elapsed_ms(epoch: Instant) -> u64 {
    u64::try_from(epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
}

async fn serve(
    target: &Target,
    rx: &mut UnboundedReceiver<Control>,
    events: &dyn Events,
    queue: &CommandQueue,
    epoch: Instant,
) -> Ended {
    let lost = |reason: String, authenticated| Ended::Lost {
        reason,
        authenticated,
    };
    let connecting = tokio_tungstenite::connect_async_tls_with_config(
        target.url.as_str(),
        None,
        false,
        crate::tls::connector(target.verify_tls),
    );
    let ws = tokio::select! {
        control = rx.recv() => return Ended::Control(control),
        result = timeout(CONNECT_TIMEOUT, connecting) => match result {
            Ok(Ok((ws, _))) => ws,
            Ok(Err(e)) => return lost(format!("Connection failed: {e}"), false),
            Err(_) => return lost("Connection timed out".into(), false),
        },
    };
    let (mut sink, mut stream) = ws.split();
    let mut session = Session::new(&target.token);
    let mut authenticated = false;
    let mut tick = interval(FLUSH_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        let mut outgoing = Vec::new();
        tokio::select! {
            control = rx.recv() => return Ended::Control(control),
            _ = tick.tick(), if authenticated => {
                for q in queue.take_due(elapsed_ms(epoch)) {
                    outgoing.push(session.call_service(&q.entity_id, &q.command));
                }
            }
            message = stream.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    for action in session.handle(text.as_str()) {
                        match action {
                            Action::Send(t) => outgoing.push(t),
                            Action::Authenticated { ha_version } => {
                                authenticated = true;
                                events.status(Status::Connected, &format!("Connected to Home Assistant {ha_version}"));
                            }
                            Action::AuthRejected(m) => {
                                events.status(Status::AuthFailed, &format!("Access token rejected: {m}"));
                                let _ = sink.close().await; // the server closes anyway
                                return Ended::AuthFailed;
                            }
                            Action::Lights(l) => events.lights_loaded(l),
                            Action::Changed(l) => events.light_changed(l),
                            Action::Removed(id) => events.light_removed(&id),
                            Action::ServiceFailed { entity_id, message } => events.service_failed(&entity_id, &message),
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None => return lost("Disconnected".into(), authenticated),
                Some(Err(e)) => return lost(format!("Connection lost: {e}"), authenticated),
                Some(Ok(_)) => {} // pings are answered by tungstenite
            },
        }
        for text in outgoing {
            if let Err(e) = sink.send(Message::text(text)).await {
                return lost(format!("Send failed: {e}"), authenticated);
            }
        }
    }
}
