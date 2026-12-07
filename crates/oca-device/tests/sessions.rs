//! Exercise isolation between concurrent control connections. A released
//! session frees its locks and subscriptions. Keep-alives and counters
//! remain scoped to the session that negotiated the heartbeat.

mod common;

use common::*;
use oca_device::{Disposition, KeepAliveConfig, Millis, Session};
use oca_types::OcaStatus;

/// `LockTotal` is an alias of `SetLockNoReadWrite`, method `1.3`. `Unlock` is `1.4`.
const LOCK_TOTAL: (u16, u16) = (1, 3);
const UNLOCK: (u16, u16) = (1, 4);
const SET_POSITION: (u16, u16) = (4, 2);
const GET_POSITION: (u16, u16) = (4, 1);
const ADD_SUBSCRIPTION2: (u16, u16) = (3, 8);

#[test]
fn a_total_lock_is_scoped_to_its_session_and_dies_with_it() {
    with_device(|device| {
        let (mut buf_a, mut buf_b) = ([0u8; 2048], [0u8; 2048]);
        let id_a = device.open_session();
        let id_b = device.open_session();
        assert_ne!(id_a, id_b);
        let mut a = Session::new(id_a, &mut buf_a, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut b = Session::new(id_b, &mut buf_b, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        // A locks the switch totally.
        device.feed(
            &mut a,
            &commands_pdu(&[Command::rrq(0, SWITCH, LOCK_TOTAL)]),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(wire.take()[0].0, id_a);

        // B is refused both a write and a read: LockNoReadWrite blocks everything.
        device.feed(
            &mut b,
            &commands_pdu(&[
                Command::rrq(1, SWITCH, SET_POSITION).with_params(1, vec![0x00, 0x01]),
                Command::rrq(2, SWITCH, GET_POSITION),
                Command::rrq(3, SWITCH, LOCK_TOTAL),
            ]),
            Millis::ZERO,
            &mut wire,
        );
        let statuses: Vec<OcaStatus> = wire
            .frames()
            .iter()
            .map(|frame| frame.expect_response().1)
            .collect();
        assert_eq!(
            statuses,
            vec![OcaStatus::Locked, OcaStatus::Locked, OcaStatus::Locked]
        );
        assert!(wire.take().iter().all(|(session, _)| *session == id_b));

        // A still has full access to what it holds.
        device.feed(
            &mut a,
            &commands_pdu(&[Command::rrq(4, SWITCH, GET_POSITION)]),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(wire.frames()[0].expect_response().1, OcaStatus::Ok);
        wire.take();

        // A disconnects. AES70-1 §26 rule 9: every lock it held goes with it.
        let closed = device.close_session(id_a);
        assert_eq!(closed.locks, 1);

        // B can now lock, and write.
        device.feed(
            &mut b,
            &commands_pdu(&[
                Command::rrq(5, SWITCH, LOCK_TOTAL),
                Command::rrq(6, SWITCH, SET_POSITION).with_params(1, vec![0x00, 0x02]),
            ]),
            Millis::ZERO,
            &mut wire,
        );
        let frames = wire.frames();
        assert_eq!(frames[0].expect_response().1, OcaStatus::Ok);
        assert_eq!(frames[1].expect_response().1, OcaStatus::Ok);
    });
}

#[test]
fn unlocking_is_idempotent_so_a_defensive_controller_is_not_punished() {
    with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        device.feed(
            &mut session,
            &commands_pdu(&[
                Command::rrq(0, SWITCH, UNLOCK),
                Command::rrq(1, SWITCH, LOCK_TOTAL),
                Command::rrq(2, SWITCH, UNLOCK),
                Command::rrq(3, SWITCH, UNLOCK),
            ]),
            Millis::ZERO,
            &mut wire,
        );
        for frame in wire.frames() {
            assert_eq!(frame.expect_response().1, OcaStatus::Ok);
        }
        assert_eq!(device.close_session(id).locks, 0);
    });
}

#[test]
fn subscriptions_die_with_their_session_and_stop_notifying() {
    with_device(|device| {
        let (mut buf_a, mut buf_b) = ([0u8; 2048], [0u8; 2048]);
        let id_a = device.open_session();
        let id_b = device.open_session();
        let mut a = Session::new(id_a, &mut buf_a, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut b = Session::new(id_b, &mut buf_b, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        for (session, handle) in [(&mut a, 0u32), (&mut b, 1)] {
            device.feed(
                session,
                &commands_pdu(&[
                    Command::rrq(handle, SUBSCRIPTION_MANAGER, ADD_SUBSCRIPTION2)
                        .with_params(3, subscription2_params(SWITCH, (1, 1))),
                ]),
                Millis::ZERO,
                &mut wire,
            );
        }
        wire.take();
        assert_eq!(device.registry().subscription_count(), 2);

        // A write on A notifies *both* sessions: a subscription is a property of the
        // session that made it, not of the session that caused the change.
        device.feed(
            &mut a,
            &commands_pdu(&[Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 1])]),
            Millis::ZERO,
            &mut wire,
        );
        let notified: Vec<oca_core::SessionId> = wire
            .take()
            .iter()
            .filter(|(_, bytes)| bytes[7] == 5) // PduType 5 = Notification2
            .map(|(session, _)| *session)
            .collect();
        assert_eq!(notified, vec![id_a, id_b]);

        // B disconnects: its subscription goes with it, and it stops being a destination.
        let closed = device.close_session(id_b);
        assert_eq!(closed.subscriptions, 1);
        assert_eq!(closed.locks, 0);
        assert_eq!(device.registry().subscription_count(), 1);

        device.feed(
            &mut a,
            &commands_pdu(&[Command::rrq(3, SWITCH, SET_POSITION).with_params(1, vec![0, 2])]),
            Millis::ZERO,
            &mut wire,
        );
        let notified: Vec<oca_core::SessionId> = wire
            .take()
            .iter()
            .filter(|(_, bytes)| bytes[7] == 5)
            .map(|(session, _)| *session)
            .collect();
        assert_eq!(notified, vec![id_a]);

        // Closing again changes nothing.
        assert_eq!(device.close_session(id_b), Default::default());
    });
}

#[test]
fn disabling_notifications_suspends_delivery_but_keeps_the_subscription() {
    with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        device.feed(
            &mut session,
            &commands_pdu(&[
                Command::rrq(0, SUBSCRIPTION_MANAGER, ADD_SUBSCRIPTION2)
                    .with_params(3, subscription2_params(SWITCH, (1, 1))),
                // DisableNotifications, method 3.3.
                Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 3)),
                Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 1]),
            ]),
            Millis::ZERO,
            &mut wire,
        );
        assert!(wire.take().iter().all(|(_, bytes)| bytes[7] != 5));
        assert_eq!(device.registry().subscription_count(), 1);

        device.feed(
            &mut session,
            &commands_pdu(&[
                // ReEnableNotifications, method 3.4.
                Command::rrq(3, SUBSCRIPTION_MANAGER, (3, 4)),
                Command::rrq(4, SWITCH, SET_POSITION).with_params(1, vec![0, 2]),
            ]),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(wire.take().iter().filter(|(_, b)| b[7] == 5).count(), 1);
    });
}

#[test]
fn a_device_initiated_change_notifies_the_same_subscribers() {
    with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        device.feed(
            &mut session,
            &commands_pdu(&[Command::rrq(0, SUBSCRIPTION_MANAGER, ADD_SUBSCRIPTION2)
                .with_params(3, subscription2_params(SWITCH, (1, 1)))]),
            Millis::ZERO,
            &mut wire,
        );
        wire.take();

        // No command involved: the device's own state changed and it says so, reading the
        // current value straight out of the tree.
        let counts = device
            .notify_property_changed(
                SWITCH,
                oca_types::PropertyId::new(4, 1),
                oca_core::PropertyChangeType::CurrentChanged,
                &mut wire,
            )
            .unwrap();
        assert_eq!(counts.delivered, 1);
        assert_eq!(counts.dropped, 0);
        assert_eq!(
            wire.frames(),
            vec![Frame::Notification2 {
                session: id,
                emitter: SWITCH,
                event: (1, 1),
                // Position is still its seeded default of 1 -- positions are 1-based --
                // marshalled bare between the id and the change type.
                data: vec![0x00, 0x04, 0x00, 0x01, 0x00, 0x01, 0x01],
            }]
        );
        wire.take();

        // An object that is not there, and a property its class does not declare.
        assert_eq!(
            device.notify_property_changed(
                oca_types::ONo::new(9999),
                oca_types::PropertyId::new(4, 1),
                oca_core::PropertyChangeType::CurrentChanged,
                &mut wire,
            ),
            Err(OcaStatus::BadONo)
        );
        assert_eq!(
            device.notify_property_changed(
                SWITCH,
                oca_types::PropertyId::new(9, 9),
                oca_core::PropertyChangeType::CurrentChanged,
                &mut wire,
            ),
            Err(OcaStatus::ParameterError)
        );
        assert!(wire.is_empty());
    });
}

/// Three negotiations per encoding before the controller goes quiet.
const SAMPLES: usize = 6;

/// The interval the controller announces below.
///
/// Two seconds because it is a whole number of seconds *and* representable in
/// milliseconds, so the same interval can be announced in both encodings and the two PDUs
/// differ in nothing but `PduSize`. That is the whole discriminator AES70-3 §6.2.5.1 gives
/// a device: 11 → `u16` seconds, 13 → `u32` milliseconds, with no unit flag anywhere.
const INTERVAL_MS: u32 = 2_000;

/// How finely the harness advances the clock while waiting for a self-driven heartbeat.
/// A divisor of the heartbeat period, so an off-by-one in the due test would show up as a
/// heartbeat at the wrong tick rather than being rounded away.
const STEP_MS: u64 = 250;

#[test]
fn a_sequence_of_keepalives_answers_its_own_session_and_never_moves_backwards() {
    with_device(|device| {
        let (mut buf_a, mut buf_b) = ([0u8; 1024], [0u8; 1024]);
        let id_a = device.open_session();
        let id_b = device.open_session();
        let mut a = Session::new(id_a, &mut buf_a, KeepAliveConfig::DEFAULT, Millis::ZERO);
        // B never speaks and is never spoken to. It is here so that "the keep-alive came
        // back on the right session" is a claim that could fail: with one connection open,
        // a device that stamped every PDU with the only session it has would pass.
        let b = Session::new(id_b, &mut buf_b, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        // Every tick at which the device put a keep-alive on the wire, in order.
        let mut observed: Vec<u64> = Vec::new();

        // Phase 1 — the controller heartbeats, alternating the two encodings. Each one is
        // answered at once and on the same session; AES70 Explorer sends no commands at
        // all until that answer arrives.
        for round in 0..SAMPLES {
            let now = Millis::new(round as u64 * u64::from(INTERVAL_MS));
            let announcement = if round % 2 == 0 {
                keepalive_seconds((INTERVAL_MS / 1_000) as u16)
            } else {
                keepalive_millis(INTERVAL_MS)
            };
            // The low byte of `PduSize`, which is the only thing telling the two apart.
            assert_eq!(announcement[6], if round % 2 == 0 { 11 } else { 13 });

            assert_eq!(
                device.feed(&mut a, &announcement, now, &mut wire),
                Disposition::Open
            );
            assert_eq!(
                a.keepalive().interval_ms(),
                INTERVAL_MS,
                "round {round}: the two encodings must negotiate the same interval"
            );
            assert_eq!(
                wire.frames(),
                vec![Frame::KeepAlive {
                    session: id_a,
                    millis: INTERVAL_MS
                }],
                "round {round}"
            );
            // The reply's encoding follows the *value*, not the request: two seconds is a
            // whole number of them, so it goes back in the 12-byte form either way.
            assert_eq!(wire.sent[0].1.len(), 12, "round {round}");
            assert_eq!(wire.sent[0].1[6], 11, "round {round}");
            wire.take();
            observed.push(now.get());
        }
        assert_eq!(a.stats().keepalives_rx, SAMPLES as u32);
        assert_eq!(a.stats().keepalives_tx, SAMPLES as u32);

        // Phase 2 — the controller goes quiet and the device heartbeats on its own. *When*
        // it does is the device's decision rather than the harness's, which is what gives
        // monotonicity content here: phase 1's timestamps are the ones this test chose.
        let last_reply = (SAMPLES as u64 - 1) * u64::from(INTERVAL_MS);
        let period = u64::from(a.keepalive().heartbeat_period_ms());
        assert_eq!(period, 1_500, "three quarters of the negotiated interval");

        // Stopping short of three missed intervals: past that the peer is declared dead,
        // which `controller_sequence.rs` covers.
        let deadline = last_reply + u64::from(INTERVAL_MS) * 3;
        let mut tick = last_reply;
        while tick + STEP_MS < deadline {
            tick += STEP_MS;
            assert_eq!(
                device.poll(&mut a, Millis::new(tick), &mut wire),
                Disposition::Open
            );
            for frame in wire.frames() {
                assert_eq!(
                    frame,
                    Frame::KeepAlive {
                        session: id_a,
                        millis: INTERVAL_MS
                    },
                    "tick {tick}"
                );
                observed.push(tick);
            }
            wire.take();
        }

        // The device's own heartbeats land exactly one period apart, for as long as the
        // peer is alive.
        let heartbeats: Vec<u64> = (1..=3).map(|n| last_reply + period * n).collect();
        assert_eq!(&observed[SAMPLES..], heartbeats.as_slice());

        // Monotonic across the whole sequence, and deliberately non-strict: an inbound
        // keep-alive arms an immediate reply no matter how recently one went out, so two
        // can legitimately share a tick. The clock must observe their timestamps
        // in nondecreasing order.
        assert!(
            observed.windows(2).all(|pair| pair[1] >= pair[0]),
            "keep-alive timestamps ran backwards: {observed:?}"
        );
        assert_eq!(observed.len(), SAMPLES + heartbeats.len());

        // B was never a destination and never saw a byte.
        assert_eq!(b.stats(), Default::default());
        assert!(!b.keepalive().peer_seen());
    });
}

#[test]
fn session_identities_are_never_the_reserved_local_one() {
    with_device(|device| {
        for _ in 0..1000 {
            assert!(!device.open_session().is_local());
        }
    });
}
