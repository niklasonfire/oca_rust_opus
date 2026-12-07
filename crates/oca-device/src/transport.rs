//! The one seam between the runtime and a transport: [`Transmit`].

use core::fmt;

use oca_core::SessionId;

/// Where the device's outbound PDUs go.
///
/// # Why the session is a parameter
///
/// A response goes back on the connection its command arrived on, but a notification does
/// not: a `SetPosition` on session A must produce an `Ocp1Notification2` on every *other*
/// session subscribed to that object. The runtime therefore cannot hand bytes back through
/// a per-connection return value; it names the destination and lets the transport route.
///
/// The device never names a socket, a stream or an address — ADR-0001 puts that inversion
/// at this exact line. `oca-net` implements this over its connection table; a test
/// implements it over a `Vec`.
///
/// # Why it cannot fail
///
/// The same reason [`EventSink::emit`](oca_core::EventSink::emit) cannot: by the time a
/// notification exists the object's state has already changed, and there is nothing useful
/// the object model could do with a delivery error. Back-pressure, short writes and closed
/// sockets are the transport's to absorb — AES70-1 §9.2.3 asks a device that cannot
/// deliver to send an `EXCEPTION` notification and drop the subscription, not to fail the
/// command that triggered it. An implementation that hits an I/O error should record it
/// and have its owner close the session.
///
/// # Contract
///
/// `pdu` is a complete, well-formed OCP.1 PDU including its `SyncVal`. It borrows the
/// runtime's scratch buffer and is invalid after the call returns, so an implementation
/// that queues must copy.
pub trait Transmit {
    /// Delivers one complete PDU to `session`.
    fn transmit(&mut self, session: SessionId, pdu: &[u8]);
}

impl<T: Transmit + ?Sized> Transmit for &mut T {
    fn transmit(&mut self, session: SessionId, pdu: &[u8]) {
        (**self).transmit(session, pdu);
    }
}

/// A [`Transmit`] that throws every PDU away.
///
/// For device-internal calls made before any controller is connected, and for tests that
/// only care about state.
#[derive(Clone, Copy, Default)]
pub struct DiscardTransmit;

impl Transmit for DiscardTransmit {
    fn transmit(&mut self, _session: SessionId, _pdu: &[u8]) {}
}

impl fmt::Debug for DiscardTransmit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DiscardTransmit")
    }
}
