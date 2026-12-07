//! Cross-thread plumbing: the wake signal, the accept queue, the live-socket table and
//! the I/O-thread reaper.
//!
//! Everything the blocking I/O threads and the device thread share lives here, behind one
//! [`Arc`]. There is exactly one condition variable: the device thread waits on it for
//! "something happened", and the acceptor and ticker wait for their shutdown phase
//! or their interval to elapse.

use std::collections::VecDeque;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::Wake;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use oca_device::Millis;

/// The monotonic clock the runtime's [`Millis`] timestamps come from.
///
/// `oca-device` has no clock by design (it is `no_std` and must run on a bare-metal
/// target), so the conversion from real time happens here, at the transport boundary, and
/// nowhere else. The epoch is this clock's construction; only differences matter.
#[derive(Debug)]
pub(crate) struct Clock {
    epoch: Instant,
}

impl Clock {
    /// Starts a clock whose zero is now.
    pub(crate) fn start() -> Clock {
        Clock {
            epoch: Instant::now(),
        }
    }

    /// Milliseconds since this clock started, saturating rather than wrapping.
    pub(crate) fn now(&self) -> Millis {
        let elapsed = self.epoch.elapsed().as_millis();
        Millis::new(u64::try_from(elapsed).unwrap_or(u64::MAX))
    }
}

/// The counters [`ServerStats`](crate::server::ServerStats) is snapshotted from.
#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub(crate) accepted: AtomicU64,
    pub(crate) rejected: AtomicU64,
    pub(crate) closed: AtomicU64,
    pub(crate) bytes_in: AtomicU64,
    pub(crate) bytes_out: AtomicU64,
    pub(crate) pdus_out: AtomicU64,
    pub(crate) peer_timeouts: AtomicU64,
    pub(crate) framing_errors: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ShutdownPhase {
    #[default]
    Running,
    Requested,
    Closing,
}

/// The state the condition variable guards.
#[derive(Debug, Default)]
struct Flags {
    /// Set by any producer; cleared by the device thread before each polling pass.
    woken: bool,
    shutdown: ShutdownPhase,
}

/// Everything shared between the device thread and the blocking I/O threads.
#[derive(Debug)]
pub(crate) struct Shared {
    flags: Mutex<Flags>,
    condvar: Condvar,
    local_addr: SocketAddr,
    /// Sockets the acceptor has taken but the device thread has not yet turned into tasks.
    accepted: Mutex<VecDeque<TcpStream>>,
    /// A clone of every live connection's socket, so shutdown can unblock its reader.
    live: Mutex<Vec<(u64, TcpStream)>>,
    /// Reader and writer threads, joined once they finish.
    threads: Mutex<Vec<JoinHandle<()>>>,
    pub(crate) counters: Counters,
    /// The device thread updates this gauge as sessions open and close.
    pub(super) open_sessions: AtomicUsize,
    pub(super) in_flight_injections: AtomicUsize,
}

impl Shared {
    /// Creates the shared state for a listener already bound to `local_addr`.
    pub(crate) fn new(local_addr: SocketAddr) -> Arc<Shared> {
        Arc::new(Shared {
            flags: Mutex::new(Flags::default()),
            condvar: Condvar::new(),
            local_addr,
            accepted: Mutex::new(VecDeque::new()),
            live: Mutex::new(Vec::new()),
            threads: Mutex::new(Vec::new()),
            counters: Counters::default(),
            open_sessions: AtomicUsize::new(0),
            in_flight_injections: AtomicUsize::new(0),
        })
    }

    /// The address the listener actually bound, which is what port 0 resolved to.
    pub(crate) const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Wakes the device thread (and the ticker) without changing any other state.
    pub(crate) fn wake(&self) {
        if let Ok(mut flags) = self.flags.lock() {
            flags.woken = true;
        }
        self.condvar.notify_all();
    }

    /// Advances shutdown and wakes everything waiting.
    pub(super) fn advance_shutdown(&self, phase: ShutdownPhase) {
        if let Ok(mut flags) = self.flags.lock() {
            if flags.shutdown < phase {
                flags.shutdown = phase;
            }
            flags.woken = true;
        }
        self.condvar.notify_all();
    }

    /// The current shutdown phase.
    pub(super) fn shutdown_phase(&self) -> ShutdownPhase {
        self.flags
            .lock()
            .map_or(ShutdownPhase::Closing, |flags| flags.shutdown)
    }

    /// Clears the wake latch. Called *before* a polling pass, so a wake raised during the
    /// pass is not lost.
    pub(crate) fn clear_wake(&self) {
        if let Ok(mut flags) = self.flags.lock() {
            flags.woken = false;
        }
    }

    /// Blocks the device thread until something wakes it.
    ///
    /// `timeout` bounds the wait so that a lost wake degrades into latency rather than a
    /// hang — nothing in this crate relies on it firing.
    pub(crate) fn wait_for_wake(&self, timeout: Duration) {
        let Ok(flags) = self.flags.lock() else {
            return;
        };
        let _unused = self
            .condvar
            .wait_timeout_while(flags, timeout, |flags| !flags.woken);
    }

    /// Sleeps up to `timeout`, returning `true` if shutdown has reached this phase.
    pub(super) fn wait_until_shutdown(&self, phase: ShutdownPhase, timeout: Duration) -> bool {
        let Ok(flags) = self.flags.lock() else {
            return true;
        };
        match self
            .condvar
            .wait_timeout_while(flags, timeout, |flags| flags.shutdown < phase)
        {
            Ok((flags, _)) => flags.shutdown >= phase,
            Err(_) => true,
        }
    }

    /// Hands a freshly accepted socket to the device thread.
    pub(crate) fn push_accepted(&self, stream: TcpStream) {
        if let Ok(mut queue) = self.accepted.lock() {
            queue.push_back(stream);
        }
        self.wake();
    }

    /// Takes the next accepted socket, if any.
    pub(crate) fn take_accepted(&self) -> Option<TcpStream> {
        self.accepted.lock().ok()?.pop_front()
    }

    /// Records a live connection's socket so shutdown can close it out from under its
    /// blocked reader thread.
    pub(crate) fn register_socket(&self, id: u64, socket: TcpStream) {
        if let Ok(mut live) = self.live.lock() {
            live.push((id, socket));
        }
    }

    /// Forgets a connection's socket, and shuts it down on the way out.
    pub(crate) fn close_socket(&self, id: u64) {
        let Ok(mut live) = self.live.lock() else {
            return;
        };
        let mut index = 0;
        while index < live.len() {
            if live[index].0 == id {
                let (_, socket) = live.remove(index);
                let _unused = socket.shutdown(Shutdown::Both);
            } else {
                index += 1;
            }
        }
    }

    /// Shuts every live socket down, unblocking every reader and writer thread.
    pub(crate) fn close_all_sockets(&self) {
        if let Ok(mut live) = self.live.lock() {
            for (_, socket) in live.drain(..) {
                let _unused = socket.shutdown(Shutdown::Both);
            }
        }
        if let Ok(mut queue) = self.accepted.lock() {
            for socket in queue.drain(..) {
                let _unused = socket.shutdown(Shutdown::Both);
            }
        }
    }

    /// Tracks an I/O thread so it can be reaped rather than detached.
    pub(crate) fn track(&self, handle: JoinHandle<()>) {
        if let Ok(mut threads) = self.threads.lock() {
            threads.push(handle);
        }
    }

    /// Joins every I/O thread that has already finished. Never blocks.
    pub(crate) fn reap(&self) {
        let Ok(mut threads) = self.threads.lock() else {
            return;
        };
        let mut index = 0;
        while index < threads.len() {
            if threads[index].is_finished() {
                let _unused = threads.remove(index).join();
            } else {
                index += 1;
            }
        }
    }

    /// Joins every remaining I/O thread. Called only after every socket is shut down, so
    /// each thread is already on its way out.
    pub(crate) fn join_all(&self) {
        let handles = match self.threads.lock() {
            Ok(mut threads) => core::mem::take(&mut *threads),
            Err(_) => Vec::new(),
        };
        for handle in handles {
            let _unused = handle.join();
        }
    }
}

impl Wake for Shared {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        Shared::wake(self);
    }
}

/// Adds `count` to a counter, saturating.
pub(crate) fn bump(counter: &AtomicU64, count: u64) {
    counter.fetch_add(count, Ordering::Relaxed);
}

/// Reads a counter.
pub(crate) fn read(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}
