//! One TCP connection: its two blocking I/O threads, the event source the device task
//! awaits, and the [`Transmit`] implementation that routes PDUs back onto sockets.

use std::cell::{Cell, RefCell};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError};
use std::sync::{mpsc, Arc};
use std::{io, thread};

use oca_device::oca_core::SessionId;
use oca_device::{Millis, Transmit};

use super::shared::{bump, Clock, Shared, ShutdownPhase};
use super::write_queue::WriteQueue;
use super::ServerConfig;

/// "Tear this connection down", set by whichever of the four threads notices first.
///
/// I/O threads hold the flag independently. Only the device thread holds a
/// [`ConnHandle`], whose drop wakes a writer waiting for output.
pub(crate) type Kill = Arc<AtomicBool>;

/// Marks a connection for teardown.
fn kill(flag: &Kill) {
    flag.store(true, Ordering::Relaxed);
}

/// The half of a connection that other sessions' notifications need to reach.
///
/// Lives on the device thread and in the connection table, and nowhere else: dropping it
/// is what tells the writer thread to finish.
#[derive(Debug)]
pub(crate) struct ConnHandle {
    /// Bounded, so the device thread never blocks behind a slow peer.
    writer: Arc<WriteQueue>,
    /// Shared with both I/O threads, which is why it is behind its own `Arc`.
    kill: Kill,
}

impl Drop for ConnHandle {
    fn drop(&mut self) {
        self.writer.close();
    }
}

/// One connection, as the device thread sees it.
#[derive(Debug)]
pub(crate) struct Conn {
    id: u64,
    peer: SocketAddr,
    /// Bytes from the reader thread. Disconnection of the sender is end-of-stream.
    inbound: Receiver<Vec<u8>>,
    handle: Arc<ConnHandle>,
    socket: TcpStream,
    /// When [`Device::poll`](oca_device::Device::poll) last ran for this session.
    last_tick: Cell<Millis>,
}

impl Conn {
    /// The routable half, registered in the connection table under this session's id.
    pub(crate) fn handle(&self) -> Arc<ConnHandle> {
        Arc::clone(&self.handle)
    }

    /// This connection's ordinal, counted from the first the server accepted.
    pub(crate) const fn id(&self) -> u64 {
        self.id
    }

    /// The peer's address, as `accept` reported it.
    pub(crate) const fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// Takes a socket the acceptor produced and starts its two I/O threads.
    ///
    /// Both threads are *tracked* rather than detached: [`Shared::reap`] joins them once
    /// they finish, so a long-lived server does not accumulate zombie threads.
    ///
    /// # Errors
    ///
    /// An error cloning the socket or starting either I/O thread.
    pub(crate) fn start(
        id: u64,
        stream: TcpStream,
        shared: &Arc<Shared>,
        config: &ServerConfig,
        now: Millis,
    ) -> io::Result<Conn> {
        // A socket the peer reset between the SYN and the accept has no peer address, and
        // there is nothing to serve on it.
        let peer = stream.peer_addr()?;
        // Nagle would sit on a 12-byte keep-alive for 40 ms; AES70 Explorer blocks on that
        // exact PDU before it will send a single command.
        let _unused = stream.set_nodelay(true);
        let _unused = stream.set_write_timeout(config.write_timeout);

        let read_socket = stream.try_clone()?;
        let write_socket = stream.try_clone()?;
        let registry_socket = stream.try_clone()?;

        let (inbound_tx, inbound) = mpsc::sync_channel::<Vec<u8>>(config.read_queue);
        let outbound = Arc::new(WriteQueue::new(config.write_queue));
        let flag: Kill = Arc::new(AtomicBool::new(false));
        let handle = Arc::new(ConnHandle {
            writer: Arc::clone(&outbound),
            kill: Arc::clone(&flag),
        });

        let reader_shared = Arc::clone(shared);
        let reader_flag = Arc::clone(&flag);
        let chunk = config.read_chunk;
        shared.track(thread::Builder::new().spawn(move || {
            read_loop(read_socket, inbound_tx, &reader_shared, &reader_flag, chunk);
        })?);

        let writer_shared = Arc::clone(shared);
        let writer_flag = Arc::clone(&flag);
        let writer_thread = thread::Builder::new()
            .spawn(move || {
                write_loop(write_socket, &outbound, &writer_shared, &writer_flag);
            })
            .inspect_err(|_| {
                // Wake the already-started reader even if the peer has sent nothing.
                let _unused = stream.shutdown(Shutdown::Both);
            })?;
        shared.track(writer_thread);
        shared.register_socket(id, registry_socket);

        Ok(Conn {
            id,
            peer,
            inbound,
            handle,
            socket: stream,
            last_tick: Cell::new(now),
        })
    }

    /// Tears the connection down: shuts the socket so both I/O threads unblock, and drops
    /// this connection out of the live table.
    ///
    /// Deliberately does **not** join the I/O threads: joining a writer that is blocked on
    /// a wedged peer would stall the device thread, and with it every other session.
    /// [`Shared::reap`] collects them later.
    pub(crate) fn close(self, shared: &Shared) {
        kill(&self.handle.kill);
        let _unused = self.socket.shutdown(Shutdown::Both);
        shared.close_socket(self.id);
    }
}

/// What a connection task woke up for.
#[derive(Debug)]
pub(crate) enum Event {
    /// Bytes off the wire, to be fed to the runtime.
    Bytes(Vec<u8>),
    /// The heartbeat timer: run [`Device::poll`](oca_device::Device::poll).
    Tick,
    /// The peer closed, the socket failed, or the server is shutting down.
    Closed,
}

/// The future a connection task awaits: the next thing that needs doing on this socket.
///
/// # Why it never registers the waker
///
/// This future is only ever driven by [`Server::serve`](super::Server::serve)'s scheduler, which re-polls **every**
/// task whenever *anything* wakes it — a reader thread that queued bytes, a writer thread
/// that failed, the ticker, or a shutdown. A per-future waker registration would buy
/// nothing at the connection counts an AES70 device sees, and a missed registration is a
/// hang, so there is deliberately nothing to get wrong here. `Pending` is only ever
/// returned when a wake is guaranteed to follow: the ticker alone guarantees one every
/// `poll_interval`.
#[derive(Debug)]
pub(crate) struct NextEvent<'a> {
    conn: &'a Conn,
    shared: &'a Shared,
    clock: &'a Clock,
    tick_ms: u64,
}

impl<'a> NextEvent<'a> {
    /// Waits for the next event on `conn`.
    pub(crate) const fn new(
        conn: &'a Conn,
        shared: &'a Shared,
        clock: &'a Clock,
        tick_ms: u64,
    ) -> NextEvent<'a> {
        NextEvent {
            conn,
            shared,
            clock,
            tick_ms,
        }
    }
}

impl core::future::Future for NextEvent<'_> {
    type Output = Event;

    fn poll(
        self: core::pin::Pin<&mut Self>,
        _cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<Event> {
        use core::task::Poll;

        if self.shared.shutdown_phase() == ShutdownPhase::Closing
            || self.conn.handle.kill.load(Ordering::Relaxed)
        {
            return Poll::Ready(Event::Closed);
        }
        // The heartbeat is checked before the inbound queue so that a peer saturating the
        // link cannot starve the device's own keep-alive — AES70.js drops a device that
        // has been silent for three intervals regardless of how busy it was.
        let now = self.clock.now();
        if now.since(self.conn.last_tick.get()) >= self.tick_ms {
            self.conn.last_tick.set(now);
            return Poll::Ready(Event::Tick);
        }
        match self.conn.inbound.try_recv() {
            Ok(bytes) => Poll::Ready(Event::Bytes(bytes)),
            Err(TryRecvError::Disconnected) => Poll::Ready(Event::Closed),
            Err(TryRecvError::Empty) => Poll::Pending,
        }
    }
}

/// The connection table the notification fan-out routes through.
pub(crate) type Connections = RefCell<Vec<(SessionId, Arc<ConnHandle>)>>;

/// The [`Transmit`] the device runtime writes every outbound PDU into.
///
/// # Why it cannot block
///
/// `transmit` is called from inside `Device::feed`, with the device borrowed, on the one
/// thread that serves every session. A blocking write here would let a single peer that
/// has stopped reading stall the dispatch of every other connection. The PDU is appended
/// to that connection's bounded queue of TCP write buffers. If the queue cannot accept
/// the PDU, AES70-1 §9.2.3 calls for dropping the subscriber. The connection is marked
/// for teardown without changing the command's status.
#[derive(Debug)]
pub(crate) struct Router<'a> {
    connections: &'a Connections,
    shared: &'a Shared,
}

impl<'a> Router<'a> {
    /// Routes onto `connections`.
    pub(crate) const fn new(connections: &'a Connections, shared: &'a Shared) -> Router<'a> {
        Router {
            connections,
            shared,
        }
    }
}

impl Transmit for Router<'_> {
    fn transmit(&mut self, session: SessionId, pdu: &[u8]) {
        let Ok(table) = self.connections.try_borrow() else {
            return;
        };
        let Some((_, handle)) = table.iter().find(|(id, _)| *id == session) else {
            // A notification aimed at a session whose connection has already gone. Not an
            // error: `close_session` sweeps the subscriptions, but a fan-out already in
            // flight can still name it.
            return;
        };
        if handle.kill.load(Ordering::Relaxed) {
            return;
        }
        if handle.writer.push(pdu) {
            bump(&self.shared.counters.pdus_out, 1);
        } else {
            kill(&handle.kill);
            self.shared.wake();
        }
    }
}

/// Reads the socket until it ends, forwarding every chunk to the device thread.
fn read_loop(
    mut socket: TcpStream,
    inbound: SyncSender<Vec<u8>>,
    shared: &Shared,
    flag: &Kill,
    chunk: usize,
) {
    let mut buffer = vec![0u8; chunk];
    loop {
        match socket.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                bump(&shared.counters.bytes_in, count as u64);
                let Some(bytes) = buffer.get(..count) else {
                    break;
                };
                // A bounded queue: when the device thread is behind, this send blocks and
                // the TCP receive window closes, which is the back-pressure the peer
                // should see. It is not a reason to drop bytes.
                if inbound.send(bytes.to_vec()).is_err() {
                    break;
                }
                shared.wake();
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    // Dropping `inbound` is what the task reads as end-of-stream.
    drop(inbound);
    kill(flag);
    shared.wake();
}

/// Writes queued TCP buffers until the queue closes or the socket fails.
fn write_loop(mut socket: TcpStream, outbound: &WriteQueue, shared: &Shared, flag: &Kill) {
    while let Some(bytes) = outbound.pop() {
        if socket.write_all(&bytes).is_err() {
            kill(flag);
            shared.wake();
            return;
        }
        bump(&shared.counters.bytes_out, bytes.len() as u64);
    }
}
