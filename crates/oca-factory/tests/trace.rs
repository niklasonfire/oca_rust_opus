//! What the golden trace does and does not record, driven through a real device.
//!
//! The trace is the pass criterion for every build after this one (ADR-0008), so the rules
//! that make two runs comparable are asserted here rather than assumed: keep-alives are
//! dropped, responses and notifications are kept whole apart from the controller-chosen
//! handle, a notification is filed under the command that provoked it, and equivalence is
//! judged as a multiset on `(session, ONo, MethodID)` — the ruling made on issue #6, because
//! the oracle permutes the order it sends commands in.
//!
//! The controller's PDUs are hand-built from the field layouts in
//! `docs/spec/ocp1-wire-protocol.md`, as everywhere else in this workspace, so a change to
//! `oca-codec`'s encoders cannot move both sides of an assertion at once. The *outbound*
//! bytes are deliberately not hand-built: the point of the trace is that it carries whatever
//! the device really said.

use std::fmt::Write as _;

use oca_device::oca_codec::Ocp1Command;
use oca_device::oca_core::{Outcome, SessionId};
use oca_device::{
    CommandObserver, Device, DiscardTransmit, KeepAliveConfig, Millis, Session, Transmit,
};
use oca_factory::{
    command_count, first_mismatch, replay_raw, with_observed_device, DeviceSpec, TraceRecorder,
};

/// One switch under the root block, at the first free application ONo.
const YAML: &str = "
objects:
  - role: Mute
    class: OcaSwitch
    positions: [\"Off\", \"On\", \"Muted\"]
";

/// The switch the YAML above produces.
const SWITCH: u32 = 4096;
/// `OcaSubscriptionManager`, at its reserved object number.
const SUBSCRIPTION_MANAGER: u32 = 4;
/// `OcaSubscriptionManager.AddSubscription2`.
const ADD_SUBSCRIPTION2: (u16, u16) = (3, 8);
/// `OcaSwitch.SetPosition`.
const SET_POSITION: (u16, u16) = (4, 2);
/// `OcaRoot.GetRole`.
const GET_ROLE: (u16, u16) = (1, 5);
/// `OcaRoot.PropertyChanged`, the event every controller subscribes to.
const PROPERTY_CHANGED: (u16, u16) = (1, 1);

/// Feeds `script` to a device built from [`YAML`] and returns the trace it produced.
fn trace_of(script: &[Vec<u8>]) -> String {
    let spec = DeviceSpec::from_yaml_str(YAML).expect("the test description must be valid");
    let recorder = TraceRecorder::new();
    with_observed_device(&spec, Some(&recorder), |device| {
        replay(device, script, &mut DiscardTransmit);
    })
    .expect("the test description must build into a device");
    recorder.render()
}

/// Opens one session and feeds it every PDU in `script`.
fn replay(device: &mut Device<'_>, script: &[Vec<u8>], out: &mut dyn Transmit) {
    let mut buffer = [0u8; 4096];
    let id = device.open_session();
    let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
    for message in script {
        let disposition = device.feed(&mut session, message, Millis::new(1), out);
        assert!(disposition.is_open(), "the device closed the connection");
    }
}

#[test]
fn a_keepalive_exchange_leaves_no_mark_on_the_trace() {
    // The device answers this with a keep-alive of its own — the handshake that unblocks
    // every controller. It is timer-shaped, so it must not reach the trace.
    let trace = trace_of(&[keepalive_seconds(1)]);

    assert_eq!(trace, "");
}

#[test]
fn a_command_is_recorded_with_its_identity_and_its_whole_response() {
    let trace = trace_of(&[
        keepalive_seconds(1),
        commands_pdu(&[command(7, SWITCH, GET_ROLE, 0, &[])]),
    ]);

    let mut lines = trace.lines();
    assert_eq!(
        lines.next(),
        Some("cmd session=1 ono=4096 method=1.5 status=Ok")
    );
    // `Ocp1Response`: PDU header ‖ ResponseSize ‖ Handle ‖ Status ‖ count ‖ OcaString("Mute").
    // Asserted whole, because "full bytes" is the criterion — except the four handle bytes,
    // which the controller chose and which the multiset rule therefore masks.
    assert_eq!(
        lines.next(),
        Some("rsp session=1 3b00040000001903000100000010........000100044d757465")
    );
    assert_eq!(lines.next(), None);
}

#[test]
fn the_handle_the_controller_chose_never_reaches_the_trace() {
    // The oracle hands out handles in emission order, and it permutes emission order. Two
    // runs of the same command must therefore look the same whatever handle it was given.
    let with_seven = trace_of(&[
        keepalive_seconds(1),
        commands_pdu(&[command(7, SWITCH, GET_ROLE, 0, &[])]),
    ]);
    let with_two_hundred = trace_of(&[
        keepalive_seconds(1),
        commands_pdu(&[command(200, SWITCH, GET_ROLE, 0, &[])]),
    ]);

    assert_eq!(with_seven, with_two_hundred);
}

#[test]
fn a_notification_is_filed_under_the_command_that_provoked_it() {
    let trace = trace_of(&[
        keepalive_seconds(1),
        commands_pdu(&[command(
            0,
            SUBSCRIPTION_MANAGER,
            ADD_SUBSCRIPTION2,
            3,
            &subscription2_params(SWITCH, PROPERTY_CHANGED),
        )]),
        commands_pdu(&[command(1, SWITCH, SET_POSITION, 1, &2u16.to_be_bytes())]),
    ]);

    let tags: Vec<&str> = trace
        .lines()
        .map(|line| line.split(' ').next().unwrap_or_default())
        .collect();
    // The runtime raises the notification *inside* dispatch and answers *after* it, so
    // recording in hook order would put the notification above its own command.
    assert_eq!(tags, ["cmd", "rsp", "cmd", "ntf", "rsp"]);

    // `Ocp1Notification2` from ONo 4096, event 1.1, carrying
    // `OcaPropertyChangedEventData`: PropertyID(4.1) ‖ Position = 2 ‖ CurrentChanged.
    let notification = trace.lines().nth(3).expect("the notification line");
    assert_eq!(
        notification,
        "ntf session=1 3b00040000001d0500010000001400001000000100010000040001000201"
    );
}

#[test]
fn the_same_script_traced_twice_produces_the_same_trace() {
    let script = [
        keepalive_seconds(1),
        commands_pdu(&[command(0, SWITCH, GET_ROLE, 0, &[])]),
        commands_pdu(&[command(1, SWITCH, SET_POSITION, 1, &2u16.to_be_bytes())]),
    ];

    assert_eq!(first_mismatch(&trace_of(&script), &trace_of(&script)), None);
}

#[test]
fn two_commands_sent_in_either_order_are_equivalent() {
    // The property the multiset rule buys, and the only one the oracle refuses to provide:
    // `ObjectTest` fans its per-object commands out with `Promise.all`, so which of two
    // independent commands reaches the socket first is decided by the Node event loop.
    let one_way = trace_of(&[
        keepalive_seconds(1),
        commands_pdu(&[command(1, SWITCH, GET_ROLE, 0, &[])]),
        commands_pdu(&[command(2, SWITCH, SET_POSITION, 1, &2u16.to_be_bytes())]),
    ]);
    let other_way = trace_of(&[
        keepalive_seconds(1),
        commands_pdu(&[command(1, SWITCH, SET_POSITION, 1, &2u16.to_be_bytes())]),
        commands_pdu(&[command(2, SWITCH, GET_ROLE, 0, &[])]),
    ]);

    assert_eq!(first_mismatch(&one_way, &other_way), None);
}

#[test]
fn a_changed_response_is_reported_against_the_command_that_carried_it() {
    let expected = "cmd session=1 ono=4096 method=1.5 status=Ok\nrsp session=1 aa\n\
                    cmd session=1 ono=4097 method=1.5 status=Ok\nrsp session=1 cc\n";
    let actual = "cmd session=1 ono=4096 method=1.5 status=Ok\nrsp session=1 aa\n\
                  cmd session=1 ono=4097 method=1.5 status=Ok\nrsp session=1 dd\n";

    let mismatch = first_mismatch(expected, actual).expect("the traces answer differently");

    let key = mismatch.key.expect("a command, not a stray notification");
    assert_eq!((key.session, key.ono), (1, 4097));
    assert_eq!(mismatch.missing, ["status=Ok\nrsp session=1 cc\n"]);
    assert_eq!(mismatch.unexpected, ["status=Ok\nrsp session=1 dd\n"]);
    // The report has to be readable without the struct: this is what the harness prints.
    let report = mismatch.to_string();
    assert!(
        report.contains("session=1 ono=4097 method=1.5"),
        "the report must name the key: {report}"
    );
}

#[test]
fn a_command_answered_once_too_few_is_a_mismatch() {
    // Multiplicity is part of the multiset, so a lost command is not hidden by a matching
    // answer to the same key.
    let record = "cmd session=1 ono=4096 method=1.5 status=Ok\nrsp session=1 aa\n";
    let expected = format!("{record}{record}");

    let mismatch = first_mismatch(&expected, record).expect("one answer is missing");

    assert_eq!(mismatch.counts, (2, 1));
    assert_eq!(mismatch.missing.len(), 1);
    assert!(mismatch.unexpected.is_empty());
}

#[test]
fn the_committed_golden_trace_is_in_canonical_form() {
    // The golden file is the pass criterion for the Zephyr build, and it is regenerated by a
    // script that needs a Node oracle. This asserts, without one, that what is checked in is
    // still the shape `trace-diff` compares: nothing but records, no keep-alive survivor, no
    // controller-chosen handle, and self-equivalent.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/conformance-trace.txt"
    );
    let golden = std::fs::read_to_string(path).expect("the golden trace must be committed");

    assert_eq!(first_mismatch(&golden, &golden), None);
    assert_eq!(command_count(&golden), 1512, "the recorded oracle run");
    for line in golden.lines() {
        let tag = line.split(' ').next().unwrap_or_default();
        assert!(
            matches!(tag, "cmd" | "rsp" | "ntf"),
            "unexpected record in the golden trace: {line}"
        );
        assert!(
            tag != "rsp" || line.contains("........"),
            "a response kept its handle: {line}"
        );
        assert!(
            !line.contains("handle="),
            "the handle is chosen by the controller and must not be compared: {line}"
        );
    }
}

#[test]
fn a_status_change_alone_is_a_mismatch() {
    let expected = "cmd session=1 ono=4096 method=1.5 status=Ok\n";
    let actual = "cmd session=1 ono=4096 method=1.5 status=NotImplemented\n";

    assert!(first_mismatch(expected, actual).is_some());
}

// ---------------------------------------------------------------------------------
// The raw event log: the same rules, applied to a device that is not in this process.
// ---------------------------------------------------------------------------------

#[test]
fn a_raw_event_log_normalises_to_the_trace_an_in_process_recorder_produces() {
    // `oca-ffi`'s device is behind a C ABI, so it cannot hold a `TraceRecorder`; its host
    // logs the two streams it has — the commands `oca_trace` reports and the PDUs
    // `oca_transmit_fn` hands it — and `replay_raw` normalises them afterwards. That is only
    // sound if the two paths agree, so this drives one script down both and compares.
    let script = [
        keepalive_seconds(1),
        commands_pdu(&[command(
            0,
            SUBSCRIPTION_MANAGER,
            ADD_SUBSCRIPTION2,
            3,
            &subscription2_params(SWITCH, PROPERTY_CHANGED),
        )]),
        commands_pdu(&[command(1, SWITCH, SET_POSITION, 1, &2u16.to_be_bytes())]),
    ];

    assert_eq!(
        replay_raw(&raw_log_of(&script)).expect("the log this test wrote is well formed"),
        trace_of(&script)
    );
}

#[test]
fn a_raw_event_log_records_more_pdus_than_the_trace_keeps() {
    // The host logs every PDU it is handed, keep-alives included, because deciding which
    // ones matter is the normaliser's job and not a second implementation's. The script
    // opens with a keep-alive exchange that must survive the log and not the trace.
    let raw = raw_log_of(&[
        keepalive_seconds(1),
        commands_pdu(&[command(7, SWITCH, GET_ROLE, 0, &[])]),
    ]);

    assert_eq!(
        raw.lines().filter(|line| line.starts_with("pdu ")).count(),
        2
    );
    let trace = replay_raw(&raw).expect("the log this test wrote is well formed");
    assert_eq!(
        trace
            .lines()
            .filter(|line| !line.starts_with("cmd "))
            .count(),
        1
    );
}

#[test]
fn a_malformed_raw_line_is_reported_with_its_line_number() {
    let raw = "cmd 1 4096 1 5 0\npdu 1 3b0004zz\n";

    let error = replay_raw(raw).expect_err("`zz` is not hex");

    assert_eq!(error.line, 2);
}

/// A [`Transmit`] and a [`CommandObserver`] that between them write the raw event log
/// `crates/oca-ffi/host/oca-host.c` writes, in the same order and the same format.
///
/// The PDUs deliberately come through `Transmit` rather than through
/// `CommandObserver::transmitted`: that is where the C host sees them, and the runtime tees
/// the observer immediately *before* the transport, so this reproduces the real
/// interleaving of the two streams rather than assuming one.
#[derive(Debug, Default)]
struct RawLog(std::cell::RefCell<String>);

impl CommandObserver for RawLog {
    fn dispatched(&self, session: SessionId, command: &Ocp1Command<'_>, outcome: Outcome) {
        let _unused = writeln!(
            self.0.borrow_mut(),
            "cmd {} {} {} {} {}",
            session.get(),
            command.target.get(),
            command.method.def_level,
            command.method.index,
            outcome.status.as_u8()
        );
    }
}

/// The transport half of [`RawLog`].
#[derive(Debug)]
struct RawTransmit<'a>(&'a RawLog);

impl Transmit for RawTransmit<'_> {
    fn transmit(&mut self, session: SessionId, pdu: &[u8]) {
        let mut log = self.0 .0.borrow_mut();
        let _unused = write!(log, "pdu {} ", session.get());
        for byte in pdu {
            let _unused = write!(log, "{byte:02x}");
        }
        let _unused = writeln!(log);
    }
}

/// The raw event log a C host would have written for `script`.
fn raw_log_of(script: &[Vec<u8>]) -> String {
    let spec = DeviceSpec::from_yaml_str(YAML).expect("the test description must be valid");
    let log = RawLog::default();
    with_observed_device(&spec, Some(&log), |device| {
        replay(device, script, &mut RawTransmit(&log));
    })
    .expect("the test description must build into a device");
    log.0.into_inner()
}

// ---------------------------------------------------------------------------------
// Inbound PDU construction, straight from the wire layouts.
// ---------------------------------------------------------------------------------

/// One `Ocp1CmdRrq` body.
fn command(handle: u32, target: u32, method: (u16, u16), count: u8, parameters: &[u8]) -> Vec<u8> {
    // u32 CommandSize | u32 Handle | u32 TargetONo | u16 DefLevel | u16 MethodIndex
    // | u8 ParameterCount | parameters
    let mut out = Vec::with_capacity(17 + parameters.len());
    out.extend_from_slice(&((17 + parameters.len()) as u32).to_be_bytes());
    out.extend_from_slice(&handle.to_be_bytes());
    out.extend_from_slice(&target.to_be_bytes());
    out.extend_from_slice(&method.0.to_be_bytes());
    out.extend_from_slice(&method.1.to_be_bytes());
    out.push(count);
    out.extend_from_slice(parameters);
    out
}

/// Wraps message bodies in an OCP.1 PDU. `PduSize` excludes the sync byte.
fn pdu(message_type: u8, count: u16, bodies: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + bodies.len());
    out.push(0x3B);
    out.extend_from_slice(&4u16.to_be_bytes());
    out.extend_from_slice(&((9 + bodies.len()) as u32).to_be_bytes());
    out.push(message_type);
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(bodies);
    out
}

/// A batch of `Ocp1CmdRrq` commands in one PDU.
fn commands_pdu(commands: &[Vec<u8>]) -> Vec<u8> {
    let bodies: Vec<u8> = commands.concat();
    pdu(1, commands.len() as u16, &bodies)
}

/// The controller's opening keep-alive, in the two-byte (seconds) form.
fn keepalive_seconds(seconds: u16) -> Vec<u8> {
    pdu(4, 1, &seconds.to_be_bytes())
}

/// `AddSubscription2` parameters: `OcaEvent ‖ OcaNotificationDeliveryMode ‖ OcaBlob`.
fn subscription2_params(emitter: u32, event: (u16, u16)) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&emitter.to_be_bytes());
    out.extend_from_slice(&event.0.to_be_bytes());
    out.extend_from_slice(&event.1.to_be_bytes());
    out.push(1); // OcaNotificationDeliveryMode::Normal
    out.extend_from_slice(&0u16.to_be_bytes()); // empty destination blob
    out
}
