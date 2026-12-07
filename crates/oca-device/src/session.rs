//! One control connection's state: [`Session`].

use core::fmt;

use oca_codec::FrameReader;
use oca_core::SessionId;

use crate::keepalive::{KeepAlive, KeepAliveConfig};
use crate::time::Millis;

/// Counters for one control session. Diagnostic only; nothing branches on them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SessionStats {
    /// Whole PDUs reassembled from the stream.
    pub pdus: u32,
    /// Command messages dispatched. A batched PDU contributes one per message.
    pub commands: u32,
    /// Responses sent during feed. Deferred responses are routed by session ID after
    /// dispatch, without borrowing this session or updating its counters.
    pub responses: u32,
    /// Keep-alives received from the peer.
    pub keepalives_rx: u32,
    /// Keep-alives sent to the peer, replies included.
    pub keepalives_tx: u32,
    /// Well-framed PDUs whose contents did not decode, and were skipped.
    pub malformed: u32,
    /// Well-formed PDUs a device has no business receiving — responses and notifications —
    /// which were ignored.
    pub ignored: u32,
    /// Largest `PduSize` the peer declared on this session, accepted or not.
    ///
    /// The one counter here that is not merely interesting. ADR-0007 derives the framing
    /// buffer from the object count, on the strength of one capture of what AES70.js
    /// batches; this is the same quantity measured against a real tree, and the conformance
    /// harness fails the run when it eats into the derivation's safety factor. See
    /// [`Session::max_pdu_size`].
    ///
    /// A `PduSize` too large to accept is recorded too, from the declared header field —
    /// otherwise the one number that proves the buffer is too small would be the one number
    /// the counter could never show. The PDU itself is still refused, terminally.
    pub largest_pdu: u32,
}

impl SessionStats {
    /// Records a `PduSize` the peer declared, keeping the largest.
    pub(crate) fn note_pdu_size(&mut self, pdu_size: u32) {
        self.largest_pdu = self.largest_pdu.max(pdu_size);
    }
}

/// One control connection, as the device runtime sees it.
///
/// # What it is, and what it deliberately is not
///
/// A session is an identity, a reassembly buffer and a heartbeat — nothing more. It is not
/// a socket, holds no lock state (that lives per object, keyed by
/// [`SessionId`]) and holds no subscriptions (those live in the
/// registry, keyed the same way). That is what lets one [`Device`](crate::Device) serve
/// many connections while the connections themselves stay in the transport.
///
/// # Buffer
///
/// The reassembly buffer is caller-supplied, so there is no allocation and the largest
/// acceptable PDU is an explicit decision. It must be at least as large as the biggest PDU
/// the peer will send: AES70 Explorer batches up to 64 KiB, one observed capture carried 21
/// commands in a single PDU, and a `PduSize` larger than the buffer is reported as a
/// terminal framing error rather than stalling forever. See
/// [`RECOMMENDED_SESSION_BUFFER`].
///
/// # Lifecycle
///
/// ```text
/// let id = device.open_session();
/// let mut session = Session::new(id, &mut buf, KeepAliveConfig::DEFAULT, now);
/// … device.feed(&mut session, bytes, now, &mut transport) …
/// … device.poll(&mut session, now, &mut transport) …
/// device.close_session(id);        // drops locks, subscriptions and pending commands
/// ```
pub struct Session<'buf> {
    id: SessionId,
    framer: FrameReader<'buf>,
    keepalive: KeepAlive,
    stats: SessionStats,
}

/// A reassembly buffer size that comfortably holds anything AES70 Explorer sends.
pub const RECOMMENDED_SESSION_BUFFER: usize = 65_536;

impl<'buf> Session<'buf> {
    /// Opens a session on `buffer`, with the heartbeat clock starting at `now`.
    ///
    /// `id` should come from [`Device::open_session`](crate::Device::open_session), which
    /// never hands out [`SessionId::LOCAL`].
    #[must_use]
    pub fn new(
        id: SessionId,
        buffer: &'buf mut [u8],
        config: KeepAliveConfig,
        now: Millis,
    ) -> Session<'buf> {
        Session {
            id,
            framer: FrameReader::new(buffer),
            keepalive: KeepAlive::new(config, now),
            stats: SessionStats::default(),
        }
    }

    /// This session's identity, as it threads into
    /// [`ObjectTree::dispatch`](oca_core::ObjectTree::dispatch).
    #[must_use]
    pub const fn id(&self) -> SessionId {
        self.id
    }

    /// The heartbeat state.
    #[must_use]
    pub const fn keepalive(&self) -> &KeepAlive {
        &self.keepalive
    }

    /// The counters.
    #[must_use]
    pub const fn stats(&self) -> SessionStats {
        self.stats
    }

    /// Bytes buffered but not yet consumed as a whole PDU.
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.framer.buffered()
    }

    /// Largest `PduSize` this session can accept.
    #[must_use]
    pub fn max_pdu_size(&self) -> usize {
        self.framer.max_pdu_size()
    }

    /// Splits the session into its independently borrowable parts, so the pump can hold a
    /// decoded PDU (which borrows the framer) while it updates the heartbeat and counters.
    pub(crate) fn parts(
        &mut self,
    ) -> (
        SessionId,
        &mut FrameReader<'buf>,
        &mut KeepAlive,
        &mut SessionStats,
    ) {
        (
            self.id,
            &mut self.framer,
            &mut self.keepalive,
            &mut self.stats,
        )
    }
}

impl fmt::Debug for Session<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .field("buffered", &self.framer.buffered())
            .field("keepalive", &self.keepalive)
            .field("stats", &self.stats)
            .finish()
    }
}
