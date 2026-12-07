//! End-to-end discovery tests: advertise with [`oca_net::discovery`] (and with a real
//! [`oca_net::Server`]), then browse for the advertisement with a second, independent
//! `mdns-sd` daemon and check that everything a controller relies on — instance name,
//! port, address, TXT records — resolves correctly.
//!
//! Verify the `txtvers` and `protovers` fields of the AES70-3 DNS-SD
//! advertisement after resolution. The advertised port must stay within the
//! IANA dynamic port range defined in RFC 6335 §6. Use a second daemon to
//! check what a controller receives.
//!
//! Cover the TCP, secure TCP, and UDP service registrations. Only TCP is
//! backed by a server in this stack. The other registrations exercise the
//! advertiser in isolation.
//!
//! # Why these are `#[ignore]`d
//!
//! They send real mDNS multicast packets on port 5353 and wait on the network for a
//! resolution: run them with a multicast-capable interface and permission to bind port 5353.
//!
//! Run manually with:
//!
//! ```text
//! cargo test -p oca-net --test discovery_mdns -- --ignored --nocapture
//! ```
//!
//! For an environment-level check against the real `avahi-daemon` (rather than a second
//! in-process `mdns-sd` daemon), run `avahi-browse -rt _oca._tcp` in another terminal
//! while this test (or any program using [`oca_net::discovery`]) is running.

use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};
use oca_net::discovery::{Advertiser, AdvertiserConfig, ServiceType};
use oca_net::{Advertisement, Server, ServerConfig, ServerError};

/// IANA's dynamic and private port range ([RFC 6335 §6](https://www.rfc-editor.org/rfc/rfc6335#section-6)).
const DYNAMIC_PORT_RANGE: RangeInclusive<u16> = 49_152..=65_535;

/// The TXT record schema version.
const EXPECTED_TXTVERS: u8 = 1;

/// The AES70-2024 protocol version advertised by the stack.
const EXPECTED_PROTOVERS: u8 = 4;

/// How long a browse may run before the test gives up and fails.
///
/// Generous on purpose: RFC 6762 probing alone takes hundreds of milliseconds, and a
/// loaded machine can push a resolution well past a second. It is a bound against
/// hanging, not a latency assertion.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a single `recv` blocks before the browse loop re-checks its deadline.
const RECV_SLICE: Duration = Duration::from_millis(250);

// ---------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------

#[test]
#[ignore = "sends real mDNS multicast traffic; see module docs for how to run this manually"]
fn advertised_oca_tcp_service_resolves_over_real_mdns() {
    let instance_name = unique_instance_name("oca-tcp");
    // Nothing binds this port — the advertiser only publishes the number — so it is
    // chosen for being inside the dynamic range, not for being free.
    let port = 65_432;

    let config = AdvertiserConfig::new(
        instance_name.clone(),
        ServiceType::oca_tcp(),
        port,
        u16::from(EXPECTED_PROTOVERS),
    )
    .with_txt_record("modelGUID", "test-guid-123");
    let expected_fullname_prefix = format!(
        "{}.",
        oca_net::discovery::sanitize_instance_name(&instance_name)
    );

    let guard = Advertiser::new(config)
        .start()
        .expect("advertiser should start");
    assert!(guard.fullname().starts_with(&expected_fullname_prefix));
    assert_eq!(guard.port(), port);

    let resolved = browse_for(ServiceType::oca_tcp(), guard.fullname());

    assert_eq!(resolved.get_port(), port);
    assert!(
        !resolved.get_addresses().is_empty(),
        "no addresses resolved"
    );
    assert_dns_sd_conformance(&resolved);
    // The caller's own record survives the round trip alongside the two mandatory ones.
    assert_eq!(
        resolved.get_property_val_str("modelGUID"),
        Some("test-guid-123")
    );

    // Dropping `guard` here withdraws the service (sends goodbye packets); nothing else
    // to assert about that in-process, but it's exercised for its side effect on drop.
    drop(guard);
}

#[test]
#[ignore = "sends real mDNS multicast traffic; see module docs for how to run this manually"]
fn browsing_supported_service_types_yields_conformant_records() {
    // TCP uses the conventional OCP.1 port. The other services exercise
    // both boundaries of the allowed port range.
    let cases = [
        (ServiceType::oca_tcp(), 65_000),
        (ServiceType::ocasec_tcp(), *DYNAMIC_PORT_RANGE.start()),
        (ServiceType::oca_udp(), *DYNAMIC_PORT_RANGE.end()),
    ];

    for (service_type, port) in cases {
        // `oca-tcp`, not `_oca._tcp`: a dot inside a DNS-SD instance name is a label
        // separator once it is on the wire, and the point of the tag is only uniqueness.
        let tag = format!("{}-{}", service_type.name(), service_type.transport());
        let config = AdvertiserConfig::new(
            unique_instance_name(&tag),
            service_type,
            port,
            u16::from(EXPECTED_PROTOVERS),
        );
        let guard = Advertiser::new(config)
            .start()
            .unwrap_or_else(|error| panic!("advertiser for {service_type} should start: {error}"));

        let resolved = browse_for(service_type, guard.fullname());

        assert_eq!(
            resolved.get_port(),
            port,
            "{service_type} resolved on the wrong port"
        );
        assert_dns_sd_conformance(&resolved);
    }
}

#[test]
#[ignore = "sends real mDNS multicast traffic; see module docs for how to run this manually"]
fn the_servers_own_advertisement_is_conformant_on_the_wire() {
    // `tcp_server.rs` checks that `Server::bind` hands the port it actually bound to the
    // advertiser. This is the other half: that the port, and conformant TXT records,
    // reach a browsing controller.
    let instance_name = unique_instance_name("server");
    let server = bind_advertising_server_in_dynamic_port_range(Advertisement::new(&instance_name));
    let advertisement = server
        .advertisement()
        .expect("advertising was configured but no guard was produced");

    let resolved = browse_for(advertisement.service_type(), advertisement.fullname());

    assert_eq!(
        resolved.get_port(),
        server.local_addr().port(),
        "the SRV record must carry the port the listener actually bound"
    );
    assert_dns_sd_conformance(&resolved);
}

// ---------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------

/// Checks the fields received by the DNS-SD browser.
fn assert_dns_sd_conformance(resolved: &ResolvedService) {
    let fullname = resolved.get_fullname();
    let records = resolved
        .get_properties()
        .iter()
        .map(|property| format!("{}={}", property.key(), property.val_str()))
        .collect::<Vec<_>>()
        .join(", ");

    assert!(
        resolved.get_properties().len() >= 2,
        "{fullname} published {} TXT record(s) [{records}]; at least 2 are required",
        resolved.get_properties().len()
    );

    let txtvers = parse_u8_record(resolved, "txtvers", &records);
    assert_eq!(
        txtvers, EXPECTED_TXTVERS,
        "{fullname} published txtvers={txtvers}; AES70 defines only {EXPECTED_TXTVERS}"
    );

    let protovers = parse_u8_record(resolved, "protovers", &records);
    assert_eq!(
        protovers, EXPECTED_PROTOVERS,
        "{fullname} published protovers={protovers}; AES70-2024 is {EXPECTED_PROTOVERS}"
    );

    let port = resolved.get_port();
    assert!(
        DYNAMIC_PORT_RANGE.contains(&port),
        "{fullname} advertised port {port}, outside the dynamic port range {}-{}",
        DYNAMIC_PORT_RANGE.start(),
        DYNAMIC_PORT_RANGE.end()
    );
}

/// Requires a named TXT record to contain an unsigned byte in decimal form.
fn parse_u8_record(resolved: &ResolvedService, key: &str, records: &str) -> u8 {
    let fullname = resolved.get_fullname();
    let value = resolved
        .get_property_val_str(key)
        .unwrap_or_else(|| panic!("{fullname} published no {key} TXT record [{records}]"));
    value.parse().unwrap_or_else(|error| {
        panic!("{fullname} published {key}={value}, which is not a u8: {error}")
    })
}

/// Browses `service_type` with an independent daemon until `fullname` resolves, and
/// returns what came back.
///
/// Panics if nothing resolves within [`RESOLVE_TIMEOUT`]: a browse that found no service
/// is a failed test, never a skipped one.
fn browse_for(service_type: ServiceType, fullname: &str) -> ResolvedService {
    let browser = ServiceDaemon::new().expect("browse daemon should start");
    let receiver = browser
        .browse(&service_type.mdns_type_domain())
        .expect("browse should start");

    let deadline = Instant::now() + RESOLVE_TIMEOUT;
    let mut resolved = None;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let Ok(event) = receiver.recv_timeout(remaining.min(RECV_SLICE)) else {
            continue;
        };
        if let ServiceEvent::ServiceResolved(info) = event {
            if info.get_fullname() == fullname {
                resolved = Some(*info);
                break;
            }
        }
    }

    let _ = browser.shutdown();

    resolved.unwrap_or_else(|| {
        panic!("did not resolve {fullname} over mDNS within {RESOLVE_TIMEOUT:?}")
    })
}

/// An instance name no other run — or concurrently running test — can collide with, so a
/// stray advertisement cannot satisfy a browse.
fn unique_instance_name(tag: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock should be after the UNIX epoch")
        .as_nanos();
    format!("Discovery Test Device {tag} {nanos}")
}

/// Binds a listener advertising `advertisement` on a free port inside
/// [`DYNAMIC_PORT_RANGE`].
///
/// The other server tests bind port 0 and let the OS choose, but an OS-assigned ephemeral
/// port is not guaranteed to land inside 49152–65535 (Linux's default ephemeral range
/// starts at 32768), and that range is precisely what this test asserts. So the port is
/// chosen explicitly, stepping past any that is already taken rather than failing on the
/// first collision.
fn bind_advertising_server_in_dynamic_port_range(advertisement: Advertisement) -> Server {
    let mut port = *DYNAMIC_PORT_RANGE.end();
    loop {
        let config = ServerConfig::new(SocketAddr::from(([127, 0, 0, 1], port)))
            .advertising(advertisement.clone());
        match Server::bind(config) {
            Ok(server) => return server,
            Err(ServerError::Bind(_)) if port > *DYNAMIC_PORT_RANGE.start() => port -= 1,
            Err(error) => panic!("could not bind an advertising listener on {port}: {error}"),
        }
    }
}
