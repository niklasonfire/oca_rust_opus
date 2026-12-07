//! DNS-SD / mDNS advertisement of an AES70 OCP.1 endpoint.
//!
//! Per `docs/spec/controller-expectations.md` §"Discovery": AES70 Explorer browses
//! `_oca._tcp` and `_oca._udp`, immediately discards anything that is not TCP, resolves
//! only the first IPv4 address, and reads no TXT record keys at all. This module
//! advertises correctly for that (and for the OCA Alliance's other four IANA
//! registrations — `_oca._udp`, `_ocasec._tcp`, `_ocasec._udp`, `_ocaws._tcp` — for
//! other controllers), independent of whether Explorer's own browse path happens to work
//! on a given machine.
//!
//! # Mechanism: `mdns-sd`, not `avahi-daemon`
//!
//! Two ways to advertise were on the table: a pure-Rust mDNS responder crate, or
//! registering with the system `avahi-daemon` over D-Bus. This module uses
//! [`mdns-sd`](https://docs.rs/mdns-sd) (0.21, Apache-2.0 OR MIT):
//!
//! - **It coexists with a running `avahi-daemon`.** The multicast UDP socket it binds
//!   sets both `SO_REUSEADDR` and `SO_REUSEPORT`
//!   (`mdns-sd` `src/service_daemon.rs::new_socket`), so port 5353 is shared rather than
//!   contended. That is precisely the bug `controller-expectations.md` documents against
//!   Explorer's own `dnssd@0.4.1` browser, which does *not* set `SO_REUSEPORT` and loses
//!   the port to avahi outright. We do not repeat that mistake.
//! - It is pure Rust (`#![forbid(unsafe_code)]` in its own `lib.rs`) with no async
//!   runtime dependency, matching this crate's `#![forbid(unsafe_code)]` and avoiding a
//!   D-Bus dependency (and the platform assumption that `avahi-daemon` — or `systemd-
//!   resolved`'s Avahi-compatible stub — is present and reachable) that registering
//!   through Avahi would impose. It also works unmodified on Windows and macOS, where
//!   there is no `avahi-daemon` to talk to.
//! - It implements RFC 6762 probing and conflict resolution itself (renaming rather than
//!   failing on collision — see "Name conflicts" below), so this module does not have to.
//!
//! # Name conflicts
//!
//! [`Advertiser::start`] never fails because another device on the network already used
//! the same instance name. `mdns-sd` probes the proposed instance name (and hostname)
//! before announcing (RFC 6762 §8.1) and, on conflict, renames rather than refusing to
//! start: `foo` becomes `foo (2)`, `foo (2)` becomes `foo (3)`, and correspondingly
//! `foo.local.` becomes `foo-2.local.` (RFC 6762 §9). [`AdvertisementGuard::poll_name_changes`]
//! surfaces those renames if a caller wants to log or display the name actually in use.
//!
//! # TXT records
//!
//! `txtvers`, then `protovers`, then any caller-supplied extras, in that fixed order —
//! see [`AdvertiserConfig::txt_records`].
//!
//! # Instance naming
//!
//! See [`sanitize_instance_name`] for how a device name becomes a sanitised DNS-SD
//! instance name; the mDNS hostname is a separate, ASCII-only label derived from the
//! same input internally by [`Advertiser::start`].

mod error;
mod name;
mod service_type;
mod txt;

pub use error::DiscoveryError;
pub use name::{
    hostname_label, sanitize_instance_name, DEFAULT_HOSTNAME_LABEL, DEFAULT_INSTANCE_NAME,
};
pub use service_type::{OcaServiceName, ServiceType, Transport};

use core::fmt;
use std::time::Duration;

use mdns_sd::{DaemonEvent, DnsNameChange, ServiceDaemon, ServiceInfo};

/// How long [`AdvertisementGuard`]'s `Drop` waits for the responder daemon to confirm it
/// has withdrawn the service and shut down before giving up and letting the process
/// continue. Best-effort: a service that never gets to send its goodbye packets simply
/// times out on the network side (mDNS records carry a TTL), so this bound exists only to
/// keep an unclean shutdown from hanging the caller.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

/// Configuration for one DNS-SD advertisement.
///
/// Construct with [`AdvertiserConfig::new`] and optionally chain
/// [`with_txt_record`](AdvertiserConfig::with_txt_record) for application-specific TXT
/// keys (or set `txt_records` directly).
#[derive(Debug, Clone)]
pub struct AdvertiserConfig {
    /// The device-facing name to advertise as the DNS-SD instance name.
    ///
    /// Passed through [`sanitize_instance_name`] by [`Advertiser::start`] — arbitrary
    /// UTF-8 (including spaces) is fine going in; see that function's doc for exactly
    /// what changes. It also seeds the mDNS hostname (a separate, ASCII-only DNS label
    /// derived internally) so a device only ever supplies one name.
    ///
    /// Does not need to be unique on the network: see "Name conflicts" in the
    /// [`crate::discovery`] module docs.
    pub instance_name: String,
    /// The DNS-SD service type to advertise under, e.g. [`ServiceType::oca_tcp`].
    pub service_type: ServiceType,
    /// The TCP or UDP port the OCP.1 listener accepts connections on.
    ///
    /// IANA assigns no port to any `oca*` service
    /// (`docs/spec/controller-expectations.md` §"Port: 65000 is convention, NOT an
    /// assignment") — whatever the real listening port is, it goes here and is what ends
    /// up in the SRV record. 65000 is the de-facto default but is never assumed by this
    /// module.
    pub port: u16,
    /// The AES70 version this device implements, i.e. the value
    /// `OcaDeviceManager.GetOcaVersion()` returns (`4` for AES70-2024). Published as the
    /// mandatory `protovers` TXT key.
    pub oca_version: u16,
    /// Extra TXT records, published after the mandatory `txtvers`/`protovers` pair, in
    /// the order given.
    ///
    /// Use this for `path` (required on `_ocaws._tcp` — see
    /// `docs/spec/controller-expectations.md` §"TXT records to publish"), `modelGUID`,
    /// `serialNumber`, or anything application-specific. Must not contain a `txtvers` or
    /// `protovers` key (case-insensitive): [`Advertiser::start`] rejects that with
    /// [`DiscoveryError::ReservedTxtKey`], since the advertiser generates both from
    /// `oca_version` itself.
    pub txt_records: Vec<(String, String)>,
}

impl AdvertiserConfig {
    /// Builds a config with no extra TXT records. Add some with
    /// [`with_txt_record`](Self::with_txt_record) or by setting `txt_records` directly.
    pub fn new(
        instance_name: impl Into<String>,
        service_type: ServiceType,
        port: u16,
        oca_version: u16,
    ) -> Self {
        Self {
            instance_name: instance_name.into(),
            service_type,
            port,
            oca_version,
            txt_records: Vec::new(),
        }
    }

    /// Appends one extra TXT record. See the `txt_records` field doc for ordering and
    /// the reserved-key restriction.
    #[must_use]
    pub fn with_txt_record(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.txt_records.push((key.into(), value.into()));
        self
    }
}

/// A not-yet-started DNS-SD advertisement.
///
/// Construct with [`Advertiser::new`], then call [`start`](Self::start) to spin up the
/// mDNS responder and announce the service. `start` consumes `self` and returns an
/// [`AdvertisementGuard`]; dropping the guard withdraws the service.
#[derive(Debug, Clone)]
pub struct Advertiser {
    config: AdvertiserConfig,
}

impl Advertiser {
    /// Wraps a config, ready to [`start`](Self::start).
    pub const fn new(config: AdvertiserConfig) -> Self {
        Self { config }
    }

    /// Starts the mDNS responder and registers the service for advertisement.
    ///
    /// This spawns `mdns-sd`'s background responder thread (one per call — each
    /// `Advertiser::start` owns an independent `ServiceDaemon`) and hands it a
    /// [`mdns_sd::ServiceInfo`] built from this advertiser's config:
    ///
    /// - The instance name is [`sanitize_instance_name`]-cleaned.
    /// - The hostname is derived from the same raw `instance_name` (see the `name`
    ///   module).
    /// - Addresses are auto-detected from the host's network interfaces
    ///   (`enable_addr_auto`), not supplied by the caller.
    /// - TXT records are `txtvers`, `protovers`, then `txt_records` verbatim — see the
    ///   `txt` module.
    ///
    /// Registration is asynchronous: this returns as soon as the service is *queued* for
    /// probing and announcement, not once a controller could actually see it on the
    /// wire. RFC 6762 probing takes on the order of hundreds of milliseconds. Callers
    /// that need to know when the announcement actually went out can watch
    /// [`AdvertisementGuard::monitor`] for [`DaemonEvent::Announce`].
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::ReservedTxtKey`] or [`DiscoveryError::InvalidTxtRecord`] if
    /// `config.txt_records` is malformed (see [`AdvertiserConfig::txt_records`]), or
    /// [`DiscoveryError::Responder`] if the underlying `mdns-sd` daemon fails to start or
    /// register the service (e.g. no usable network interface).
    pub fn start(self) -> Result<AdvertisementGuard, DiscoveryError> {
        let txt_records =
            txt::build_txt_records(self.config.oca_version, &self.config.txt_records)?;
        let txt_pairs: Vec<(&str, &str)> = txt_records
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        let instance_name = sanitize_instance_name(&self.config.instance_name);
        let hostname = format!("{}.local.", hostname_label(&self.config.instance_name));
        let type_domain = self.config.service_type.mdns_type_domain();

        let service_info = ServiceInfo::new(
            &type_domain,
            &instance_name,
            &hostname,
            "", // no fixed IPs supplied; resolved from local interfaces below
            self.config.port,
            &txt_pairs[..],
        )?
        .enable_addr_auto();

        let fullname = service_info.get_fullname().to_string();
        let daemon = ServiceDaemon::new()?;
        let monitor = daemon.monitor().inspect_err(|_| shutdown_daemon(&daemon))?;
        let guard = AdvertisementGuard {
            daemon,
            monitor,
            fullname,
            service_type: self.config.service_type,
            instance_name,
            hostname,
            port: self.config.port,
        };
        guard.daemon.register(service_info)?;
        Ok(guard)
    }
}

/// A live DNS-SD advertisement. Dropping this withdraws the service.
///
/// Holds the `mdns-sd` responder daemon this advertisement was registered with. `Drop`
/// calls [`ServiceDaemon::shutdown`], which sends goodbye packets for every service
/// registered on that daemon before acknowledging shutdown. Each [`Advertiser::start`]
/// owns a private daemon. The guard waits up to one second for that acknowledgment,
/// which confirms responder cleanup. Goodbye delivery to Controllers is best-effort.
pub struct AdvertisementGuard {
    daemon: ServiceDaemon,
    monitor: mdns_sd::Receiver<DaemonEvent>,
    fullname: String,
    service_type: ServiceType,
    instance_name: String,
    hostname: String,
    port: u16,
}

impl AdvertisementGuard {
    /// The fully-qualified DNS-SD name this service was registered under, e.g.
    /// `MyDevice._oca._tcp.local.`. Note this reflects the *requested* instance name,
    /// not a name conflict resolved after the fact — see
    /// [`poll_name_changes`](Self::poll_name_changes).
    pub fn fullname(&self) -> &str {
        &self.fullname
    }

    /// The service type this was registered under.
    pub const fn service_type(&self) -> ServiceType {
        self.service_type
    }

    /// The sanitised instance name this was registered with (see
    /// [`sanitize_instance_name`]), before any conflict-driven rename.
    pub fn instance_name(&self) -> &str {
        &self.instance_name
    }

    /// The mDNS hostname (the `<label>.local.` used in the A/AAAA record), before any
    /// conflict-driven rename.
    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    /// The port advertised in the SRV record.
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Drains any pending [`DnsNameChange`] events without blocking.
    ///
    /// Non-empty only if `mdns-sd`'s RFC 6762 §8.1 probing found this advertisement's
    /// instance name or hostname already in use on the network and renamed it (see
    /// "Name conflicts" in the [`crate::discovery`] module docs). Call this after `start()`
    /// (with a short delay, or after observing [`DaemonEvent::Announce`] on
    /// [`monitor`](Self::monitor)) if a caller needs to know the name actually in use.
    pub fn poll_name_changes(&self) -> Vec<DnsNameChange> {
        self.monitor
            .try_iter()
            .filter_map(|event| match event {
                DaemonEvent::NameChange(change) => Some(change),
                _ => None,
            })
            .collect()
    }

    /// The raw daemon event channel, for callers that want more than
    /// [`poll_name_changes`](Self::poll_name_changes) — e.g. waiting for
    /// [`DaemonEvent::Announce`] to confirm the service actually went out on the wire.
    pub fn monitor(&self) -> &mdns_sd::Receiver<DaemonEvent> {
        &self.monitor
    }
}

impl fmt::Debug for AdvertisementGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdvertisementGuard")
            .field("fullname", &self.fullname)
            .field("service_type", &self.service_type)
            .field("instance_name", &self.instance_name)
            .field("hostname", &self.hostname)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Drop for AdvertisementGuard {
    fn drop(&mut self) {
        shutdown_daemon(&self.daemon);
    }
}

fn shutdown_daemon(daemon: &ServiceDaemon) {
    if let Ok(receiver) = daemon.shutdown() {
        let _ = receiver.recv_timeout(SHUTDOWN_TIMEOUT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_builder_appends_txt_records_in_order() {
        let config = AdvertiserConfig::new("Test Device", ServiceType::oca_tcp(), 65000, 4)
            .with_txt_record("modelGUID", "abc")
            .with_txt_record("serialNumber", "123");
        assert_eq!(
            config.txt_records,
            vec![
                ("modelGUID".to_string(), "abc".to_string()),
                ("serialNumber".to_string(), "123".to_string()),
            ]
        );
    }

    #[test]
    fn start_rejects_reserved_txt_keys_before_touching_the_network() {
        let config = AdvertiserConfig::new("Test Device", ServiceType::oca_tcp(), 65000, 4)
            .with_txt_record("protovers", "99");
        let err = Advertiser::new(config).start().unwrap_err();
        assert!(matches!(err, DiscoveryError::ReservedTxtKey(_)));
    }
}
