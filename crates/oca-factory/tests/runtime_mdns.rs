//! Browse with an independent mDNS daemon to exercise real announcements and goodbyes.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mdns_sd::{IfKind, Receiver, ResolvedService, ServiceDaemon, ServiceEvent};
use oca_factory::{DeviceIdentity, DeviceRuntime, DeviceSpec, NetworkConfig};
use oca_net::discovery::ServiceType;

const TIMEOUT: Duration = Duration::from_secs(10);
const ABSENCE_WINDOW: Duration = Duration::from_secs(2);

#[test]
#[ignore = "requires a multicast-capable network interface"]
fn two_runtimes_are_discoverable_and_stopping_one_withdraws_only_that_runtime() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let service_type = ServiceType::oca_tcp().mdns_type_domain();
    let names = [format!("Runtime A {nonce}"), format!("Runtime B {nonce}")];
    let fullnames = names
        .each_ref()
        .map(|name| format!("{name}.{service_type}"));
    let (browser, events) = browse_loopback(&service_type);
    let [a, b] = names.each_ref().map(|name| start_runtime(name));

    let mut resolved = [false; 2];
    let deadline = Instant::now() + TIMEOUT;
    while !resolved.iter().all(|found| *found) {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| {
                panic!("mDNS did not resolve both runtimes ({resolved:?}): {error}")
            });
        if let ServiceEvent::ServiceResolved(info) = event {
            for (index, runtime) in [&a, &b].into_iter().enumerate() {
                if info.get_fullname() == fullnames[index] {
                    assert_resolved(&info, runtime.local_addr().port(), &names[index]);
                    resolved[index] = true;
                }
            }
        }
    }

    a.stop().unwrap();
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("mDNS did not report a goodbye for the stopped runtime");
        if let ServiceEvent::ServiceRemoved(_, fullname) = event {
            assert_ne!(fullname, fullnames[1], "the other runtime was withdrawn");
            if fullname == fullnames[0] {
                break;
            }
        }
    }
    browser.shutdown().unwrap().recv_timeout(TIMEOUT).unwrap();

    // A fresh cache still resolves the second service after the first one's goodbye.
    let (browser, events) = browse_loopback(&service_type);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("mDNS did not resolve the surviving runtime after the goodbye");
        if let ServiceEvent::ServiceResolved(info) = event {
            assert_ne!(info.get_fullname(), fullnames[0]);
            if info.get_fullname() == fullnames[1] {
                assert_resolved(&info, b.local_addr().port(), &names[1]);
                break;
            }
        }
    }

    // Keep browsing through another query interval to catch a late answer from A.
    let deadline = Instant::now() + ABSENCE_WINDOW;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match events.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                assert_ne!(info.get_fullname(), fullnames[0])
            }
            Ok(_) => {}
            Err(error) => {
                assert!(
                    !events.is_disconnected(),
                    "fresh browse ended early: {error}"
                );
                break;
            }
        }
    }
    browser.shutdown().unwrap().recv_timeout(TIMEOUT).unwrap();
}

#[test]
#[ignore = "requires a multicast-capable network interface"]
fn resolved_runtime_accepts_connections_until_mdns_goodbye() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let name = format!("Stopping Runtime {nonce}");
    let service_type = ServiceType::oca_tcp().mdns_type_domain();
    let fullname = format!("{name}.{service_type}");
    let (browser, events) = browse_loopback(&service_type);
    let runtime = start_runtime(&name);
    let port = runtime.local_addr().port();

    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("mDNS did not resolve the runtime before stop");
        if let ServiceEvent::ServiceResolved(info) = event {
            if info.get_fullname() == fullname {
                assert_resolved(&info, port, &name);
                break;
            }
        }
    }

    thread::scope(|scope| {
        let (starting_stop, started) = mpsc::channel();
        let stopping = scope.spawn(move || {
            starting_stop.send(()).unwrap();
            runtime.stop()
        });
        started.recv_timeout(TIMEOUT).unwrap();

        let mut late_connections = 0;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let event = events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("mDNS did not report a goodbye for the stopped runtime");
            match event {
                ServiceEvent::ServiceResolved(info) if info.get_fullname() == fullname => {
                    assert_resolved(&info, port, &name);
                    late_connections += 1;
                }
                ServiceEvent::ServiceRemoved(_, removed) if removed == fullname => break,
                _ => {}
            }
        }
        let stats = stopping.join().unwrap().unwrap();
        if late_connections == 0 {
            // The goodbye may arrive before the browser emits another resolution.
            // The paused-withdrawal test in oca-net guarantees an overlapping connection.
            eprintln!("mDNS reported removal without another resolution after stop started");
        } else {
            assert!(stats.accepted > late_connections);
            eprintln!(
                "{late_connections} resolved connections exchanged KeepAlive after stop started"
            );
        }
    });
    browser.shutdown().unwrap().recv_timeout(TIMEOUT).unwrap();
}

fn start_runtime(name: &str) -> DeviceRuntime {
    DeviceRuntime::start(DeviceSpec {
        identity: DeviceIdentity {
            name: name.into(),
            ..DeviceIdentity::default()
        },
        network: NetworkConfig {
            port: 0,
            bind_address: Some(Ipv4Addr::LOCALHOST.to_string()),
            mdns_name: name.into(),
            mdns_txt_records: vec![("runtime".into(), name.into())],
            ..NetworkConfig::default()
        },
        buffers: Default::default(),
        objects: Vec::new(),
    })
    .unwrap()
}

fn browse_loopback(service_type: &str) -> (ServiceDaemon, Receiver<ServiceEvent>) {
    let browser = ServiceDaemon::new().unwrap();
    // One IPv4 interface gives the browser a single cache path for resolution and
    // goodbye packets. This still sends real multicast DNS queries and replies.
    browser.disable_interface(IfKind::All).unwrap();
    browser.enable_interface(IfKind::LoopbackV4).unwrap();
    let events = browser.browse(service_type).unwrap();
    assert!(matches!(
        events
            .recv_timeout(TIMEOUT)
            .expect("mDNS browse did not start"),
        ServiceEvent::SearchStarted(_)
    ));
    (browser, events)
}

fn assert_resolved(info: &ResolvedService, port: u16, txt: &str) {
    const KEEPALIVE: [u8; 12] = [0x3b, 0, 4, 0, 0, 0, 11, 4, 0, 1, 0, 1];
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
    assert_eq!(info.get_port(), port);
    assert_eq!(info.get_property_val_str("txtvers"), Some("1"));
    assert_eq!(info.get_property_val_str("protovers"), Some("4"));
    assert_eq!(info.get_property_val_str("runtime"), Some(txt));
    let ipv4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
    assert!(info
        .get_addresses()
        .iter()
        .any(|address| address.to_ip_addr() == ipv4));
    let address = SocketAddr::new(ipv4, port);
    let mut controller = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).unwrap();
    controller.set_read_timeout(Some(CONNECT_TIMEOUT)).unwrap();
    controller.write_all(&KEEPALIVE).unwrap();
    let mut reply = [0; KEEPALIVE.len()];
    controller.read_exact(&mut reply).unwrap();
    assert_eq!(reply, KEEPALIVE);
}
