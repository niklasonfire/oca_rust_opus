//! Device Reset is optional in AES70-3 §8.3. The Device Manager in this
//! stack exposes the declared reset methods as stubs. These tests use
//! synthetic reset inputs to check the status, state, and session isolation
//! that a controller can observe on an OCP.1 control stream.

mod common;

use common::*;
use oca_classes::OCA_DEVICE_MANAGER;
use oca_codec::CodecError;
use oca_device::{CloseReason, Device, Disposition, KeepAliveConfig, Millis, Session};
use oca_types::{MethodId, OcaStatus, ONO_DEVICE_MANAGER};

/// `OcaDeviceManager.SetResetKey`.
const SET_RESET_KEY: (u16, u16) = (3, 14);
/// `GetResetCause` — implemented, and the witness that `SetResetKey` changed no state.
const GET_RESET_CAUSE: (u16, u16) = (3, 15);
/// `ClearResetCause`, another declared optional method.
const CLEAR_RESET_CAUSE: (u16, u16) = (3, 16);
/// Declared by no class at any level: the control for `NotImplemented` not being a blanket
/// answer for everything the device manager does not do.
const NO_SUCH_METHOD: (u16, u16) = (3, 250);

const LOCK_TOTAL: (u16, u16) = (1, 3);
const SET_POSITION: (u16, u16) = (4, 2);
const GET_POSITION: (u16, u16) = (4, 1);
const ADD_SUBSCRIPTION2: (u16, u16) = (3, 8);

// Fixture keys are arbitrary. Both include zero and non-ASCII bytes so the
// command builder exercises the fixed-length binary encoding.
const TEST_KEY: [u8; 16] = *b"\x00reset-fixture!\xe1";
const ALT_KEY: [u8; 16] = *b"\xd4invalid-reset\x00!";

// TEST-NET-1 and an administratively scoped multicast group (RFC 2365).
const UNICAST: ([u8; 4], u16) = ([192, 0, 2, 73], 62_002);
const MULTICAST: ([u8; 4], u16) = ([239, 42, 18, 9], 62_077);

/// `SetResetKey(OcaBlobFixedLen<16> Key, OcaBlob ResetAddress)`.
///
/// The fixed-length blob carries **no** length prefix; the address blob does, and for
/// OCP.1 over IP its payload is an `Ocp1IPNetworkAddress` — four IPv4 bytes then a `u16`
/// port (AES70-3 §8.1.1).
fn set_reset_key_params(key: &[u8; 16], address: ([u8; 4], u16)) -> Vec<u8> {
    let (host, port) = address;
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(key);
    out.extend_from_slice(&6u16.to_be_bytes());
    out.extend_from_slice(&host);
    out.extend_from_slice(&port.to_be_bytes());
    out
}

/// The DeviceReset message (AES70-3 §6.2.6, Figure 7): a bare 24-byte datagram with no
/// `SyncVal` and no `Ocp1Header` at all — sentinel `0xDEAFDADACAFEBABE`, then the key.
fn reset_datagram(key: &[u8; 16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(&0xDEAF_DADA_CAFE_BABE_u64.to_be_bytes());
    out.extend_from_slice(key);
    out
}

fn method_name(id: (u16, u16)) -> Option<&'static str> {
    OCA_DEVICE_MANAGER
        .find_method(MethodId::new(id.0, id.1))
        .map(|method| method.name)
}

/// One command on a fresh device, and the response frame it produced.
fn answer(command: Command) -> Frame {
    with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        let disposition = device.feed(
            &mut session,
            &commands_pdu(&[command]),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(disposition, Disposition::Open);
        assert_eq!(session.stats().commands, 1);
        assert_eq!(session.stats().responses, 1);

        let frames = wire.frames();
        assert_eq!(
            frames.len(),
            1,
            "the command must be answered, never dropped"
        );
        frames.into_iter().next().expect("one frame")
    })
}

#[test]
fn the_method_ids_under_test_are_the_ones_the_class_model_names() {
    assert_eq!(method_name(SET_RESET_KEY), Some("SetResetKey"));
    assert_eq!(method_name(GET_RESET_CAUSE), Some("GetResetCause"));
    assert_eq!(method_name(CLEAR_RESET_CAUSE), Some("ClearResetCause"));
    assert_eq!(method_name(NO_SUCH_METHOD), None);

    // `SetResetKey(Key, ResetAddress)` takes two parameters and returns none, which is the
    // signature `set_reset_key_params` marshals for.
    let set_reset_key = OCA_DEVICE_MANAGER
        .find_method(MethodId::new(SET_RESET_KEY.0, SET_RESET_KEY.1))
        .expect("declared");
    assert_eq!((set_reset_key.params, set_reset_key.returns), (2, 0));
}

#[test]
fn set_reset_key_answers_exactly_not_implemented() {
    let session = oca_core::SessionId::new(1);
    assert_eq!(
        answer(
            Command::rrq(0, ONO_DEVICE_MANAGER, SET_RESET_KEY)
                .with_params(2, set_reset_key_params(&TEST_KEY, UNICAST))
        ),
        Frame::Response {
            session,
            handle: 0,
            status: OcaStatus::NotImplemented,
            count: 0,
            parameters: Vec::new(),
        }
    );
}

#[test]
fn reset_key_stub_rejects_all_parameter_shapes_without_decoding() {
    // An unsupported method returns NotImplemented even with malformed
    // arguments. Returning ParameterError would make the stub depend on decoding.
    let calls = [
        Command::rrq(0, ONO_DEVICE_MANAGER, SET_RESET_KEY)
            .with_params(2, set_reset_key_params(&TEST_KEY, UNICAST)),
        Command::rrq(1, ONO_DEVICE_MANAGER, SET_RESET_KEY)
            .with_params(2, set_reset_key_params(&TEST_KEY, MULTICAST)),
        Command::rrq(2, ONO_DEVICE_MANAGER, SET_RESET_KEY)
            .with_params(2, set_reset_key_params(&ALT_KEY, UNICAST)),
        Command::rrq(3, ONO_DEVICE_MANAGER, SET_RESET_KEY)
            .with_params(2, set_reset_key_params(&ALT_KEY, MULTICAST)),
        // A point-to-point controller sends a null `ResetAddress` (§9.3): an empty blob.
        Command::rrq(4, ONO_DEVICE_MANAGER, SET_RESET_KEY).with_params(2, {
            let mut params = TEST_KEY.to_vec();
            params.extend_from_slice(&0u16.to_be_bytes());
            params
        }),
        // Truncated, and absent entirely.
        Command::rrq(5, ONO_DEVICE_MANAGER, SET_RESET_KEY).with_params(2, vec![0xFF, 0xFF, 0xFF]),
        Command::rrq(6, ONO_DEVICE_MANAGER, SET_RESET_KEY),
    ];

    for command in calls {
        let handle = command.handle;
        let frame = answer(command);
        let (answered, status, count, parameters) = frame.expect_response();
        assert_eq!(answered, handle);
        assert_eq!(status, OcaStatus::NotImplemented, "handle {handle}");
        assert_eq!(count, 0, "handle {handle}");
        assert!(parameters.is_empty(), "handle {handle}");
    }
}

#[test]
fn not_implemented_is_a_verdict_on_this_method_and_not_a_blanket_answer() {
    // If everything on the device manager answered `NotImplemented`, the assertion above
    // would prove nothing. Its neighbours do not.
    let statuses: Vec<OcaStatus> = with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        device.feed(
            &mut session,
            &commands_pdu(&[
                Command::rrq(0, ONO_DEVICE_MANAGER, GET_RESET_CAUSE),
                Command::rrq(1, ONO_DEVICE_MANAGER, CLEAR_RESET_CAUSE),
                Command::rrq(2, ONO_DEVICE_MANAGER, NO_SUCH_METHOD),
            ]),
            Millis::ZERO,
            &mut wire,
        );
        wire.frames()
            .iter()
            .map(|frame| frame.expect_response().1)
            .collect()
    });

    assert_eq!(
        statuses,
        vec![
            // Implemented.
            OcaStatus::Ok,
            // Declared but stubbed, like `SetResetKey`.
            OcaStatus::NotImplemented,
            // Not declared anywhere — the status `SetResetKey` must never return.
            OcaStatus::BadMethod,
        ]
    );
}

/// `GetResetCause` on `session`, as `(status, marshalled value)`.
fn read_reset_cause(
    device: &mut Device<'_>,
    session: &mut Session<'_>,
    wire: &mut Wire,
    handle: u32,
) -> (OcaStatus, Vec<u8>) {
    device.feed(
        session,
        &commands_pdu(&[Command::rrq(handle, ONO_DEVICE_MANAGER, GET_RESET_CAUSE)]),
        Millis::ZERO,
        wire,
    );
    let frames = wire.frames();
    let (_, status, _, parameters) = frames[0].expect_response();
    let value = parameters.to_vec();
    wire.take();
    (status, value)
}

#[test]
fn set_reset_key_performs_no_action() {
    with_device(|device| {
        let mut buffer = [0u8; 2048];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        let before = read_reset_cause(device, &mut session, &mut wire, 0);
        assert_eq!(before.0, OcaStatus::Ok);

        device.feed(
            &mut session,
            &commands_pdu(&[Command::rrq(1, ONO_DEVICE_MANAGER, SET_RESET_KEY)
                .with_params(2, set_reset_key_params(&TEST_KEY, UNICAST))]),
            Millis::ZERO,
            &mut wire,
        );
        // No `PropertyChanged` either: refusing a method is not a state change.
        assert_eq!(wire.take().len(), 1);

        assert_eq!(read_reset_cause(device, &mut session, &mut wire, 2), before);
    });
}

#[test]
fn a_reset_datagram_on_a_control_stream_is_refused_whichever_key_it_carries() {
    // AES70-3 §6.2.1.1 closes a control stream on an invalid sync byte.
    // The reset datagram starts with a different sentinel, so the session
    // refuses it before it could inspect the key.
    for key in [TEST_KEY, ALT_KEY] {
        with_device(|device| {
            let mut buffer = [0u8; 512];
            let id = device.open_session();
            let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
            let mut wire = Wire::default();

            let disposition =
                device.feed(&mut session, &reset_datagram(&key), Millis::ZERO, &mut wire);
            assert_eq!(
                disposition,
                Disposition::Close(CloseReason::Framing(CodecError::BadSync(0xDE)))
            );
            assert!(wire.is_empty());
            assert_eq!(device.close_session(id), Default::default());
        });
    }
}

#[test]
fn an_unsolicited_reset_datagram_leaves_the_device_and_its_other_session_untouched() {
    with_device(|device| {
        let (mut buf_a, mut buf_b) = ([0u8; 2048], [0u8; 2048]);
        let id_a = device.open_session();
        let id_b = device.open_session();
        let mut a = Session::new(id_a, &mut buf_a, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut b = Session::new(id_b, &mut buf_b, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();

        // A is a live controller: heartbeat exchanged, subscribed, holding a total lock,
        // and it has driven the switch off its default position.
        device.feed(&mut a, &keepalive_seconds(1), Millis::ZERO, &mut wire);
        device.feed(
            &mut a,
            &commands_pdu(&[
                Command::rrq(0, SUBSCRIPTION_MANAGER, ADD_SUBSCRIPTION2)
                    .with_params(3, subscription2_params(SWITCH, (1, 1))),
                Command::rrq(1, SWITCH, SET_POSITION).with_params(1, vec![0x00, 0x03]),
                Command::rrq(2, SWITCH, LOCK_TOTAL),
            ]),
            Millis::ZERO,
            &mut wire,
        );
        assert!(wire
            .frames()
            .iter()
            .filter(|frame| matches!(frame, Frame::Response { .. }))
            .all(|frame| frame.expect_response().1 == OcaStatus::Ok));
        wire.take();
        let before = a.stats();

        // A datagram arriving on stream B is a framing error on B alone.
        let disposition = device.feed(
            &mut b,
            &reset_datagram(&TEST_KEY),
            Millis::new(1),
            &mut wire,
        );
        assert_eq!(
            disposition,
            Disposition::Close(CloseReason::Framing(CodecError::BadSync(0xDE)))
        );
        assert!(wire.is_empty(), "nothing goes back to the sender either");
        assert_eq!(device.close_session(id_b), Default::default());

        // Nothing about A moved: not its counters, not its heartbeat, not its lock, not
        // its subscription. A reset would have taken all four.
        assert_eq!(a.stats(), before);
        assert_eq!(a.keepalive().interval_ms(), 1_000);
        assert_eq!(device.registry().subscription_count(), 1);

        // And the device's own state survived, defaults not restored: position is still
        // the 3 A wrote, inside the fixture's 1..=4 range.
        device.feed(
            &mut a,
            &commands_pdu(&[Command::rrq(3, SWITCH, GET_POSITION)]),
            Millis::new(2),
            &mut wire,
        );
        assert_eq!(
            wire.frames(),
            vec![Frame::Response {
                session: id_a,
                handle: 3,
                status: OcaStatus::Ok,
                count: 3,
                parameters: vec![0x00, 0x03, 0x00, 0x01, 0x00, 0x04],
            }]
        );
    });
}
