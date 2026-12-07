//! The OCP.1 TCP server: what drives an [`oca_device::Device`] over real sockets.
//!
//! ```no_run
//! use oca_net::server::{Server, ServerConfig};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # fn build_device<R>(body: impl FnOnce(&mut oca_device::Device<'_>) -> R) -> R { unimplemented!() }
//! let server = Server::bind(ServerConfig::default())?;
//! println!("listening on {}", server.local_addr());
//! let handle = server.handle();       // Send + Sync + Clone: shuts the server down
//!
//! // The device is built on this thread's stack and borrowed for the call. See
//! // "Ownership" below for why that is the whole design.
//! build_device(|device| server.serve(device))?;
//! # Ok(()) }
//! ```
//!
//! # Ownership: why `serve` borrows a `Device` instead of owning one
//!
//! [`Device::build`](oca_device::Device::build) takes `&'a mut [Node]`,
//! `&'a mut [&'a mut dyn OcaObject]` and [`DeviceBuffers<'a>`](oca_device::DeviceBuffers).
//! Everything the runtime touches is borrowed from storage the caller placed somewhere
//! with a stable address — that is the API that lets the same runtime run out of `static`s
//! on a Cortex-M. A `std` server cannot "own" such a value without a self-referential
//! struct, and self-referential structs need `unsafe`, which this crate forbids.
//!
//! So it does not own one. [`Server::serve`] takes `&mut Device<'_>` and blocks: the
//! device is built in the caller's stack frame (exactly as `oca-device`'s own tests build
//! it, and as an embedded main would), and the server borrows it for the duration of the
//! call. Nothing is boxed, nothing is leaked, and the borrow is a plain function argument
//! the compiler checks like any other.
//!
//! That choice has a consequence: **the thread that calls `serve` is the only thread that
//! ever touches the device.** It has to be. `Device` is `!Send` and `!Sync` — it holds
//! `&dyn SubscriptionTable` over a `RefCell`-backed registry, and `&mut dyn OcaObject`
//! trait objects that carry no auto traits — so `Mutex<Device>` does not even compile.
//!
//! # Concurrency: blocking I/O threads around a single-threaded device pump
//!
//! Multiple simultaneous connections are mandatory (the conformance suite opens a second
//! one to test lock contention), and the device is a single owner that must be serialised.
//! The split is:
//!
//! | Thread | Job |
//! |---|---|
//! | the caller's, inside `serve` | owns the `Device` and every [`Session`]; dispatches |
//! | acceptor | `accept()` |
//! | reader, one per connection | `read()` into a bounded queue |
//! | writer, one per connection | `write_all()` out of a bounded queue |
//! | ticker | wakes the device thread every `poll_interval`, withdraws mDNS at shutdown |
//!
//! **No slow client can block another.** The device thread never performs a socket
//! operation: it moves byte vectors between bounded queues, and the blocking half of every
//! socket lives on that connection's own threads. A peer that stops reading fills its
//! bounded write queue and is dropped (AES70-1 §9.2.3's remedy for undeliverable
//! notifications); a peer that stops sending simply never enqueues; neither is ever waited
//! on with the device borrowed.
//!
//! ## Why the device thread runs a scheduler and not a `for` loop
//!
//! A [`Session`] borrows its reassembly buffer for the whole life of
//! the connection and never gives it back, so each connection needs its own *scope* whose
//! end frees the buffer. Many concurrent scopes on one thread is exactly what a coroutine
//! is, so each connection is an `async` block holding its own buffer and its `Session`
//! borrowing it, and `serve` runs a ~40-line cooperative scheduler over them. No async
//! runtime is involved and no dependency was added: the tasks await nothing but this
//! crate's own channels, all real I/O is blocking on the threads above, and the waker is
//! [`std::task::Wake`]. The alternative — a fixed pool of session buffers — cannot reclaim
//! one when a connection closes without either `unsafe` or a leak per connection.

mod command;
mod connection;
mod shared;
mod write_queue;

use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::thread;
use std::time::Duration;

use oca_device::oca_core::SessionId;
use oca_device::{CloseReason, Device, Disposition, KeepAliveConfig, Session, SessionStats};

use crate::discovery::{
    AdvertisementGuard, Advertiser, AdvertiserConfig, DiscoveryError, ServiceType,
};

use command::{CommandSender, RuntimeCommand};
pub use command::{CompletionHandle, InjectionHandle, RuntimeStopped};
use connection::{Conn, Connections, Event, NextEvent, Router};
use shared::{bump, read, Clock, Shared, ShutdownPhase};

/// The port AES70 controllers try first.
///
/// Convention only — IANA assigns no port to any `oca*` service (see
/// `docs/spec/controller-expectations.md` §"Port: 65000 is convention, NOT an
/// assignment"), which is why the advertisement always publishes the port actually bound.
pub const DEFAULT_PORT: u16 = 65_000;

/// How long the acceptor waits between non-blocking `accept()` attempts.
///
/// The listener is non-blocking so that shutdown never has to unwedge a thread parked in
/// `accept()` by connecting to itself — a trick that is fragile across bind addresses and
/// firewalls. The cost is this much latency on a new connection, which is far below what
/// a controller notices.
const ACCEPT_POLL: Duration = Duration::from_millis(10);

/// An upper bound on how long the device thread sleeps without being woken.
///
/// Nothing depends on it: every event that matters wakes the thread explicitly. It exists
/// so that a wake lost to a poisoned mutex degrades into latency instead of a hang.
const MAX_PARK: Duration = Duration::from_millis(250);

// Bound the work between connection polls independently of the tree's pending capacity.
const RUNTIME_COMMAND_BATCH: usize = 16;

/// A DNS-SD advertisement to publish for as long as the server is listening.
///
/// The port is deliberately absent: [`Server::bind`] fills in the port the listener
/// actually bound, which is the only correct value when `bind` asked for port 0.
#[derive(Clone, Debug)]
pub struct Advertisement {
    /// The device-facing name. Sanitised by
    /// [`sanitize_instance_name`](crate::discovery::sanitize_instance_name).
    pub instance_name: String,
    /// Which registration to advertise under. Normally
    /// [`ServiceType::oca_tcp`] — the only one AES70 Explorer keeps.
    pub service_type: ServiceType,
    /// The AES70 version, published as `protovers`. `4` for AES70-2024.
    pub oca_version: u16,
    /// Extra TXT records, in order. Must not contain `txtvers` or `protovers`.
    pub txt_records: Vec<(String, String)>,
}

impl Advertisement {
    /// An `_oca._tcp` advertisement for an AES70-2024 device called `instance_name`.
    #[must_use]
    pub fn new(instance_name: impl Into<String>) -> Advertisement {
        Advertisement {
            instance_name: instance_name.into(),
            service_type: ServiceType::oca_tcp(),
            oca_version: 4,
            txt_records: Vec::new(),
        }
    }

    /// Appends one extra TXT record.
    #[must_use]
    pub fn with_txt_record(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.txt_records.push((key.into(), value.into()));
        self
    }

    fn config_for_port(&self, port: u16) -> AdvertiserConfig {
        AdvertiserConfig {
            instance_name: self.instance_name.clone(),
            service_type: self.service_type,
            port,
            oca_version: self.oca_version,
            txt_records: self.txt_records.clone(),
        }
    }
}

/// Notified as connections come and go, so a host can log them.
///
/// This reports individual connection events and final session statistics.
/// [`ServerHandle::session_count`] gives the current total of open sessions.
///
/// Every method has a no-op default, so an implementation takes only the events it cares
/// about. They are called on the device thread, between dispatches, with the device *not*
/// borrowed; an implementation that blocks stalls every session, and one that panics takes
/// the server down.
pub trait ServerObserver: fmt::Debug + Send + Sync {
    /// A connection was accepted and given a session.
    fn connected(&self, connection: u64, peer: SocketAddr, session: SessionId) {
        let _unused = (connection, peer, session);
    }

    /// A connection ended, for any reason: the peer closed, the stream desynchronised, the
    /// peer went silent, or the server shut down. `reason` is `None` for an ordinary close.
    fn disconnected(
        &self,
        connection: u64,
        session: SessionId,
        reason: Option<CloseReason>,
        stats: SessionStats,
    ) {
        let _unused = (connection, session, reason, stats);
    }

    /// A socket was accepted and immediately closed because
    /// [`ServerConfig::max_connections`] was already reached.
    fn refused(&self, peer: Option<SocketAddr>) {
        let _unused = peer;
    }
}

/// How a [`Server`] listens.
///
/// Every field has a working default; `ServerConfig::default()` listens on
/// `0.0.0.0:65000` with AES70 Explorer's keep-alive policy and no advertisement.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Address and port to listen on. Port 0 asks the OS to choose; the chosen one is
    /// [`Server::local_addr`], and is what gets advertised.
    pub bind: SocketAddr,
    /// Connections served at once. Beyond this, new sockets are accepted and immediately
    /// closed rather than queued, so a controller learns at once rather than hanging.
    pub max_connections: usize,
    /// Bytes of per-connection reassembly buffer, i.e. the largest PDU this device will
    /// accept. See [`RECOMMENDED_SESSION_BUFFER`](oca_device::RECOMMENDED_SESSION_BUFFER).
    pub session_buffer: usize,
    /// Heartbeat policy handed to every [`Session`].
    pub keepalive: KeepAliveConfig,
    /// How often [`Device::poll`] runs for each session. Must be well under three quarters
    /// of the keep-alive interval, since that is when a heartbeat falls due.
    pub poll_interval: Duration,
    /// Bytes per `read()`.
    pub read_chunk: usize,
    /// Chunks a reader thread may run ahead of the device thread. A full queue closes the
    /// TCP receive window, which is the correct back-pressure.
    pub read_queue: usize,
    /// TCP write buffers a connection may have queued. Small PDUs share buffers of up to
    /// 8 KiB. A larger PDU takes one slot. If a PDU cannot fit, the connection is dropped.
    pub write_queue: usize,
    /// How long a single `write_all` may block before the connection is considered wedged.
    pub write_timeout: Option<Duration>,
    /// The DNS-SD advertisement to publish while listening, if any.
    pub advertise: Option<Advertisement>,
    /// Where to report connection lifecycle events, if anywhere.
    pub observer: Option<Arc<dyn ServerObserver>>,
}

impl ServerConfig {
    /// A configuration listening on `bind`, with every other field defaulted.
    #[must_use]
    pub fn new(bind: SocketAddr) -> ServerConfig {
        ServerConfig {
            bind,
            ..ServerConfig::default()
        }
    }

    /// Publishes `advertisement` over mDNS on whatever port the listener ends up bound to.
    #[must_use]
    pub fn advertising(mut self, advertisement: Advertisement) -> ServerConfig {
        self.advertise = Some(advertisement);
        self
    }

    /// Reports every connection's arrival and departure to `observer`.
    #[must_use]
    pub fn observed_by(mut self, observer: Arc<dyn ServerObserver>) -> ServerConfig {
        self.observer = Some(observer);
        self
    }
}

impl Default for ServerConfig {
    fn default() -> ServerConfig {
        ServerConfig {
            bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)),
            max_connections: 16,
            session_buffer: oca_device::RECOMMENDED_SESSION_BUFFER,
            keepalive: KeepAliveConfig::DEFAULT,
            poll_interval: Duration::from_millis(200),
            read_chunk: 8_192,
            read_queue: 8,
            write_queue: 64,
            write_timeout: Some(Duration::from_secs(5)),
            advertise: None,
            observer: None,
        }
    }
}

/// What went wrong.
#[derive(Debug)]
#[non_exhaustive]
pub enum ServerError {
    /// The listener could not be bound.
    Bind(io::Error),
    /// A transport thread could not be started.
    Io(io::Error),
    /// The mDNS advertisement could not be started.
    Discovery(DiscoveryError),
    /// A [`ServerConfig`] field is unusable.
    Config(&'static str),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServerError::Bind(error) => write!(f, "could not bind the OCP.1 listener: {error}"),
            ServerError::Io(error) => write!(f, "OCP.1 listener I/O failed: {error}"),
            ServerError::Discovery(error) => {
                write!(f, "could not advertise the OCP.1 listener: {error}")
            }
            ServerError::Config(what) => write!(f, "unusable server configuration: {what}"),
        }
    }
}

impl core::error::Error for ServerError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            ServerError::Bind(error) | ServerError::Io(error) => Some(error),
            ServerError::Discovery(error) => Some(error),
            ServerError::Config(_) => None,
        }
    }
}

impl From<DiscoveryError> for ServerError {
    fn from(error: DiscoveryError) -> ServerError {
        ServerError::Discovery(error)
    }
}

/// What a completed [`Server::serve`] did. Diagnostic only.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ServerStats {
    /// Connections accepted and served.
    pub accepted: u64,
    /// Connections accepted and immediately closed, because `max_connections` was reached.
    pub rejected: u64,
    /// Connections torn down, for any reason.
    pub closed: u64,
    /// Bytes read off sockets.
    pub bytes_in: u64,
    /// Bytes written to sockets.
    pub bytes_out: u64,
    /// PDUs the runtime handed to the transport.
    pub pdus_out: u64,
    /// Connections closed because the peer missed three heartbeat intervals.
    pub peer_timeouts: u64,
    /// Connections closed because the byte stream could not be resynchronised.
    pub framing_errors: u64,
}

/// A remote control for a running (or not yet running) [`Server`].
///
/// `Send + Sync + Clone`, so a signal handler, another thread or a test can stop the
/// server. Obtained from [`Server::handle`] *before* [`Server::serve`] takes over the
/// calling thread.
#[derive(Clone, Debug)]
pub struct ServerHandle {
    sender: CommandSender,
}

impl ServerHandle {
    /// Requests shutdown and returns immediately. Idempotent.
    ///
    /// The server keeps accepting and serving Controllers while the mDNS responder
    /// withdraws the advertisement. The withdrawal wait is capped at one second.
    /// Total shutdown time also includes acceptor exit, session and socket teardown,
    /// and thread joins. Socket shutdown wakes the I/O threads directly.
    /// Each session's teardown releases locks and subscriptions via
    /// [`Device::close_session`] before [`Server::serve`] returns.
    pub fn shutdown(&self) {
        self.sender
            .shared
            .advance_shutdown(ShutdownPhase::Requested);
    }

    /// Whether [`ServerHandle::shutdown`] has been called.
    #[must_use]
    pub fn is_shutdown(&self) -> bool {
        self.sender.shared.shutdown_phase() != ShutdownPhase::Running
    }

    /// The address the listener bound, port 0 already resolved.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.sender.shared.local_addr()
    }

    /// Returns the current number of open Controller sessions on this server.
    ///
    /// The snapshot is a single atomic load. A connection counts once the server
    /// opens its session. Refused connections are excluded, and the count is zero
    /// once [`Server::serve`] returns.
    ///
    /// An orderly TCP close or reset wakes the pump when the socket reports it.
    /// The count falls on the next pump pass, normally within one
    /// [`poll_interval`](ServerConfig::poll_interval) of that report.
    ///
    /// For a silently dead peer, the OCP.1 timeout is the active keepalive interval
    /// times the configured number of missed intervals since the last received bytes.
    /// The ticker and session poll schedules can be offset. Allow up to two poll
    /// intervals plus 1 ms of clock resolution after the timeout under normal scheduling.
    /// The configured default keepalive interval applies when the Controller has
    /// sent no keepalive or announces zero. If the active interval or the configured
    /// missed-interval count is zero, silence alone has no deadline.
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.sender.shared.open_sessions.load(Ordering::Relaxed)
    }

    /// A handle for sending completions to the device thread.
    #[must_use]
    pub fn completion_handle(&self) -> CompletionHandle {
        CompletionHandle(self.sender.clone())
    }

    /// A handle for sending external property changes to the device thread.
    #[must_use]
    pub fn injection_handle(&self) -> InjectionHandle {
        InjectionHandle(self.sender.clone())
    }
}

/// A bound OCP.1 listener, waiting for a device to drive.
///
/// [`Server::bind`] does everything that can fail before a device exists — binding the
/// socket, resolving port 0, starting the mDNS advertisement — so that a caller can learn
/// the real port and hand out a [`ServerHandle`] before committing its thread to
/// [`Server::serve`].
#[derive(Debug)]
pub struct Server {
    // Drop the advertisement first if the bound server is never served.
    advertisement: Option<AdvertisementGuard>,
    listener: TcpListener,
    handle: ServerHandle,
    commands: Receiver<RuntimeCommand>,
    config: ServerConfig,
}

impl Server {
    /// Binds the listener and, if configured, starts advertising it.
    ///
    /// # Errors
    ///
    /// [`ServerError::Config`] for an unusable buffer size, [`ServerError::Bind`] if the
    /// address is taken or unavailable, and [`ServerError::Discovery`] if the mDNS
    /// responder refuses the advertisement.
    pub fn bind(config: ServerConfig) -> Result<Server, ServerError> {
        if config.session_buffer < 64 {
            return Err(ServerError::Config(
                "session_buffer must hold at least one PDU header",
            ));
        }
        if config.max_connections == 0 {
            return Err(ServerError::Config("max_connections must be at least 1"));
        }
        if config.read_queue == 0 || config.write_queue == 0 || config.read_chunk == 0 {
            return Err(ServerError::Config("queue sizes must be at least 1"));
        }

        let listener = TcpListener::bind(config.bind).map_err(ServerError::Bind)?;
        listener.set_nonblocking(true).map_err(ServerError::Bind)?;
        let local_addr = listener.local_addr().map_err(ServerError::Bind)?;
        let (sender, commands) = CommandSender::channel(Shared::new(local_addr));

        // The advertisement carries the port that was *actually* bound, which is the whole
        // point of doing this after `bind` rather than from the config.
        let advertisement = config
            .advertise
            .as_ref()
            .map(|advertisement| {
                Advertiser::new(advertisement.config_for_port(local_addr.port())).start()
            })
            .transpose()?;

        Ok(Server {
            advertisement,
            listener,
            handle: ServerHandle { sender },
            commands,
            config,
        })
    }

    /// The address the listener bound. With port 0 in the config, this is the port the OS
    /// chose, and the one that was advertised.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.handle.local_addr()
    }

    /// A handle that can stop this server from any thread. Take it before [`Server::serve`].
    #[must_use]
    pub fn handle(&self) -> ServerHandle {
        self.handle.clone()
    }

    /// The live mDNS advertisement, if one was configured.
    #[must_use]
    pub fn advertisement(&self) -> Option<&AdvertisementGuard> {
        self.advertisement.as_ref()
    }

    /// The configuration this server was bound with.
    #[must_use]
    pub const fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Serves `device` on this thread until shutdown completes.
    ///
    /// Every session the server opens is closed with
    /// [`Device::close_session`](oca_device::Device::close_session) before this returns, so
    /// no lock, subscription or pending command outlives the call.
    ///
    /// # Errors
    ///
    /// [`ServerError::Io`] if a server thread cannot be started. A failure on any
    /// one connection closes that connection and is reflected in [`ServerStats`].
    pub fn serve(mut self, device: &mut Device<'_>) -> Result<ServerStats, ServerError> {
        let advertisement = self.advertisement.take();
        self.serve_with_withdrawal(device, move || drop(advertisement))
    }

    fn serve_with_withdrawal(
        self,
        device: &mut Device<'_>,
        withdraw: impl FnOnce() + Send + 'static,
    ) -> Result<ServerStats, ServerError> {
        let Server {
            listener,
            handle,
            commands,
            config,
            advertisement: _,
        } = self;
        let shared = handle.sender.shared;

        let acceptor = spawn_acceptor(listener, Arc::clone(&shared)).map_err(ServerError::Io)?;
        let _shutdown_on_unwind = RequestShutdownOnDrop(&shared);
        let ticker = spawn_ticker(Arc::clone(&shared), config.poll_interval, withdraw);
        if ticker.is_ok() {
            pump(device, &shared, &config, &commands);
        } else {
            // The failed spawn dropped the advertisement with its closure.
            shared.advance_shutdown(ShutdownPhase::Closing);
        }
        drop(commands);

        let _unused = acceptor.join();
        // The acceptor may have queued one last socket as the pump was exiting.
        shared.close_all_sockets();
        let _unused = ticker.map_err(ServerError::Io)?.join();
        shared.join_all();

        Ok(ServerStats {
            accepted: read(&shared.counters.accepted),
            rejected: read(&shared.counters.rejected),
            closed: read(&shared.counters.closed),
            bytes_in: read(&shared.counters.bytes_in),
            bytes_out: read(&shared.counters.bytes_out),
            pdus_out: read(&shared.counters.pdus_out),
            peer_timeouts: read(&shared.counters.peer_timeouts),
            framing_errors: read(&shared.counters.framing_errors),
        })
    }
}

/// Wakes the ticker to withdraw the advertisement if the device pump unwinds.
struct RequestShutdownOnDrop<'a>(&'a Shared);

impl Drop for RequestShutdownOnDrop<'_> {
    fn drop(&mut self) {
        self.0.advance_shutdown(ShutdownPhase::Requested);
    }
}

/// Everything the connection tasks need, and the one place the device is reachable from.
struct Pump<'a, 'd> {
    /// The single owner, borrowed by exactly one task at a time. Never held across an
    /// `await`, so the `RefCell` can only be contended by re-entrancy, and there is none.
    device: RefCell<&'a mut Device<'d>>,
    connections: Connections,
    shared: &'a Shared,
    clock: Clock,
    config: &'a ServerConfig,
}

/// The device thread: accept, dispatch, heartbeat, until shutdown.
fn pump(
    device: &mut Device<'_>,
    shared: &Arc<Shared>,
    config: &ServerConfig,
    commands: &Receiver<RuntimeCommand>,
) {
    let clock = Clock::start();
    let pump = Pump {
        device: RefCell::new(device),
        connections: RefCell::new(Vec::new()),
        shared,
        clock,
        config,
    };

    let waker = Waker::from(Arc::clone(shared));
    let mut context = Context::from_waker(&waker);
    // Declared after `pump` so the tasks — which borrow it — are dropped first.
    let mut tasks: Vec<Pin<Box<dyn Future<Output = ()> + '_>>> = Vec::new();
    let mut next_id: u64 = 0;
    let withdrawal_park = config
        .poll_interval
        .clamp(Duration::from_millis(1), MAX_PARK);

    loop {
        // Cleared *before* the pass, so a wake raised during it is kept, not lost.
        shared.clear_wake();
        shared.reap();

        while let Some(stream) = shared.take_accepted() {
            if shared.shutdown_phase() == ShutdownPhase::Closing {
                let _unused = stream.shutdown(Shutdown::Both);
                continue;
            }
            if tasks.len() >= config.max_connections {
                bump(&shared.counters.rejected, 1);
                if let Some(observer) = &config.observer {
                    observer.refused(stream.peer_addr().ok());
                }
                let _unused = stream.shutdown(Shutdown::Both);
                continue;
            }
            next_id = next_id.wrapping_add(1);
            match Conn::start(next_id, stream, shared, config, pump.clock.now()) {
                Ok(conn) => {
                    bump(&shared.counters.accepted, 1);
                    tasks.push(Box::pin(serve_connection(&pump, conn)));
                }
                Err(_) => bump(&shared.counters.rejected, 1),
            }
        }

        tasks.retain_mut(|task| task.as_mut().poll(&mut context).is_pending());

        let phase = shared.shutdown_phase();
        match phase {
            ShutdownPhase::Closing if tasks.is_empty() => return,
            ShutdownPhase::Running | ShutdownPhase::Requested if pump_commands(&pump, commands) => {
                continue;
            }
            _ => {}
        }
        // The ticker is waiting for the responder during withdrawal. Wake the
        // pump at the configured interval to keep session timers running.
        let park = if phase == ShutdownPhase::Requested {
            withdrawal_park
        } else {
            MAX_PARK
        };
        shared.wait_for_wake(park);
    }
}

/// Gives connections and runtime commands a turn on each pass. If this batch reaches
/// the limit, poll connections again and then check for more commands before sleeping.
fn pump_commands(pump: &Pump<'_, '_>, commands: &Receiver<RuntimeCommand>) -> bool {
    let mut device = pump.device.borrow_mut();
    let mut router = Router::new(&pump.connections, pump.shared);
    for _ in 0..RUNTIME_COMMAND_BATCH {
        let Ok(command) = commands.try_recv() else {
            return false;
        };
        command.apply(&mut device, &mut router);
    }
    true
}

/// One connection, from the first byte to the last.
///
/// This is an `async` block for one reason: the [`Session`] it creates borrows `buffer`
/// for the whole connection, and only a coroutine gives that borrow a scope that ends when
/// the connection does. Nothing here awaits real I/O.
async fn serve_connection(pump: &Pump<'_, '_>, conn: Conn) {
    let buffer_len = pump.config.session_buffer;
    let mut buffer = vec![0u8; buffer_len].into_boxed_slice();

    let id = pump.device.borrow_mut().open_session();
    let mut session = Session::new(id, &mut buffer, pump.config.keepalive, pump.clock.now());
    pump.connections.borrow_mut().push((id, conn.handle()));
    pump.shared.open_sessions.fetch_add(1, Ordering::Relaxed);
    if let Some(observer) = &pump.config.observer {
        observer.connected(conn.id(), conn.peer(), id);
    }

    let tick_ms = u64::try_from(pump.config.poll_interval.as_millis()).unwrap_or(u64::MAX);
    let mut reason = None;

    loop {
        match NextEvent::new(&conn, pump.shared, &pump.clock, tick_ms).await {
            Event::Closed => break,
            Event::Bytes(bytes) => {
                let now = pump.clock.now();
                let mut router = Router::new(&pump.connections, pump.shared);
                let disposition =
                    pump.device
                        .borrow_mut()
                        .feed(&mut session, &bytes, now, &mut router);
                if let Disposition::Close(why) = disposition {
                    reason = Some(why);
                    break;
                }
            }
            Event::Tick => {
                let now = pump.clock.now();
                let mut router = Router::new(&pump.connections, pump.shared);
                let disposition = pump
                    .device
                    .borrow_mut()
                    .poll(&mut session, now, &mut router);
                if let Disposition::Close(why) = disposition {
                    reason = Some(why);
                    break;
                }
            }
        }
    }

    finish(pump, id, conn, reason, session.stats());
}

/// The one teardown path, reached from *every* way a connection can end: a peer that
/// closed, a peer that vanished mid-PDU, a framing error, a dead-peer timeout, a write
/// failure, an overflowing write queue, or server shutdown.
///
/// AES70-1 §26 rule 9 and AES70-3 §6.4.2 require both halves of
/// [`Device::close_session`] — locks *and* subscriptions — and a controller that dies
/// holding a total lock would otherwise brick that object until reboot.
fn finish(
    pump: &Pump<'_, '_>,
    id: SessionId,
    conn: Conn,
    reason: Option<CloseReason>,
    stats: SessionStats,
) {
    let _released = pump.device.borrow_mut().close_session(id);
    pump.shared.open_sessions.fetch_sub(1, Ordering::Relaxed);
    if let Some(observer) = &pump.config.observer {
        observer.disconnected(conn.id(), id, reason, stats);
    }
    pump.connections
        .borrow_mut()
        .retain(|(session, _)| *session != id);
    conn.close(pump.shared);
    bump(&pump.shared.counters.closed, 1);
    match reason {
        Some(CloseReason::PeerTimeout) => bump(&pump.shared.counters.peer_timeouts, 1),
        Some(CloseReason::Framing(_)) => bump(&pump.shared.counters.framing_errors, 1),
        None => {}
    }
}

/// Accepts connections until shutdown, handing each socket to the device thread.
///
/// Nothing here can panic on peer behaviour: an `accept` error is counted as "try again",
/// and a socket that cannot be set up is dropped, which closes it.
fn spawn_acceptor(
    listener: TcpListener,
    shared: Arc<Shared>,
) -> io::Result<thread::JoinHandle<()>> {
    thread::Builder::new().spawn(move || {
        while shared.shutdown_phase() != ShutdownPhase::Closing {
            match listener.accept() {
                Ok((stream, _peer)) => shared.push_accepted(stream),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if shared.wait_until_shutdown(ShutdownPhase::Closing, ACCEPT_POLL) {
                        break;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                // A per-connection failure (a peer that reset between the SYN and the
                // accept, a momentarily exhausted fd table) must never kill the listener.
                Err(_) => {
                    if shared.wait_until_shutdown(ShutdownPhase::Closing, ACCEPT_POLL) {
                        break;
                    }
                }
            }
        }
    })
}

/// Wakes the device thread every `interval`, so heartbeats go out to a silent peer and a
/// dead one is noticed. `Device::feed` deliberately does not heartbeat; `Device::poll`
/// owns that, and this is what calls it.
fn spawn_ticker(
    shared: Arc<Shared>,
    interval: Duration,
    withdraw: impl FnOnce() + Send + 'static,
) -> io::Result<thread::JoinHandle<()>> {
    let interval = interval.max(Duration::from_millis(1));
    thread::Builder::new().spawn(move || {
        while !shared.wait_until_shutdown(ShutdownPhase::Requested, interval) {
            shared.wake();
        }
        // The acceptor and the device pump can keep serving Controllers during this wait.
        withdraw();
        shared.advance_shutdown(ShutdownPhase::Closing);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::mpsc;

    use oca_classes::manual::subscription::Subscriptions;
    use oca_classes::{OcaBlock, OcaDeviceManager, OcaSubscriptionManager, OcaSwitch};
    use oca_codec::{Encode, Message, Ocp1Command, Ocp1Parameters, Pdu, PduRef, Reader};
    use oca_core::{Node, OcaObject, Role};
    use oca_device::{DeviceBuffers, SubscriptionRegistry, RECOMMENDED_DEVICE_BUFFER};
    use oca_types::{EventId, Handle, MethodId, ONo, OcaStatus, PropertyId};

    const TIMEOUT: Duration = Duration::from_secs(2);
    const SWITCH: ONo = ONo::new(4096);

    struct PausedWithdrawal {
        handle: ServerHandle,
        started: Receiver<()>,
        release: mpsc::Sender<()>,
        worker: thread::JoinHandle<Result<ServerStats, ServerError>>,
    }

    impl PausedWithdrawal {
        fn start(config: ServerConfig) -> Self {
            let server = Server::bind(config).unwrap();
            let handle = server.handle();
            let (withdrawing, started) = mpsc::channel();
            let (release, finish) = mpsc::channel();
            let worker = thread::spawn(move || {
                with_test_device(|device| {
                    server.serve_with_withdrawal(device, move || {
                        if withdrawing.send(()).is_ok() {
                            let _ = finish.recv();
                        }
                    })
                })
            });
            Self {
                handle,
                started,
                release,
                worker,
            }
        }

        fn connect(&self) -> TcpStream {
            let stream = TcpStream::connect_timeout(&self.handle.local_addr(), TIMEOUT)
                .expect("listener closed before advertisement withdrawal completed");
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            stream
        }

        fn request_shutdown(&self) {
            self.handle.shutdown();
            self.started
                .recv_timeout(TIMEOUT)
                .expect("withdrawal never started");
        }

        fn finish(self) -> ServerStats {
            self.release.send(()).unwrap();
            self.worker.join().unwrap().unwrap()
        }
    }

    #[test]
    fn serves_late_controller_until_advertisement_withdrawal_completes() {
        const KEEPALIVE: [u8; 12] = [0x3b, 0, 4, 0, 0, 0, 11, 4, 0, 1, 0, 1];
        let exchange_keepalive = |controller: &mut TcpStream| {
            controller.write_all(&KEEPALIVE).unwrap();
            let mut reply = [0; KEEPALIVE.len()];
            controller.read_exact(&mut reply).unwrap();
            assert_eq!(reply, KEEPALIVE);
        };
        let server = PausedWithdrawal::start(ServerConfig::new(([127, 0, 0, 1], 0).into()));
        let handle = server.handle.clone();
        let addr = handle.local_addr();

        let mut existing = server.connect();
        exchange_keepalive(&mut existing);
        server.request_shutdown();
        let mut controller = server.connect();
        exchange_keepalive(&mut controller);
        exchange_keepalive(&mut existing);

        let stats = server.finish();
        assert_eq!(stats.closed, 2);
        assert_eq!(handle.session_count(), 0);
        assert_eq!(
            TcpStream::connect_timeout(&addr, TIMEOUT)
                .unwrap_err()
                .kind(),
            io::ErrorKind::ConnectionRefused
        );
    }

    #[test]
    fn delivers_injected_property_changes_during_withdrawal() {
        let server = PausedWithdrawal::start(ServerConfig::new(([127, 0, 0, 1], 0).into()));
        let injection = server.handle.injection_handle();
        let mut controller = server.connect();
        // AddSubscription2 for the Switch's PropertyChanged event with normal delivery.
        let command = Ocp1Command::new(
            true,
            Handle::new(1),
            ONo::new(4),
            MethodId::new(3, 8),
            Ocp1Parameters::new(3, &[0, 0, 0x10, 0, 0, 1, 0, 1, 1, 0, 0]).unwrap(),
        );
        controller
            .write_all(
                PduRef::single(&command)
                    .encode_to_slice(&mut [0; 64])
                    .unwrap(),
            )
            .unwrap();
        let bytes = read_non_keepalive(&mut controller);
        let response = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
        let Message::Response(response) = response.messages().next().unwrap().unwrap() else {
            panic!("expected an AddSubscription2 response");
        };
        assert_eq!(
            (response.handle, response.status),
            (Handle::new(1), OcaStatus::Ok)
        );

        server.request_shutdown();
        let position = PropertyId::new(4, 1);
        let receipt = injection
            .inject_property_changed(SWITCH, position, &[0, 2])
            .expect("withdrawal rejected an injection while the session was open");
        assert_eq!(receipt.recv_timeout(TIMEOUT).unwrap().unwrap().delivered, 1);
        let bytes = read_non_keepalive(&mut controller);
        let notification = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
        let Message::Notification2(event) = notification.messages().next().unwrap().unwrap() else {
            panic!("expected a PropertyChanged notification");
        };
        assert_eq!((event.emitter, event.event), (SWITCH, EventId::new(1, 1)));
        assert_eq!(event.data, [0, 4, 0, 1, 0, 2, 1]);

        server.finish();
        assert!(matches!(
            injection.inject_property_changed(SWITCH, position, &[0, 1]),
            Err(RuntimeStopped)
        ));
    }

    #[test]
    fn keeps_ticking_silent_controller_during_withdrawal() {
        let mut config = ServerConfig::new(([127, 0, 0, 1], 0).into());
        config.poll_interval = Duration::from_millis(10);
        config.keepalive.interval_ms = 80;
        config.keepalive.missed_intervals = 0;
        let server = PausedWithdrawal::start(config);
        server.request_shutdown();
        let mut controller = server.connect();

        const KEEPALIVE: [u8; 14] = [0x3b, 0, 4, 0, 0, 0, 13, 4, 0, 1, 0, 0, 0, 80];
        let mut heartbeat = [0; KEEPALIVE.len()];
        controller.read_exact(&mut heartbeat).unwrap();
        assert_eq!(heartbeat, KEEPALIVE);

        // A healthy pump has ample time to tick the next 60 ms heartbeat. With
        // the ticker blocked and a silent Controller, a 250 ms park misses it.
        controller
            .set_read_timeout(Some(Duration::from_millis(180)))
            .unwrap();
        controller
            .read_exact(&mut heartbeat)
            .expect("heartbeat was delayed while withdrawal was paused");
        assert_eq!(heartbeat, KEEPALIVE);
        server.finish();
    }

    fn read_non_keepalive(controller: &mut TcpStream) -> Vec<u8> {
        for _ in 0..4 {
            let mut prefix = [0; 7];
            controller.read_exact(&mut prefix).unwrap();
            let size = u32::from_be_bytes(prefix[3..].try_into().unwrap()) as usize;
            let mut bytes = prefix.to_vec();
            bytes.resize(size + 1, 0);
            controller.read_exact(&mut bytes[7..]).unwrap();
            if bytes[7] != 4 {
                return bytes;
            }
        }
        panic!("received only keep-alives");
    }

    #[test]
    fn stopping_one_server_drops_its_advertisement_guard() {
        let bind = SocketAddr::from(([127, 0, 0, 1], 0));
        let start = |name| {
            Server::bind(ServerConfig::new(bind).advertising(Advertisement::new(name))).unwrap()
        };
        let a = start(format!("Guard test A {}", std::process::id()));
        let b = start(format!("Guard test B {}", std::process::id()));
        let a_guard = a.advertisement().unwrap();
        let b_guard = b.advertisement().unwrap();
        assert_eq!(a_guard.port(), a.local_addr().port());
        assert_eq!(b_guard.port(), b.local_addr().port());
        assert_ne!(a_guard.port(), b_guard.port());
        let monitor_a = a_guard.monitor().clone();
        let monitor_b = b_guard.monitor().clone();
        assert!(!monitor_a.is_disconnected());
        assert!(!monitor_b.is_disconnected());

        a.handle().shutdown();
        with_test_device(|device| a.serve(device)).unwrap();

        // The daemon closes its event channel after sending goodbyes. No multicast
        // reception is needed for this check.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !monitor_a.is_disconnected() {
            let remaining = deadline
                .checked_duration_since(std::time::Instant::now())
                .expect("the stopped server left its mDNS daemon running");
            let _event = monitor_a.recv_timeout(remaining);
        }
        assert!(!monitor_b.is_disconnected());
    }

    fn with_test_device<R>(run: impl FnOnce(&mut Device<'_>) -> R) -> R {
        let registry: SubscriptionRegistry = SubscriptionRegistry::new();
        let mut manager = OcaDeviceManager::new();
        let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
        let mut root = OcaBlock::root_block();
        let mut switch = OcaSwitch::new(SWITCH, Role::new("Switch"), ONo::new(100), true);
        switch.position_max = 2;
        switch.position_names.clear();
        for name in ["Off", "On"] {
            switch
                .position_names
                .push(oca_classes::storage::Text::new(name))
                .unwrap();
        }
        let mut objects: [&mut dyn OcaObject; 4] =
            [&mut manager, &mut subscriptions, &mut root, &mut switch];
        let mut nodes = [Node::UNSET; 4];
        let mut storage = [0; RECOMMENDED_DEVICE_BUFFER];
        let buffers = DeviceBuffers::split(&mut storage).unwrap();
        let mut device = Device::build(&mut nodes, &mut objects, &registry, buffers).unwrap();
        run(&mut device)
    }
}
