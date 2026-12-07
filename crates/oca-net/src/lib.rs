#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! `std`-only transport and discovery for the AES70 device stack; see
//! `docs/adr/0001-crate-architecture.md`.
//!
//! Two modules, one boundary:
//!
//! * [`server`] — the OCP.1 TCP listener that drives an [`oca_device::Device`] over real
//!   sockets. This is the only place in the stack that names a socket, a thread or a
//!   clock.
//! * [`discovery`] — DNS-SD/mDNS advertisement, so a controller can find that listener
//!   without being told its address.
//!
//! They compose: [`ServerConfig::advertising`](server::ServerConfig::advertising)
//! publishes the port the listener *actually* bound, which is the only correct value when
//! the caller asked for port 0.

pub mod discovery;
pub mod server;

pub use server::{
    Advertisement, CompletionHandle, InjectionHandle, RuntimeStopped, Server, ServerConfig,
    ServerError, ServerHandle, ServerObserver, ServerStats,
};
