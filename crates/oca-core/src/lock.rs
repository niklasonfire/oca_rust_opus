//! Per-session locking: [`SessionId`], [`LockState`], [`Access`] and [`ObjectLock`].
//!
//! # Why locks are per session
//!
//! AES70-1 §26 rule 9 requires a device to drop every lock a controller holds "when that
//! Controller's communication fails for any reason", and AES70-3 §6.4.2 makes that
//! concrete: *on connection loss the device shall perform termination processing; locks
//! and subscriptions made on that connection are removed*. Lock ownership is therefore
//! keyed to the OCP.1 **control session** (one TCP connection), never to the device as a
//! whole.
//!
//! This is not academic. AES70.js's conformance suite (`tests/device/locking.js`) opens a
//! **second connection**, calls `LockTotal` on the first, and requires the second to get
//! [`OcaStatus::Locked`](oca_types::OcaStatus::Locked) — a device that stores one global
//! "is locked" flag passes nothing.

use core::fmt;

use oca_codec::{CodecError, Decode, Encode, Reader, Writer};

/// Identity of the control session a command arrived on.
///
/// The device runtime mints one per accepted connection and passes it into
/// [`ObjectTree::dispatch`](crate::ObjectTree::dispatch); `oca-core` treats it as an
/// opaque token and only ever compares it for equality.
///
/// [`SessionId::LOCAL`] is reserved for calls the device makes on itself and is never
/// recorded as a lock holder, so device-internal traffic can never strand a lock.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SessionId(u32);

impl SessionId {
    /// The device's own identity, for calls that did not arrive over a connection.
    ///
    /// The runtime must never hand this out to a remote peer.
    pub const LOCAL: SessionId = SessionId(0);

    /// Creates a session identity from its raw value.
    #[must_use]
    pub const fn new(value: u32) -> SessionId {
        SessionId(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns `true` for [`SessionId::LOCAL`].
    #[must_use]
    pub const fn is_local(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_local() {
            f.write_str("SessionId::LOCAL")
        } else {
            write!(f, "SessionId({})", self.0)
        }
    }
}

/// `OcaLockState` — the lock level of one object (`OcaRoot` property `1.6`).
///
/// Marshalled as a single byte.
///
/// Note that a lock is never "both": AES70-1 §26 rule 4 says an object is
/// `LockNoReadWrite` **or** `LockNoWrite`, never both at once.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
#[repr(u8)]
pub enum LockState {
    /// Not locked. Every session may read and write.
    #[default]
    NoLock = 0,
    /// Locked read-only: any session may read, only the holder may write
    /// (AES70-1 §26 rule 6). Set by `SetLockNoWrite` / `LockReadOnly` (method `1.6`).
    LockNoWrite = 1,
    /// Locked totally: only the holder may read *or* write (AES70-1 §26 rule 5). Set by
    /// `SetLockNoReadWrite` / `LockTotal` (method `1.3`).
    LockNoReadWrite = 2,
}

impl LockState {
    /// The wire byte.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Converts a wire byte, or `None` if it names no defined value.
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<LockState> {
        Some(match value {
            0 => LockState::NoLock,
            1 => LockState::LockNoWrite,
            2 => LockState::LockNoReadWrite,
            _ => return None,
        })
    }

    /// Returns `true` unless this is [`LockState::NoLock`].
    #[must_use]
    pub const fn is_locked(self) -> bool {
        !matches!(self, LockState::NoLock)
    }
}

impl Encode for LockState {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u8(self.as_u8())
    }

    fn encoded_len(&self) -> usize {
        1
    }
}

impl<'de> Decode<'de> for LockState {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let byte = r.read_u8()?;
        LockState::from_u8(byte).ok_or(CodecError::InvalidEnumValue {
            type_name: "OcaLockState",
            value: u32::from(byte),
        })
    }
}

/// Whether a member access observes state or changes it.
///
/// This is what the lock gate in [`ObjectTree::dispatch`](crate::ObjectTree::dispatch)
/// tests against [`LockState::LockNoWrite`]. Every method carries one in its
/// [`MethodDef`](crate::MethodDef); the class generator derives it from the method name
/// (`Get*` and `Find*` are reads, everything else is a write), which is exactly right for
/// AES70's naming discipline and is overridable per method.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Access {
    /// Observes state. Blocked only by [`LockState::LockNoReadWrite`].
    Read,
    /// Changes state. Blocked by either lock level.
    #[default]
    Write,
}

impl Access {
    /// Returns `true` for [`Access::Write`].
    #[must_use]
    pub const fn is_write(self) -> bool {
        matches!(self, Access::Write)
    }
}

/// The lock held on one object: a level plus the session that set it.
///
/// Lives inside [`OcaRoot`](crate::OcaRoot), so every AES70 object has one — AES70-1 §26
/// rule 1: *"the Lock mechanism is defined on `OcaRoot` and therefore exists for every
/// AES70 object."*
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ObjectLock {
    state: LockState,
    /// Meaningful only while `state` is not [`LockState::NoLock`].
    holder: SessionId,
}

impl ObjectLock {
    /// An unlocked object.
    pub const UNLOCKED: ObjectLock = ObjectLock {
        state: LockState::NoLock,
        holder: SessionId::LOCAL,
    };

    /// The current lock level.
    #[must_use]
    pub const fn state(self) -> LockState {
        self.state
    }

    /// The session holding the lock, or `None` when unlocked.
    #[must_use]
    pub const fn holder(self) -> Option<SessionId> {
        match self.state {
            LockState::NoLock => None,
            _ => Some(self.holder),
        }
    }

    /// Returns `true` if `session` currently holds this lock.
    #[must_use]
    pub const fn is_held_by(self, session: SessionId) -> bool {
        self.state.is_locked() && self.holder.0 == session.0
    }

    /// Returns `true` if `session` must be refused `access` because of this lock.
    ///
    /// The holder is never blocked. For anyone else,
    /// [`LockNoReadWrite`](LockState::LockNoReadWrite) blocks everything and
    /// [`LockNoWrite`](LockState::LockNoWrite) blocks only writes.
    #[must_use]
    pub const fn blocks(self, session: SessionId, access: Access) -> bool {
        if self.is_held_by(session) {
            return false;
        }
        match self.state {
            LockState::NoLock => false,
            LockState::LockNoWrite => access.is_write(),
            LockState::LockNoReadWrite => true,
        }
    }

    /// Records `session` as the holder at `state`.
    ///
    /// Callers must have already established that `session` is entitled to do this — that
    /// is the job of [`ObjectLock::blocks`], applied by the dispatcher before the method
    /// body runs. Passing [`LockState::NoLock`] is equivalent to [`ObjectLock::clear`].
    pub const fn acquire(&mut self, state: LockState, session: SessionId) {
        if state.is_locked() {
            self.state = state;
            self.holder = session;
        } else {
            self.clear();
        }
    }

    /// Drops the lock unconditionally.
    pub const fn clear(&mut self) {
        self.state = LockState::NoLock;
        self.holder = SessionId::LOCAL;
    }

    /// Drops the lock if `session` holds it. Returns `true` if a lock was released.
    ///
    /// This is the primitive behind
    /// [`ObjectTree::release_session`](crate::ObjectTree::release_session), which the
    /// device runtime must call when a connection closes.
    pub const fn release_if_held_by(&mut self, session: SessionId) -> bool {
        if self.is_held_by(session) {
            self.clear();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: SessionId = SessionId::new(1);
    const B: SessionId = SessionId::new(2);

    #[test]
    fn unlocked_blocks_nobody() {
        let lock = ObjectLock::UNLOCKED;
        assert!(!lock.blocks(A, Access::Read));
        assert!(!lock.blocks(B, Access::Write));
        assert_eq!(lock.holder(), None);
    }

    #[test]
    fn total_lock_blocks_reads_and_writes_for_others() {
        let mut lock = ObjectLock::UNLOCKED;
        lock.acquire(LockState::LockNoReadWrite, A);
        assert!(!lock.blocks(A, Access::Read));
        assert!(!lock.blocks(A, Access::Write));
        assert!(lock.blocks(B, Access::Read));
        assert!(lock.blocks(B, Access::Write));
        assert_eq!(lock.holder(), Some(A));
    }

    #[test]
    fn read_only_lock_lets_others_read() {
        let mut lock = ObjectLock::UNLOCKED;
        lock.acquire(LockState::LockNoWrite, A);
        assert!(!lock.blocks(B, Access::Read));
        assert!(lock.blocks(B, Access::Write));
    }

    #[test]
    fn release_is_scoped_to_the_holder() {
        let mut lock = ObjectLock::UNLOCKED;
        lock.acquire(LockState::LockNoReadWrite, A);
        assert!(!lock.release_if_held_by(B));
        assert!(lock.state().is_locked());
        assert!(lock.release_if_held_by(A));
        assert_eq!(lock.state(), LockState::NoLock);
        assert!(!lock.release_if_held_by(A));
    }

    #[test]
    fn lock_state_round_trips_on_the_wire() {
        for byte in 0u8..=2 {
            let state = LockState::from_u8(byte).unwrap();
            let mut buf = [0u8; 1];
            assert_eq!(state.encode_to_slice(&mut buf).unwrap(), &[byte]);
            assert_eq!(LockState::decode_exact(&[byte]).unwrap(), state);
        }
        assert!(LockState::from_u8(3).is_none());
        assert!(LockState::decode_exact(&[3]).is_err());
    }
}
