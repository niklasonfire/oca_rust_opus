//! The IANA-registered `oca*` DNS-SD service names and the transports each supports.
//!
//! `docs/spec/controller-expectations.md` §"DNS-SD service names are IANA-registered"
//! records the complete, verified set: the OCA Alliance registered five rows with IANA
//! (registrant Stephan van Tienen). This module encodes exactly those five as the only
//! constructible [`ServiceType`] values, so a caller cannot accidentally advertise a
//! service type no controller will ever browse for.

use core::fmt;

/// One of the three DNS-SD service *names* the OCA Alliance registered with IANA.
///
/// See <https://www.iana.org/assignments/service-names-port-numbers/service-names-port-numbers.csv>.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OcaServiceName {
    /// `oca` — "Insecure OCP.1 protocol, which is the insecure TCP/IP implementation of
    /// the Object Control Architecture". This is what AES70 Explorer browses for.
    Oca,
    /// `ocasec` — "Secure OCP.1 protocol, which is the secure TCP/IP implementation…"
    /// (OCP.1 over TLS).
    OcaSec,
    /// `ocaws` — "Insecure OCP.1 hosted on a WebSocket". TCP only; there is no
    /// `_ocaws._udp` registration.
    OcaWs,
}

impl OcaServiceName {
    /// The bare service-name label, without the leading underscore or transport suffix.
    const fn label(self) -> &'static str {
        match self {
            OcaServiceName::Oca => "oca",
            OcaServiceName::OcaSec => "ocasec",
            OcaServiceName::OcaWs => "ocaws",
        }
    }
}

impl fmt::Display for OcaServiceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// The two transports DNS-SD service types are qualified by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// `_tcp`.
    Tcp,
    /// `_udp`.
    Udp,
}

impl Transport {
    const fn label(self) -> &'static str {
        match self {
            Transport::Tcp => "tcp",
            Transport::Udp => "udp",
        }
    }
}

impl fmt::Display for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// One IANA-registered `(service name, transport)` pair, e.g. `_oca._tcp`.
///
/// Construct via the `oca_tcp`/`oca_udp`/`ocasec_tcp`/`ocasec_udp`/`ocaws_tcp`
/// constructors, or [`ServiceType::new`] for the general case. `new` is the one that can
/// fail: `(OcaWs, Udp)` is not a real registration (§"DNS-SD service names are
/// IANA-registered": "There is no `_ocaws._udp`").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ServiceType {
    name: OcaServiceName,
    transport: Transport,
}

impl ServiceType {
    /// Builds a service type from a name and transport, rejecting the one combination
    /// IANA never registered: `_ocaws._udp`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::discovery::DiscoveryError::UnsupportedServiceType`] for
    /// `(OcaServiceName::OcaWs, Transport::Udp)`.
    pub const fn new(
        name: OcaServiceName,
        transport: Transport,
    ) -> Result<Self, crate::discovery::DiscoveryError> {
        if matches!(name, OcaServiceName::OcaWs) && matches!(transport, Transport::Udp) {
            return Err(crate::discovery::DiscoveryError::UnsupportedServiceType {
                name: "ocaws",
                transport: "udp",
            });
        }
        Ok(Self { name, transport })
    }

    /// `_oca._tcp` — insecure OCP.1 over TCP. What AES70 Explorer browses for.
    pub const fn oca_tcp() -> Self {
        Self {
            name: OcaServiceName::Oca,
            transport: Transport::Tcp,
        }
    }

    /// `_oca._udp` — insecure OCP.1 over UDP.
    pub const fn oca_udp() -> Self {
        Self {
            name: OcaServiceName::Oca,
            transport: Transport::Udp,
        }
    }

    /// `_ocasec._tcp` — secure (TLS) OCP.1 over TCP.
    pub const fn ocasec_tcp() -> Self {
        Self {
            name: OcaServiceName::OcaSec,
            transport: Transport::Tcp,
        }
    }

    /// `_ocasec._udp` — secure (DTLS) OCP.1 over UDP.
    pub const fn ocasec_udp() -> Self {
        Self {
            name: OcaServiceName::OcaSec,
            transport: Transport::Udp,
        }
    }

    /// `_ocaws._tcp` — insecure OCP.1 tunnelled over a WebSocket. There is no UDP
    /// equivalent, so this is the only `OcaWs` constructor.
    pub const fn ocaws_tcp() -> Self {
        Self {
            name: OcaServiceName::OcaWs,
            transport: Transport::Tcp,
        }
    }

    /// The service name half of this type, e.g. [`OcaServiceName::Oca`].
    pub const fn name(&self) -> OcaServiceName {
        self.name
    }

    /// The transport half of this type, e.g. [`Transport::Tcp`].
    pub const fn transport(&self) -> Transport {
        self.transport
    }

    /// Formats the DNS-SD registration type, e.g. `_oca._tcp` — what a controller's
    /// browser is configured with (no domain, no trailing dot).
    pub fn registration_type(&self) -> String {
        format!("_{}._{}", self.name, self.transport)
    }

    /// Formats the full mDNS type-domain `mdns-sd` expects for `ServiceInfo::new`, e.g.
    /// `_oca._tcp.local.`.
    pub fn mdns_type_domain(&self) -> String {
        format!("{}.local.", self.registration_type())
    }
}

impl fmt::Display for ServiceType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.registration_type())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oca_tcp_formats_as_explorer_expects() {
        assert_eq!(ServiceType::oca_tcp().registration_type(), "_oca._tcp");
        assert_eq!(
            ServiceType::oca_tcp().mdns_type_domain(),
            "_oca._tcp.local."
        );
    }

    #[test]
    fn all_five_iana_registrations_format_correctly() {
        assert_eq!(ServiceType::oca_tcp().registration_type(), "_oca._tcp");
        assert_eq!(ServiceType::oca_udp().registration_type(), "_oca._udp");
        assert_eq!(
            ServiceType::ocasec_tcp().registration_type(),
            "_ocasec._tcp"
        );
        assert_eq!(
            ServiceType::ocasec_udp().registration_type(),
            "_ocasec._udp"
        );
        assert_eq!(ServiceType::ocaws_tcp().registration_type(), "_ocaws._tcp");
    }

    #[test]
    fn ocaws_udp_is_rejected() {
        let err = ServiceType::new(OcaServiceName::OcaWs, Transport::Udp).unwrap_err();
        assert!(matches!(
            err,
            crate::discovery::DiscoveryError::UnsupportedServiceType {
                name: "ocaws",
                transport: "udp"
            }
        ));
    }

    #[test]
    fn every_other_combination_is_accepted() {
        for name in [
            OcaServiceName::Oca,
            OcaServiceName::OcaSec,
            OcaServiceName::OcaWs,
        ] {
            for transport in [Transport::Tcp, Transport::Udp] {
                let result = ServiceType::new(name, transport);
                if matches!((name, transport), (OcaServiceName::OcaWs, Transport::Udp)) {
                    assert!(result.is_err());
                } else {
                    assert!(result.is_ok());
                }
            }
        }
    }
}
