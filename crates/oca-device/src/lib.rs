#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! The AES70 **device runtime**: what turns a decoded command stream into responses and
//! notifications, and a pile of control classes into a device.
//!
//! `oca-core` routes one decoded command onto one object. `oca-codec` turns bytes into
//! commands. Neither knows what a *connection* is, and AES70 hangs almost everything that
//! matters off that word: locks are per control session, subscriptions are per control
//! session and die with it, notifications go back on the session that asked for them, and
//! a controller that stops heartbeating is gone. This crate is where sessions exist.
//!
//! `no_std`, allocation-optional, no `unsafe`, and — the load-bearing part — **no transport**.
//! Bytes come in through [`Device::feed`], PDUs go out through [`Transmit`], and time
//! comes in as a [`Millis`] tick. Nothing here names a socket; `oca-net` pumps it.
//!
//! # The five pieces
//!
//! | Concern | Type |
//! |---|---|
//! | One control connection | [`Session`] + [`KeepAlive`] |
//! | The device | [`Device`], owning an [`ObjectTree`](oca_core::ObjectTree) |
//! | Who is subscribed | [`SubscriptionRegistry`], read back through [`SubscriptionTable`] |
//! | Getting bytes out | [`Transmit`] |
//! | Getting events out | [`Fanout`], the [`EventSink`](oca_core::EventSink) dispatch writes into |
//!
//! # The keep-alive handshake gates everything
//!
//! AES70 Explorer sends `KeepAlive(1 s)` on connect and then **sends no commands at all**
//! until a keep-alive comes back (`AWML/src/backends/aes70.js:547-563` awaits
//! `wait_for_keepalive`). A device that starts its heartbeat lazily deadlocks against a
//! controller that is waiting for exactly that heartbeat, and reports nothing at all. So
//! the pump answers an inbound keep-alive before it looks at anything else, and thereafter
//! heartbeats every three quarters of the negotiated interval, and treats three missed
//! intervals as a dead peer. See [`keepalive`].
//!
//! ```
//! use oca_classes::manual::subscription::Subscriptions;
//! use oca_classes::{OcaBlock, OcaDeviceManager, OcaSubscriptionManager};
//! use oca_core::{Node, OcaObject, SessionId};
//! use oca_device::{
//!     Device, DeviceBuffers, KeepAliveConfig, Millis, Session, SubscriptionRegistry, Transmit,
//! };
//!
//! // A recording transport: this is all `oca-net` has to supply.
//! #[derive(Default)]
//! struct Wire(Vec<(SessionId, Vec<u8>)>);
//! impl Transmit for Wire {
//!     fn transmit(&mut self, session: SessionId, pdu: &[u8]) {
//!         self.0.push((session, pdu.to_vec()));
//!     }
//! }
//!
//! // The conformance floor: a device manager, a subscription manager and a root block.
//! let registry: SubscriptionRegistry = SubscriptionRegistry::new();
//! let mut manager = OcaDeviceManager::new();
//! let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
//! let mut root = OcaBlock::root_block();
//! let mut objects: [&mut dyn OcaObject; 3] = [&mut manager, &mut subscriptions, &mut root];
//! let mut nodes = [Node::UNSET; 3];
//!
//! let mut storage = [0u8; oca_device::RECOMMENDED_DEVICE_BUFFER];
//! let buffers = DeviceBuffers::split(&mut storage).unwrap();
//! let mut device = Device::build(&mut nodes, &mut objects, &registry, buffers).unwrap();
//!
//! let mut frame = [0u8; 4096];
//! let id = device.open_session();
//! let mut session = Session::new(id, &mut frame, KeepAliveConfig::DEFAULT, Millis::ZERO);
//!
//! // The controller's opening move, verbatim off the wire.
//! let hello = [0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b, 0x04, 0x00, 0x01, 0x00, 0x01];
//! let mut wire = Wire::default();
//! device.feed(&mut session, &hello, Millis::new(1), &mut wire);
//!
//! // The device answered first, in the two-byte (seconds) encoding.
//! assert_eq!(wire.0.len(), 1);
//! assert_eq!(wire.0[0], (id, hello.to_vec()));
//! ```
//!
//! # Fragmentation and batching are the normal case
//!
//! A PDU arrives split across any number of TCP segments, and several arrive in one read.
//! AES70.js's device conformance suite re-runs *every* test through a proxy that splits
//! writes at random byte boundaries, and AES70 Explorer batches `AddSubscription2` and
//! `GetActionObjects` into one PDU on the very first exchange — one capture held 21
//! commands in a single PDU. [`Device::feed`] takes an arbitrary fragment and dispatches
//! every message of every whole PDU it completes; `tests/controller_sequence.rs` replays
//! the real controller script twice, once whole and once one byte at a time, and requires
//! the two to produce identical bytes.
//!
//! # What a runtime must not forget
//!
//! Call [`Device::close_session`] when a connection closes. It drops the session's
//! locks, subscriptions and pending commands. Late completions then produce no output.
//!
//! # Features
//!
//! * `alloc` (default) forwards to the lower crates and enables
//!   `SubscriptionRegistry::with_capacity` for host-sized subscription storage.
//!   [`Device::build`] uses the inline pending command table and caller-supplied buffers.

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod device;
pub mod keepalive;
pub mod notify;
pub mod registry;
pub mod session;
pub mod time;
pub mod transport;

pub use device::{
    CloseReason, Closed, CommandObserver, Device, DeviceBuffers, DeviceError, Disposition,
    MIN_EVENT_BUFFER, MIN_OUTBOUND_BUFFER, MIN_PARAMETER_BUFFER, RECOMMENDED_DEVICE_BUFFER,
};
pub use keepalive::{KeepAlive, KeepAliveConfig};
pub use notify::{encode_notification, property_of, Fanout, FanoutCounts};
pub use registry::{
    tree_subscription_limit, Delivery, SubscriptionRegistry, SubscriptionTable, DEFAULT_BLOB,
    DEFAULT_SUBSCRIPTIONS, MAX_SUSPENDED_SESSIONS,
};
pub use session::{Session, SessionStats, RECOMMENDED_SESSION_BUFFER};
pub use time::Millis;
pub use transport::{DiscardTransmit, Transmit};

/// Re-export of the class library a device's objects come from.
pub use oca_classes;
/// Re-export of the codec the wire forms are defined in.
pub use oca_classes::oca_codec;
/// Re-export of the object model this runtime drives.
pub use oca_core;
/// Re-export of the identity types these signatures are defined over.
pub use oca_types;
