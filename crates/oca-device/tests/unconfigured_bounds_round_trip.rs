//! A device nobody configured still answers the conformance suite's range round-trip.
//!
//! AES70.js's `PropertyChanges` test does not read a `(value, min, max)` getter and move
//! on. It reads the triple, then *writes the property to the min and to the max the device
//! itself just reported*, and requires both writes to succeed and to read back. The range
//! is therefore not documentation — it is a promise the device has to be able to keep,
//! and the device makes that promise the instant the object is constructed.
//!
//! Which is the gap this file exists to close. `scripts/run-conformance.sh` drives a
//! device spawned by `oca-factory`, and the factory overwrites every one of these bounds
//! from the YAML, so the real suite can never observe what `OcaSwitch::new` alone reports.
//! An embedded `main.rs` that builds its objects by hand — the whole reason the core
//! crates are `no_std` and allocation-optional — gets exactly what is asserted here, and
//! nothing else in the tree would notice if it were `0..=0`. See
//! `docs/dev/conformance-status.md`, "Two instantiation decisions the suite forced".
//!
//! So: the AES70 conformance floor plus five bare action objects, no factory anywhere
//! (`oca-device` does not depend on it and must not start), driven over real dispatch and
//! real OCP.1 encoding rather than by reading struct fields.
//!
//! The static half of the same invariant — every bounded property of every class, checked
//! without a device at all — is generated into
//! `crates/oca-classes/tests/generated_classes.rs`.

mod common;

use common::{keepalive_seconds, Command, Frame, Wire};
use oca_classes::manual::subscription::Subscriptions;
use oca_classes::{
    OcaBlock, OcaDeviceManager, OcaDynamics, OcaGain, OcaPanBalance, OcaSubscriptionManager,
    OcaSwitch, OcaTemperatureSensor,
};
use oca_core::{Node, OcaObject, Role};
use oca_device::{
    Device, DeviceBuffers, Disposition, KeepAliveConfig, Millis, Session, SubscriptionRegistry,
    RECOMMENDED_DEVICE_BUFFER,
};
use oca_types::{ONo, OcaStatus};

/// The root block, at the object number every controller hard-codes.
const ROOT_BLOCK: ONo = ONo::new(100);
/// The action objects, at the lowest object numbers AES70.js's `CheckTree` accepts.
const SWITCH: ONo = ONo::new(4096);
const DYNAMICS: ONo = ONo::new(4097);
const TEMPERATURE: ONo = ONo::new(4098);
const GAIN: ONo = ONo::new(4099);
const PAN_BALANCE: ONo = ONo::new(4100);

/// `OcaSwitch` 4.1/4.2, verified against `crates/oca-classes/src/generated/objects.rs`.
const GET_POSITION: (u16, u16) = (4, 1);
const SET_POSITION: (u16, u16) = (4, 2);
/// `OcaDynamics` 4.5/4.6 — `Ratio` is property 4.4, but its accessors are not at the
/// property's own index, which is exactly why the MethodIds are read off the generated
/// dispatch table rather than guessed from the property number.
const GET_RATIO: (u16, u16) = (4, 5);
const SET_RATIO: (u16, u16) = (4, 6);
/// `OcaTemperatureSensor` 4.1. The class declares no second method: `Reading` is
/// read-only, so there is no `SetReading` for anyone — suite included — to round-trip.
const GET_READING: (u16, u16) = (4, 1);
const SET_READING_IF_IT_EXISTED: (u16, u16) = (4, 2);

/// The conformance floor plus five action objects, **as constructed**.
///
/// Not one property is configured after the constructor returns. That is the point: the
/// fixture in `common::with_device` sets `position_max = 4` before handing the device
/// over, which is precisely the kind of fix-up this test has to do without.
fn with_unconfigured_device<R>(body: impl FnOnce(&mut Device<'_>) -> R) -> R {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    let mut switch = OcaSwitch::new(SWITCH, Role::new("Switch"), ROOT_BLOCK, true);
    let mut dynamics = OcaDynamics::new(DYNAMICS, Role::new("Compressor"), ROOT_BLOCK, true);
    let mut temperature =
        OcaTemperatureSensor::new(TEMPERATURE, Role::new("Temperature"), ROOT_BLOCK, true);

    let mut gain = OcaGain::new(GAIN, Role::new("Gain"), ROOT_BLOCK, true);
    let mut pan = OcaPanBalance::new(PAN_BALANCE, Role::new("Pan Balance"), ROOT_BLOCK, true);

    let mut objects: [&mut dyn OcaObject; 8] = [
        &mut manager,
        &mut subscriptions,
        &mut root,
        &mut switch,
        &mut dynamics,
        &mut temperature,
        &mut gain,
        &mut pan,
    ];
    let mut nodes = [Node::UNSET; 8];
    let mut storage = [0u8; RECOMMENDED_DEVICE_BUFFER];
    let buffers = DeviceBuffers::split(&mut storage).unwrap();
    let mut device = Device::build(&mut nodes, &mut objects, &registry, buffers)
        .expect("the conformance floor plus five action objects is a valid device");
    body(&mut device)
}

/// One controller connection, with the monotonic command handle a real one keeps.
struct Controller<'buf> {
    session: Session<'buf>,
    handle: u32,
}

/// What a command came back as: status, parameter count and the parameter bytes.
type Response = (OcaStatus, u8, Vec<u8>);

impl<'buf> Controller<'buf> {
    /// Opens a connection and completes the handshake AES70 Explorer blocks on.
    ///
    /// The device must answer a controller's `KeepAlive` with its own before the
    /// controller will send a single command (CONTEXT.md, "Non-negotiable wire facts"), so
    /// the exchange starts here rather than at the first `Get`.
    fn open(device: &mut Device<'_>, buffer: &'buf mut [u8]) -> Controller<'buf> {
        let id = device.open_session();
        let mut controller = Controller {
            session: Session::new(id, buffer, KeepAliveConfig::DEFAULT, Millis::ZERO),
            handle: 0,
        };
        let mut wire = Wire::default();
        let disposition = device.feed(
            &mut controller.session,
            &keepalive_seconds(1),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(disposition, Disposition::Open);
        assert!(
            matches!(wire.frames().first(), Some(Frame::KeepAlive { .. })),
            "the device answered the opening keep-alive with {:?}; a real controller sends \
             nothing at all until its heartbeat is returned",
            wire.frames()
        );
        controller
    }

    /// Sends one `Ocp1CmdRrq` and returns its response, decoded off the wire.
    ///
    /// Nothing here is subscribed, so a command provokes exactly one PDU; a second one
    /// would mean the device emitted a notification with no subscriber to send it to.
    fn call(
        &mut self,
        device: &mut Device<'_>,
        target: ONo,
        method: (u16, u16),
        parameters: &[u8],
    ) -> Response {
        let count = u8::from(!parameters.is_empty());
        let command =
            Command::rrq(self.handle, target, method).with_params(count, parameters.to_vec());
        self.handle += 1;

        let mut wire = Wire::default();
        let disposition = device.feed(
            &mut self.session,
            &common::commands_pdu(&[command]),
            Millis::ZERO,
            &mut wire,
        );
        assert_eq!(
            disposition,
            Disposition::Open,
            "the command closed the connection"
        );

        let frames = wire.frames();
        assert_eq!(
            frames.len(),
            1,
            "one command with no subscribers must produce exactly one PDU, got {frames:?}"
        );
        let (handle, status, count, parameters) = frames[0].expect_response();
        assert_eq!(
            handle,
            self.handle - 1,
            "the response carries another command's handle"
        );
        (status, count, parameters.to_vec())
    }
}

/// The `(value, min, max)` triple of an `OcaUint16` property, as `GetPosition` marshals it.
fn u16_triple(what: &str, bytes: &[u8]) -> (u16, u16, u16) {
    assert_eq!(
        bytes.len(),
        6,
        "{what}: three OcaUint16 are six octets, got {bytes:?}"
    );
    let read = |at: usize| u16::from_be_bytes([bytes[at], bytes[at + 1]]);
    (read(0), read(2), read(4))
}

/// The same for an `OcaFloat32` property.
fn f32_triple(what: &str, bytes: &[u8]) -> (f32, f32, f32) {
    assert_eq!(
        bytes.len(),
        12,
        "{what}: three OcaFloat32 are twelve octets, got {bytes:?}"
    );
    let read =
        |at: usize| f32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    (read(0), read(4), read(8))
}

/// Asserts the three-valued getter answered a range a controller can act on.
///
/// Identical in spirit to `check_range` in `crates/oca-classes/tests/generated_classes.rs`,
/// but reached through dispatch and marshalling rather than through a struct field, so it
/// also proves the limits are the ones that actually go out on the wire.
fn check_triple<T: Copy + PartialOrd + core::fmt::Debug>(
    what: &str,
    (value, min, max): (T, T, T),
    zero: T,
) {
    assert!(
        min <= value && value <= max,
        "{what}: reported {value:?} as its current value while reporting {min:?}..={max:?} \
         as the range it may take — the same response contradicts itself"
    );
    assert!(
        !(min == zero && max == zero),
        "{what}: reported a range degenerate at zero, which tells AES70.js's \
         PropertyChanges test to drive the property out of its own stated range; see \
         docs/dev/conformance-status.md"
    );
}

#[test]
fn an_unconfigured_switch_can_be_driven_to_both_ends_of_the_range_it_reports() {
    with_unconfigured_device(|device| {
        let mut buffer = [0u8; 4096];
        let mut controller = Controller::open(device, &mut buffer);

        let (status, count, parameters) = controller.call(device, SWITCH, GET_POSITION, &[]);
        assert_eq!(status, OcaStatus::Ok, "GetPosition on a switch that exists");
        assert_eq!(
            count, 3,
            "GetPosition returns Position, PositionMin, PositionMax"
        );
        let triple = u16_triple("OcaSwitch.Position", &parameters);
        check_triple("OcaSwitch.Position (4.1 GetPosition)", triple, 0);

        // What the suite does next: write back the two ends it was just told about. A
        // `0..=0` switch fails the very first of these, because position 0 does not exist
        // in a 1-based enumeration; an inverted range fails the read-back.
        let (_, min, max) = triple;
        for bound in [min, max] {
            let written = bound.to_be_bytes();
            let (status, count, _) = controller.call(device, SWITCH, SET_POSITION, &written);
            assert_eq!(
                status,
                OcaStatus::Ok,
                "SetPosition({bound}) was refused, but {bound} is a bound the device \
                 itself reported as reachable"
            );
            assert_eq!(count, 0, "SetPosition returns nothing");

            let (status, _, parameters) = controller.call(device, SWITCH, GET_POSITION, &[]);
            assert_eq!(status, OcaStatus::Ok);
            assert_eq!(
                &parameters[..2],
                &written,
                "GetPosition read back {:?} after SetPosition({bound})",
                u16_triple("OcaSwitch.Position", &parameters).0
            );
        }
    });
}

#[test]
fn an_unconfigured_dynamics_processor_can_be_driven_to_both_ends_of_its_ratio_range() {
    with_unconfigured_device(|device| {
        let mut buffer = [0u8; 4096];
        let mut controller = Controller::open(device, &mut buffer);

        let (status, count, parameters) = controller.call(device, DYNAMICS, GET_RATIO, &[]);
        assert_eq!(
            status,
            OcaStatus::Ok,
            "GetRatio on a dynamics processor that exists"
        );
        assert_eq!(count, 3, "GetRatio returns Ratio, RatioMin, RatioMax");
        let triple = f32_triple("OcaDynamics.Ratio", &parameters);
        check_triple("OcaDynamics.Ratio (4.5 GetRatio)", triple, 0.0);

        let (_, min, max) = triple;
        for bound in [min, max] {
            let written = bound.to_be_bytes();
            let (status, count, _) = controller.call(device, DYNAMICS, SET_RATIO, &written);
            assert_eq!(
                status,
                OcaStatus::Ok,
                "SetRatio({bound}) was refused, but {bound} is a bound the device itself \
                 reported as reachable"
            );
            assert_eq!(count, 0, "SetRatio returns nothing");

            // Compared as octets, not as `f32`: the assertion is that the bits the
            // controller sent are the bits it gets back, which is what a round-trip means
            // on the wire.
            let (status, _, parameters) = controller.call(device, DYNAMICS, GET_RATIO, &[]);
            assert_eq!(status, OcaStatus::Ok);
            assert_eq!(
                &parameters[..4],
                &written,
                "GetRatio read back {:?} after SetRatio({bound})",
                f32_triple("OcaDynamics.Ratio", &parameters).0
            );
        }
    });
}

#[test]
fn an_unconfigured_temperature_sensor_reports_a_range_it_has_no_setter_to_be_driven_through() {
    with_unconfigured_device(|device| {
        let mut buffer = [0u8; 4096];
        let mut controller = Controller::open(device, &mut buffer);

        let (status, count, parameters) = controller.call(device, TEMPERATURE, GET_READING, &[]);
        assert_eq!(status, OcaStatus::Ok, "GetReading on a sensor that exists");
        assert_eq!(
            count, 3,
            "GetReading returns Reading, ReadingMin, ReadingMax"
        );
        check_triple(
            "OcaTemperatureSensor.Reading (4.1 GetReading)",
            f32_triple("OcaTemperatureSensor.Reading", &parameters),
            0.0,
        );

        // And this is why the triple above had to be asserted rather than round-tripped:
        // `Reading` is read-only, `OcaTemperatureSensor` declares exactly one method, and
        // AES70.js only round-trips a property that has both accessors. `BadMethod` (11)
        // rather than `NotImplemented` (8) is the distinction AES70-2 §B.3.0 requires — a
        // method that does not exist versus one that exists unimplemented — so this also
        // pins the reason the suite leaves this range untested on the device, not on us.
        let (status, ..) = controller.call(device, TEMPERATURE, SET_READING_IF_IT_EXISTED, &[]);
        assert_eq!(
            status,
            OcaStatus::BadMethod,
            "OcaTemperatureSensor 4.2 must not exist; if it ever does, this sensor's \
             range becomes round-trippable and belongs in the test above"
        );
    });
}

#[test]
fn gain_round_trips_both_reported_default_bounds() {
    with_unconfigured_device(|device| {
        let mut buffer = [0; 512];
        let mut controller = Controller::open(device, &mut buffer);
        let get_gain = (4, 1);
        let set_gain = (4, 2);
        let min = -99.0_f32;
        let max = 15.0_f32;
        let triple = |value: f32| [value, min, max].map(f32::to_be_bytes).concat();

        assert_eq!(
            controller.call(device, GAIN, get_gain, &[]),
            (OcaStatus::Ok, 3, triple(0.0))
        );
        for bound in [min, max] {
            assert_eq!(
                controller.call(device, GAIN, set_gain, &bound.to_be_bytes()),
                (OcaStatus::Ok, 0, vec![])
            );
            assert_eq!(
                controller.call(device, GAIN, get_gain, &[]),
                (OcaStatus::Ok, 3, triple(bound))
            );
        }
    });
}

#[test]
fn gain_rejects_out_of_range_values_without_changing_gain() {
    with_unconfigured_device(|device| {
        let mut buffer = [0; 512];
        let mut controller = Controller::open(device, &mut buffer);
        let expected = [0.0_f32, -99.0, 15.0].map(f32::to_be_bytes).concat();

        for invalid in [-100.0_f32, 16.0, f32::NAN] {
            assert_eq!(
                controller.call(device, GAIN, (4, 2), &invalid.to_be_bytes()),
                (OcaStatus::ParameterOutOfRange, 0, vec![])
            );
            assert_eq!(
                controller.call(device, GAIN, (4, 1), &[]),
                (OcaStatus::Ok, 3, expected.clone())
            );
        }
    });
}

#[test]
fn pan_balance_round_trips_both_reported_default_position_bounds() {
    with_unconfigured_device(|device| {
        let mut buffer = [0; 512];
        let mut controller = Controller::open(device, &mut buffer);
        let get_position = |controller: &mut Controller<'_>, device: &mut Device<'_>| {
            let (status, count, parameters) =
                controller.call(device, PAN_BALANCE, GET_POSITION, &[]);
            assert_eq!((status, count), (OcaStatus::Ok, 3));
            f32_triple("OcaPanBalance.Position", &parameters)
        };
        let (position, min, max) = get_position(&mut controller, device);
        assert_eq!((position, min, max), (0.0, -1.0, 1.0));
        for bound in [min, max] {
            assert_eq!(
                controller.call(device, PAN_BALANCE, SET_POSITION, &bound.to_be_bytes()),
                (OcaStatus::Ok, 0, vec![])
            );
            assert_eq!(get_position(&mut controller, device), (bound, min, max));
        }
    });
}
