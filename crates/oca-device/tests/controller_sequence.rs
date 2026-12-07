//! Replays the exact exchange `docs/spec/controller-expectations.md` §2a captured off the
//! wire between AES70 Explorer and a device, and requires the runtime to answer it byte
//! for byte — first whole, then with the input fragmented one byte at a time.
//!
//! ```text
//! RX  KeepAlive(1 s)
//! TX  KeepAlive(1 s)                       <-- REQUIRED, unblocks the controller
//! RX  [ AddSubscription2(ONo 100, 1.1) , GetActionObjects(100) ]   <-- ONE PDU
//! TX  Response(handle 0, Ok, 0 params)
//! TX  Response(handle 1, Ok, 1 param = OcaList<OcaObjectIdentification>)
//! RX  GetRole(4096)
//! TX  Response(handle 2, Ok, 1 param = OcaString)
//! RX  [ AddSubscription2(ONo 4096, 1.1) , GetPosition(4096) ]
//! TX  Response(handle 3, Ok, 0 params)
//! TX  Response(handle 4, Ok, 3 params = value, min, max)
//! RX  SetPosition(4096, 2)
//! TX  Notification2 ONo 4096 event 1.1     <-- payload asserted byte for byte
//! TX  Response(handle 5, Ok, 0 params)
//! ```

mod common;

use common::*;
use oca_device::{Device, Disposition, KeepAliveConfig, Millis, Session};
use oca_types::{ONo, OcaStatus};

/// The controller's side of the exchange, in the order it puts it on the wire.
fn script() -> Vec<Vec<u8>> {
    vec![
        keepalive_seconds(1),
        // The Explorer subscribes to the root block and enumerates it in a single PDU.
        commands_pdu(&[
            Command::rrq(0, SUBSCRIPTION_MANAGER, (3, 8))
                .with_params(3, subscription2_params(ROOT_BLOCK, (1, 1))),
            Command::rrq(1, ROOT_BLOCK, (3, 5)),
        ]),
        // GetRole per member.
        commands_pdu(&[Command::rrq(2, SWITCH, (1, 5))]),
        // Opening the object: subscribe to it, then read its properties.
        commands_pdu(&[
            Command::rrq(3, SUBSCRIPTION_MANAGER, (3, 8))
                .with_params(3, subscription2_params(SWITCH, (1, 1))),
            Command::rrq(4, SWITCH, (4, 1)),
        ]),
        // Dragging the slider.
        commands_pdu(&[Command::rrq(5, SWITCH, (4, 2)).with_params(1, vec![0x00, 0x02])]),
    ]
}

/// `OcaList<OcaObjectIdentification>` for a root block holding one `OcaSwitch` (`1.1.1.4`,
/// version 3) at ONo 4096. `ClassID` is `String16`, not a dotted string.
const MEMBERS: &[u8] = &[
    0x00, 0x01, // one member
    0x00, 0x00, 0x10, 0x00, // ONo 4096
    0x00, 0x04, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x04, // ClassID 1.1.1.4
    0x00, 0x03, // ClassVersion 3
];

/// `OcaPropertyChangedEventData` for `Position = 2`: `PropertyID(4.1) ‖ u16 ‖
/// CurrentChanged`, with no length prefix on the value.
const POSITION_CHANGED: &[u8] = &[0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x01];

/// Drives one connection through `script`, optionally splitting every PDU into single
/// bytes, and returns everything the device put on the wire.
fn run(device: &mut Device<'_>, fragment: bool) -> Vec<Frame> {
    let mut buffer = [0u8; 4096];
    let id = device.open_session();
    let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
    let mut wire = Wire::default();

    for message in script() {
        let disposition = if fragment {
            let mut last = Disposition::Open;
            for byte in &message {
                last = device.feed(&mut session, &[*byte], Millis::new(1), &mut wire);
                assert!(last.is_open(), "fragmented feed closed the connection");
            }
            last
        } else {
            device.feed(&mut session, &message, Millis::new(1), &mut wire)
        };
        assert_eq!(disposition, Disposition::Open);
    }
    assert_eq!(session.id(), id);
    wire.frames()
}

fn expected(session: oca_core::SessionId) -> Vec<Frame> {
    vec![
        // The device answers the keep-alive before anything else. Until this arrives the
        // Explorer sends no commands at all.
        Frame::KeepAlive {
            session,
            millis: 1000,
        },
        Frame::Response {
            session,
            handle: 0,
            status: OcaStatus::Ok,
            count: 0,
            parameters: Vec::new(),
        },
        Frame::Response {
            session,
            handle: 1,
            status: OcaStatus::Ok,
            count: 1,
            parameters: MEMBERS.to_vec(),
        },
        Frame::Response {
            session,
            handle: 2,
            status: OcaStatus::Ok,
            count: 1,
            parameters: b"\x00\x06Switch".to_vec(),
        },
        Frame::Response {
            session,
            handle: 3,
            status: OcaStatus::Ok,
            count: 0,
            parameters: Vec::new(),
        },
        Frame::Response {
            session,
            handle: 4,
            status: OcaStatus::Ok,
            count: 3,
            // Position, PositionMin, PositionMax. The fixture sets only `PositionMax`;
            // the other two are the generator's seeded 1. Positions are 1-based, so a
            // `0..=0` range would invite the conformance suite to write the property
            // out of range, and a value of 0 inside a 1-based range is a triple no
            // controller can render.
            parameters: vec![0x00, 0x01, 0x00, 0x01, 0x00, 0x04],
        },
        // The notification is raised inside dispatch, so it precedes the response to the
        // command that caused it. AES70 imposes no ordering between the two: notifications
        // and responses live in different spaces on the controller (`client_connection.js`
        // matches responses by handle and notifications by emitter).
        Frame::Notification2 {
            session,
            emitter: SWITCH,
            event: (1, 1),
            data: POSITION_CHANGED.to_vec(),
        },
        Frame::Response {
            session,
            handle: 5,
            status: OcaStatus::Ok,
            count: 0,
            parameters: Vec::new(),
        },
    ]
}

#[test]
fn the_captured_explorer_sequence_is_answered_exactly() {
    with_device(|device| {
        let frames = run(device, false);
        assert_eq!(frames, expected(oca_core::SessionId::new(1)));
        assert_eq!(device.registry().subscription_count(), 2);
    });
}

#[test]
fn the_same_sequence_fragmented_one_byte_at_a_time_is_identical() {
    // Two fresh devices, so the only difference between the runs is how the bytes were
    // chopped up. AES70.js's conformance runner re-runs every test through a proxy that
    // splits writes at random byte boundaries; this is that property, at its worst case.
    let whole = with_device(|device| run(device, false));
    let fragmented = with_device(|device| run(device, true));
    assert_eq!(whole, fragmented);
    assert_eq!(whole, expected(oca_core::SessionId::new(1)));
}

#[test]
fn the_device_answers_the_keepalive_before_it_is_asked_anything() {
    with_device(|device| {
        let mut buffer = [0u8; 1024];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        // Nothing at all until the controller speaks — `feed` is a pure function of its
        // input, and the controller has sent nothing.
        assert!(wire.is_empty());
        assert!(!session.keepalive().peer_seen());

        device.feed(
            &mut session,
            &keepalive_seconds(1),
            Millis::new(5),
            &mut wire,
        );
        assert!(session.keepalive().peer_seen());
        assert_eq!(session.stats().keepalives_rx, 1);
        assert_eq!(session.stats().keepalives_tx, 1);
        assert_eq!(session.stats().commands, 0);
        assert_eq!(
            wire.frames(),
            vec![Frame::KeepAlive {
                session: id,
                millis: 1000
            }]
        );
        // …and the reply is the exact 12 bytes the controller sent us, which is the
        // golden vector in `docs/spec/controller-expectations.md` §2a.
        assert_eq!(wire.sent[0].1, keepalive_seconds(1));
    });
}

#[test]
fn the_millisecond_keepalive_encoding_is_understood_and_mirrored() {
    with_device(|device| {
        let mut buffer = [0u8; 1024];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        // PduSize 13 => u32 milliseconds. The length is the only discriminator.
        device.feed(
            &mut session,
            &keepalive_millis(1_500),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(session.keepalive().interval_ms(), 1_500);
        assert_eq!(
            wire.frames(),
            vec![Frame::KeepAlive {
                session: id,
                millis: 1_500
            }]
        );
        // 1500 ms is not a whole number of seconds, so it goes back out as a u32.
        assert_eq!(wire.sent[0].1.len(), 14);
        assert_eq!(wire.sent[0].1[6], 13); // PduSize
    });
}

#[test]
fn the_device_heartbeats_on_its_own_and_gives_up_after_three_missed_intervals() {
    with_device(|device| {
        let mut buffer = [0u8; 1024];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        device.feed(&mut session, &keepalive_seconds(1), Millis::ZERO, &mut wire);
        wire.take();

        // Three quarters of the negotiated interval, as AES70.js does.
        assert_eq!(
            device.poll(&mut session, Millis::new(749), &mut wire),
            Disposition::Open
        );
        assert!(wire.is_empty());
        assert_eq!(
            device.poll(&mut session, Millis::new(750), &mut wire),
            Disposition::Open
        );
        assert_eq!(wire.take().len(), 1);

        // Silence for three whole intervals is a dead peer.
        assert_eq!(
            device.poll(&mut session, Millis::new(3_000), &mut wire),
            Disposition::Open
        );
        assert_eq!(
            device.poll(&mut session, Millis::new(3_001), &mut wire),
            Disposition::Close(oca_device::CloseReason::PeerTimeout)
        );
    });
}

#[test]
fn a_plain_command_gets_no_response_but_still_notifies() {
    with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        device.feed(
            &mut session,
            &commands_pdu(&[Command::rrq(0, SUBSCRIPTION_MANAGER, (3, 8))
                .with_params(3, subscription2_params(SWITCH, (1, 1)))]),
            Millis::ZERO,
            &mut wire,
        );
        wire.take();

        // Ocp1Cmd (PduType 0): no response required.
        device.feed(
            &mut session,
            &commands_pdu(&[Command::rrq(9, SWITCH, (4, 2))
                .with_params(1, vec![0x00, 0x03])
                .no_response()]),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(
            wire.frames(),
            vec![Frame::Notification2 {
                session: id,
                emitter: SWITCH,
                event: (1, 1),
                data: vec![0x00, 0x04, 0x00, 0x01, 0x00, 0x03, 0x01],
            }]
        );
        assert_eq!(session.stats().commands, 2);
        assert_eq!(session.stats().responses, 1);
    });
}

#[test]
fn ev1_falls_back_cleanly_and_delivers_a_notification1_with_its_context() {
    with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        // The magic subscriber AES70.js sends when it falls back: ONo 1055, method 1.1.
        device.feed(
            &mut session,
            &commands_pdu(&[Command::rrq(0, SUBSCRIPTION_MANAGER, (3, 1)).with_params(
                5,
                subscription1_params(SWITCH, (1, 1), (1055, 1, 1), &[0xC0, 0xDE]),
            )]),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(wire.take()[0].0, id);

        device.feed(
            &mut session,
            &commands_pdu(&[Command::rrq(1, SWITCH, (4, 2)).with_params(1, vec![0x00, 0x01])]),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(
            wire.frames()[0],
            Frame::Notification1 {
                session: id,
                target: ONo::new(1055),
                context: vec![0xC0, 0xDE],
                emitter: SWITCH,
                data: vec![0x00, 0x04, 0x00, 0x01, 0x00, 0x01, 0x01],
            }
        );
    });
}

#[test]
fn an_unimplemented_method_answers_not_implemented_and_an_absent_manager_bad_ono() {
    with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        device.feed(
            &mut session,
            &commands_pdu(&[
                // A manager that does not exist. `BadONo` (5) is the *only* status
                // AES70.js reads as "this manager is absent"; anything else aborts the
                // controller's whole device fetch.
                Command::rrq(0, ONo::new(7), (1, 1)),
                // Declared by OcaBlock but not implemented here.
                Command::rrq(1, ROOT_BLOCK, (3, 3)),
                // Declared by no class at all.
                Command::rrq(2, ROOT_BLOCK, (3, 250)),
            ]),
            Millis::ZERO,
            &mut wire,
        );

        let frames = wire.frames();
        assert_eq!(frames[0].expect_response().1, OcaStatus::BadONo);
        assert_eq!(frames[1].expect_response().1, OcaStatus::NotImplemented);
        assert_eq!(frames[2].expect_response().1, OcaStatus::BadMethod);
    });
}
