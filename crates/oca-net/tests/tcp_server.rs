//! The TCP server, driven by raw `TcpStream` controllers over real sockets.
//!
//! Every test here starts a device on an OS-assigned port (`127.0.0.1:0`), so they can run
//! concurrently and cannot collide with a device already listening on 65000.
//!
//! What they cover, and why each one exists:
//!
//! | Test | The failure it catches |
//! |---|---|
//! | the controller opening | a device that never keep-alives, which AES70 Explorer reports as nothing at all |
//! | two connections locking | a global lock flag rather than per-session lock state |
//! | a disconnect mid-PDU | a teardown path that forgets `close_session`, bricking a locked object until reboot |
//! | a malformed stream | a framing error that takes the listener, or another connection, with it |

mod common;

use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use oca_net::{Advertisement, Server, ServerConfig, ServerError, ServerHandle};
use oca_types::{OcaStatus, PropertyId};
use socket2::SockRef;

/// `OcaList<OcaObjectIdentification>` for a root block holding one `OcaSwitch` (`1.1.1.4`,
/// version 3) at ONo 4096. `ClassID` is `String16`, not a dotted string.
const MEMBERS: &[u8] = &[
    0x00, 0x01, // one member
    0x00, 0x00, 0x10, 0x00, // ONo 4096
    0x00, 0x04, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x04, // ClassID 1.1.1.4
    0x00, 0x03, // ClassVersion 3
];

#[test]
fn the_controller_opening_sequence_survives_a_real_socket() {
    let server = TestServer::start();
    let mut controller = server.connect();

    // The hard gate: `KeepAlive(1 s)` in, the device's own keep-alive back, byte for byte.
    controller.send(&GOLDEN_KEEPALIVE);
    controller.expect_keepalive();

    // Only now does a real controller send anything. `GetActionObjects` on the hard-coded
    // root block is the enumeration every later exchange depends on.
    controller.send(&command_pdu(Command::rrq(
        1,
        ROOT_BLOCK,
        GET_ACTION_OBJECTS,
    )));
    let response = controller.response(1);
    assert_eq!(response.status, OcaStatus::Ok);
    assert_eq!(response.count, 1);
    assert_eq!(response.parameters, MEMBERS.to_vec());

    let report = server.shutdown();
    assert_eq!(report.stats.accepted, 1);
    assert_eq!(report.stats.closed, 1);
    assert_eq!(report.stats.rejected, 0);
    assert_eq!(report.subscriptions, 0);
    assert!(report.stats.bytes_out >= 12);
}

#[test]
fn the_device_keepalives_a_silent_peer_without_being_asked() {
    // `Device::feed` deliberately does not heartbeat; `Device::poll` owns that, and the
    // server's ticker is what calls it. A device that only answers keep-alives it was sent
    // is dropped by AES70.js after three missed intervals.
    let server = TestServer::start();
    let mut controller = server.connect();
    controller.expect_keepalive();
    drop(controller);
    let _report = server.shutdown();
}

#[test]
fn a_second_connection_loses_the_lock_and_wins_it_back_when_the_first_disconnects() {
    // Exactly what `AES70.js/tests/device/locking.js` does: a second connection, a
    // `LockTotal` on the first, `Locked` (3) for the loser, and the lock released when the
    // winner's connection dies.
    let server = TestServer::start();

    let mut alice = server.connect();
    alice.handshake();
    alice.send(&command_pdu(Command::rrq(10, SWITCH, LOCK_TOTAL)));
    assert_eq!(alice.response(10).status, OcaStatus::Ok);

    let mut bob = server.connect();
    bob.handshake();
    bob.send(&command_pdu(Command::rrq(20, SWITCH, LOCK_TOTAL)));
    assert_eq!(
        bob.response(20).status,
        OcaStatus::Locked,
        "the second connection must lose the lock, not share it"
    );

    // AES70-1 §26 rule 9: Alice's lock dies with her connection.
    drop(alice);

    let mut handle = 21;
    let acquired = eventually(Duration::from_secs(5), || {
        handle += 1;
        bob.send(&command_pdu(Command::rrq(handle, SWITCH, LOCK_TOTAL)));
        bob.response(handle).status == OcaStatus::Ok
    });
    assert!(acquired, "the lock was never released by the dead session");

    let report = server.shutdown();
    assert_eq!(report.stats.accepted, 2);
}

#[test]
fn a_peer_that_vanishes_mid_pdu_releases_its_locks_and_its_subscriptions() {
    let server = TestServer::start();

    let mut alice = server.connect();
    alice.handshake();

    // A subscription and a lock, both bound to Alice's session.
    alice.send(&command_pdu(
        Command::rrq(30, SUBSCRIPTION_MANAGER, ADD_SUBSCRIPTION2)
            .with_params(3, subscription2_params(SWITCH, (1, 1))),
    ));
    assert_eq!(alice.response(30).status, OcaStatus::Ok);
    alice.send(&command_pdu(Command::rrq(31, SWITCH, LOCK_TOTAL)));
    assert_eq!(alice.response(31).status, OcaStatus::Ok);

    // Half a PDU, then the socket vanishes. The runtime is left holding an incomplete
    // frame, which is the state a teardown path is most likely to skip.
    let whole = command_pdu(Command::rrq(32, SWITCH, LOCK_TOTAL));
    alice.send(&whole[..8]);
    drop(alice);

    let mut bob = server.connect();
    bob.handshake();
    let mut handle = 40;
    let acquired = eventually(Duration::from_secs(5), || {
        handle += 1;
        bob.send(&command_pdu(Command::rrq(handle, SWITCH, LOCK_TOTAL)));
        bob.response(handle).status == OcaStatus::Ok
    });
    assert!(acquired, "a lock survived the session that held it");

    let report = server.shutdown();
    // Bob never subscribed, so anything left here is Alice's — and Alice's session was
    // never closed cleanly, which is the point.
    assert_eq!(
        report.subscriptions, 0,
        "a subscription survived the session that held it"
    );
}

#[test]
fn a_malformed_stream_closes_only_its_own_connection() {
    let server = TestServer::start();

    let mut good = server.connect();
    good.handshake();

    // AES70-3 §6.2.1.1: a bad `SyncVal` has no resynchronisation rule, so the connection
    // must close. It must not take the listener, or anyone else, with it.
    let mut bad = server.connect();
    bad.send(&[0xFF; 32]);
    assert!(
        bad.wait_for_close(Duration::from_secs(5)),
        "a malformed stream did not close its own connection"
    );

    // The healthy connection is untouched.
    good.send(&command_pdu(Command::rrq(
        50,
        ROOT_BLOCK,
        GET_ACTION_OBJECTS,
    )));
    let response = good.response(50);
    assert_eq!(response.status, OcaStatus::Ok);
    assert_eq!(response.parameters, MEMBERS.to_vec());

    // And the listener still accepts.
    let mut fresh = server.connect();
    fresh.handshake();
    fresh.send(&command_pdu(Command::rrq(51, SWITCH, LOCK_TOTAL)));
    assert_eq!(fresh.response(51).status, OcaStatus::Ok);

    let report = server.shutdown();
    assert_eq!(report.stats.accepted, 3);
    assert!(
        report.stats.framing_errors >= 1,
        "the framing failure was not recorded"
    );
}

#[test]
fn port_zero_resolves_to_a_real_port_and_shutdown_closes_live_connections() {
    let server = TestServer::start();
    let addr = server.addr();
    assert_ne!(addr.port(), 0, "port 0 must resolve to what the OS chose");

    let mut controller = server.connect();
    controller.handshake();
    controller.send(&command_pdu(
        Command::rrq(70, SUBSCRIPTION_MANAGER, ADD_SUBSCRIPTION2)
            .with_params(3, subscription2_params(SWITCH, (1, 1))),
    ));
    assert_eq!(controller.response(70).status, OcaStatus::Ok);

    let report = server.shutdown();
    assert_eq!(report.stats.accepted, 1);
    assert_eq!(report.stats.closed, 1);
    // Shutdown runs the same teardown as any other exit path, subscription sweep included.
    assert_eq!(report.subscriptions, 0);
    assert!(
        controller.wait_for_close(Duration::from_secs(5)),
        "shutdown must close live connections, not orphan them"
    );
}

#[test]
fn the_advertisement_publishes_the_port_the_listener_actually_bound() {
    // The wiring that matters: with port 0 the config's port is meaningless, so the SRV
    // record has to carry `local_addr().port()` or a controller resolves the device and
    // then cannot connect to it.
    let config = ServerConfig::new(SocketAddr::from(([127, 0, 0, 1], 0)))
        .advertising(Advertisement::new("oca-net test device"));
    match Server::bind(config) {
        Ok(server) => {
            let advertisement = server
                .advertisement()
                .expect("advertising was configured but no guard was produced");
            assert_eq!(advertisement.port(), server.local_addr().port());
            assert_ne!(advertisement.port(), 0);
            assert!(advertisement.fullname().ends_with("._oca._tcp.local."));
        }
        // A sandbox with no usable multicast interface. The advertiser has its own tests;
        // this one is only about which port reaches it.
        Err(ServerError::Discovery(_)) => {}
        Err(other) => panic!("unexpected bind failure: {other}"),
    }
}

#[test]
fn session_count_excludes_refused_connections_and_clears_on_shutdown() {
    let server = TestServer::with_config(|mut config| {
        config.max_connections = 1;
        config
    });
    let handle = server.handle();
    let poll_interval = ServerConfig::default().poll_interval;

    let mut first = server.connect();
    first.handshake();
    assert_eq!(handle.session_count(), 1);

    let mut second = TcpStream::connect(server.addr()).unwrap();
    second.set_read_timeout(Some(poll_interval)).unwrap();
    assert_eq!(second.read(&mut [0]).unwrap(), 0, "expected refusal");
    assert_eq!(handle.session_count(), 1);

    // The first connection is unaffected.
    first.send(&command_pdu(Command::rrq(
        60,
        ROOT_BLOCK,
        GET_ACTION_OBJECTS,
    )));
    assert_eq!(first.response(60).status, OcaStatus::Ok);

    let report = server.shutdown();
    assert_eq!(report.stats.rejected, 1);
    assert_eq!(handle.session_count(), 0);
}

#[test]
fn session_count_falls_within_one_poll_interval_after_tcp_reset() {
    let server = TestServer::start();
    let handle = server.handle();
    let poll_interval = ServerConfig::default().poll_interval;
    let controller = TcpStream::connect(server.addr()).unwrap();
    wait_for_session_count(&handle, 1, Instant::now() + poll_interval);

    SockRef::from(&controller)
        .set_linger(Some(Duration::ZERO))
        .unwrap();
    drop(controller);
    wait_for_session_count(&handle, 0, Instant::now() + poll_interval);
}

#[test]
fn session_count_falls_when_a_silent_controller_times_out() {
    let poll_interval = Duration::from_millis(40);
    let server = TestServer::with_config(|mut config| {
        config.poll_interval = poll_interval;
        config
    });
    let handle = server.handle();
    let mut controller = server.connect();
    let keepalive = pdu(4, 1, &120u32.to_be_bytes());
    let sent = Instant::now();
    controller.send(&keepalive);
    let reply = controller.read_pdu();
    // The device can send its initial default heartbeat before reading ours.
    if reply == GOLDEN_KEEPALIVE {
        assert_eq!(controller.read_pdu(), keepalive);
    } else {
        assert_eq!(reply, keepalive);
    }
    let acknowledged = Instant::now();
    assert_eq!(handle.session_count(), 1);

    // Retain the socket while sending nothing. Three 120 ms intervals must elapse.
    let timeout = Duration::from_millis(360);
    let deadline = acknowledged + timeout + 2 * poll_interval + Duration::from_millis(1);
    let closed = wait_for_session_count(&handle, 0, deadline);
    assert!(closed >= sent + timeout, "session timed out too soon");
    assert_eq!(server.shutdown().stats.peer_timeouts, 1);
}

fn wait_for_session_count(handle: &ServerHandle, expected: usize, deadline: Instant) -> Instant {
    loop {
        let now = Instant::now();
        let count = handle.session_count();
        assert!(
            now < deadline,
            "expected {expected} open sessions by the deadline, saw {count}"
        );
        if count == expected {
            return now;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn the_injection_backlog_is_bounded_across_cloned_handles_and_recovers() {
    const POSITION: PropertyId = PropertyId::new(4, 1);
    const TIMEOUT: Duration = Duration::from_secs(5);

    let config = ServerConfig::new(SocketAddr::from(([127, 0, 0, 1], 0)));
    let server = Server::bind(config).unwrap();
    let handle = server.handle();
    let injection = handle.injection_handle();
    let other_producer = injection.clone();

    // Hold off serving so the 32 accepted submissions remain in the inbox.
    let receipts: Vec<_> = (0..32)
        .map(|_| {
            injection
                .inject_property_changed(SWITCH, POSITION, &[0, 2])
                .unwrap()
        })
        .collect();
    let excess = other_producer
        .inject_property_changed(SWITCH, POSITION, &[0, 3])
        .unwrap();
    assert_eq!(excess.try_recv(), Ok(Err(OcaStatus::Busy)));

    let device_thread = thread::spawn(move || with_device(|device| server.serve(device)));
    let drained = receipts.into_iter().try_for_each(|receipt| {
        let result = receipt.recv_timeout(TIMEOUT);
        if result == Ok(Ok(Default::default())) {
            Ok(())
        } else {
            Err(result)
        }
    });
    let retry = other_producer
        .inject_property_changed(SWITCH, POSITION, &[0, 3])
        .map(|receipt| receipt.recv_timeout(TIMEOUT));
    handle.shutdown();
    device_thread.join().unwrap().unwrap();

    assert_eq!(drained, Ok(()));
    assert_eq!(retry, Ok(Ok(Ok(Default::default()))));
}
