//! Exercise YAML and programmatic descriptions through the factory and real TCP sessions.
//!
//! The controller's PDUs are hand-built from the field layouts in
//! `docs/spec/ocp1-wire-protocol.md` rather than through `oca-codec`'s encoders, so a
//! change to the codec cannot move both sides of an assertion at once.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU16, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use oca_classes::ALL_CLASSES;
use oca_codec::generated::{
    OcaBlockMember, OcaClassIdentification, OcaManufacturer, OcaObjectIdentification, OcaProduct,
};
use oca_codec::{
    Decode, Encode, Message, Notification2Type, OcaActionObjectSearchResult, OcaListRef, OcaString,
    Ocp1Command, Ocp1Parameters, Pdu, Reader, Writer,
};
use oca_core::{
    BackingResult, Completion, CompletionTicket, MethodError, PendingProperty, PropertyBacking,
};
use oca_factory::{
    with_device, BlockSpec, DeviceIdentity, DeviceRuntime, DeviceSpec, GainSpec, MuteState,
    NetworkConfig, ObjectClass, ObjectSpec, RuntimeError, RuntimeOptions, RuntimeStopped,
};
use oca_net::{Server, ServerConfig, ServerError, ServerHandle};
use oca_types::{ClassId, EventId, Handle, MethodId, ONo, OcaStatus, PropertyId};

/// `OcaRoot.GetRole`, method `1.5`.
const GET_ROLE: (u16, u16) = (1, 5);
/// `OcaBlock.GetActionObjects`, method `3.5` — the tree-discovery gate.
const GET_ACTION_OBJECTS: (u16, u16) = (3, 5);
/// `OcaSwitch.GetPosition`, method `4.1`; returns `(Position, Min, Max)`.
const GET_POSITION: (u16, u16) = (4, 1);
/// `OcaSwitch.SetPosition`, method `4.2`.
const SET_POSITION: (u16, u16) = (4, 2);
/// `OcaTemperatureSensor.GetReading`, method `4.1`; returns `(Reading, Min, Max)`.
const GET_READING: (u16, u16) = (4, 1);
const GET_SERIAL_NUMBER: (u16, u16) = (3, 3);
const GET_DEVICE_NAME: (u16, u16) = (3, 4);
const GET_MESSAGE: (u16, u16) = (3, 17);
const GET_MANUFACTURER: (u16, u16) = (3, 21);
const GET_PRODUCT: (u16, u16) = (3, 22);

fn runtime_spec(label: &str) -> DeviceSpec {
    DeviceSpec {
        identity: DeviceIdentity {
            name: format!("Device {label}"),
            manufacturer: format!("Manufacturer {label}"),
            model: format!("Model {label}"),
            serial_number: format!("Serial {label}"),
            message: format!("Message {label}"),
            ..DeviceIdentity::default()
        },
        network: NetworkConfig {
            port: 0,
            bind_address: Some("127.0.0.1".into()),
            advertise_mdns: false,
            ..NetworkConfig::default()
        },
        buffers: Default::default(),
        objects: vec![ObjectSpec {
            ono: 4096,
            role: "Mute".into(),
            class: ObjectClass::Mute(MuteState::Muted),
        }],
    }
}

struct ConfirmedMute {
    effective: Arc<AtomicU8>,
    requested: mpsc::Sender<(CompletionTicket, u8)>,
}

impl PropertyBacking for ConfirmedMute {
    fn backs(&self, ono: ONo, property: PropertyId) -> bool {
        (ono, property) == (ONo::new(4096), PropertyId::new(4, 1))
    }

    fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        out.write_u8(self.effective.load(Ordering::Acquire))?;
        Ok(())
    }

    fn write_command(
        &mut self,
        _: ONo,
        _: PropertyId,
        _: &[u8],
    ) -> Result<BackingResult, MethodError> {
        Ok(BackingResult::Pending)
    }

    fn deferred(
        &mut self,
        _: ONo,
        _: PropertyId,
        operation: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        let PendingProperty::Set([value]) = operation else {
            panic!("expected a validated MuteState")
        };
        self.requested
            .send((ticket, *value))
            .map_err(|_| MethodError::DEVICE_ERROR)
    }
}

#[test]
fn hardware_completes_a_tcp_set_after_a_later_command_is_answered() {
    let (requested, hardware) = mpsc::channel();
    let effective = Arc::new(AtomicU8::new(2));
    let runtime = DeviceRuntime::start_with_backings(
        runtime_spec("Deferred"),
        vec![(
            ONo::new(4096),
            Box::new(ConfirmedMute {
                effective: Arc::clone(&effective),
                requested,
            }),
        )],
    )
    .unwrap();
    let completion = runtime.completion_handle();
    let hardware_completion = completion.clone();
    let (proceed, confirmed) = mpsc::channel();
    let worker = thread::spawn(move || {
        let (ticket, desired) = hardware.recv_timeout(Duration::from_secs(5)).unwrap();
        confirmed.recv_timeout(Duration::from_secs(5)).unwrap();
        effective.store(desired, Ordering::Release);
        hardware_completion
            .complete(ticket, Completion::Status(OcaStatus::Ok))
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        hardware.recv_timeout(Duration::from_secs(5)).unwrap().0
    });

    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();
    let event = [0, 0, 0x10, 0, 0, 1, 0, 1, 1, 0, 0];
    assert!(controller
        .call_with(1, 4, (3, 8), 3, &event)
        .parameters(0)
        .is_empty());

    controller.send_command(70, 4096, (4, 2), 1, &[1]);
    controller.send_command(71, 4096, GET_ROLE, 0, &[]);
    let bytes = controller.next_non_keepalive();
    let later = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
    let Message::Response(response) = later.messages().next().unwrap().unwrap() else {
        panic!("the later command should be answered first")
    };
    assert_eq!(response.handle, Handle::new(71));
    assert_eq!(response.status, OcaStatus::Ok);
    assert_eq!(response.parameters.data(), b"\0\x04Mute");
    proceed.send(()).unwrap();

    let mut notified = false;
    let mut responded = false;
    for _ in 0..2 {
        let bytes = controller.next_non_keepalive();
        let pdu = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
        match pdu.messages().next().unwrap().unwrap() {
            Message::Notification2(event) => {
                assert!(!notified);
                assert_eq!(event.emitter, ONo::new(4096));
                assert_eq!(event.event, EventId::new(1, 1));
                assert_eq!(event.data, [0, 4, 0, 1, 1, 1]);
                notified = true;
            }
            Message::Response(response) => {
                assert!(!responded);
                assert_eq!(response.handle, Handle::new(70));
                assert_eq!(response.status, OcaStatus::Ok);
                assert_eq!(response.parameters.count(), 0);
                responded = true;
            }
            message => panic!("unexpected message {message:?}"),
        }
    }
    assert!(notified && responded);

    controller.send_command(72, 4096, (4, 2), 1, &[2]);
    let ticket = worker.join().unwrap();
    runtime.stop().unwrap();
    assert!(matches!(
        completion.complete(ticket, Completion::Status(OcaStatus::Ok)),
        Err(RuntimeStopped)
    ));
}

const ASSIGN: ONo = ONo::new(5010);
const POSITION: PropertyId = PropertyId::new(4, 1);

struct ConfirmedPosition {
    effective: Arc<AtomicU16>,
    requested: mpsc::Sender<CompletionTicket>,
}

impl PropertyBacking for ConfirmedPosition {
    fn backs(&self, ono: ONo, id: PropertyId) -> bool {
        (ono, id) == (ASSIGN, POSITION)
    }

    fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        self.effective.load(Ordering::Acquire).encode(out)?;
        Ok(())
    }

    fn write_command(
        &mut self,
        _: ONo,
        _: PropertyId,
        value: &[u8],
    ) -> Result<BackingResult, MethodError> {
        assert_eq!(value, &[0, 1]);
        Ok(BackingResult::Pending)
    }

    fn deferred(
        &mut self,
        ono: ONo,
        property: PropertyId,
        operation: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        assert_eq!(
            (ono, property, operation),
            (ASSIGN, POSITION, PendingProperty::Set(&[0, 1]))
        );
        self.requested
            .send(ticket)
            .map_err(|_| MethodError::DEVICE_ERROR)
    }
}

#[test]
fn the_factory_runtime_discovers_nested_controls_and_routes_backed_switch_changes() {
    const TIMEOUT: Duration = Duration::from_secs(5);

    let mut spec = DeviceSpec::from_yaml_str(include_str!("../examples/realistic.yaml")).unwrap();
    spec.network = runtime_spec("Nested Controls").network;
    let (requested, hardware) = mpsc::channel();
    let effective = Arc::new(AtomicU16::new(2));
    let runtime = DeviceRuntime::start_with_backings(
        spec,
        vec![(
            ASSIGN,
            Box::new(ConfirmedPosition {
                effective: Arc::clone(&effective),
                requested,
            }),
        )],
    )
    .unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();

    let members = controller.call(1, 100, (3, 6));
    let members = OcaListRef::<OcaBlockMember>::decode_exact(members.parameters(1)).unwrap();
    for (member, owner) in [(5007, 4096), (5008, 5007), (5009, 5008), (5010, 5008)] {
        assert!(
            members.iter().any(|entry| {
                let entry = entry.unwrap();
                entry.member_object_identification.o_no == member
                    && entry.container_object_number == owner
            }),
            "missing member {member} of block {owner}"
        );
    }

    for (block, path) in [
        (
            100,
            b"\0\x04\0\x0fInput Channel 1\0\x05Sends\0\x05Aux 1\0\x05Level\0\x1f".as_slice(),
        ),
        (4096, b"\0\x03\0\x05Sends\0\x05Aux 1\0\x05Level\0\x1f"),
    ] {
        let reply = controller.call_with(2, block, (3, 20), 2, path);
        let results =
            OcaListRef::<OcaActionObjectSearchResult>::decode_exact(reply.parameters(1)).unwrap();
        assert_eq!(results.len(), 1);
        let result = results.iter().next().unwrap().unwrap();
        assert_eq!(result.identification.o_no, 5009);
        assert_eq!(
            result.identification.class_identification.class_id.levels(),
            &[1, 1, 1, 5]
        );
        assert_eq!(
            result
                .container_path
                .iter()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            [4096, 5007, 5008]
        );
        assert_eq!(result.role.as_str(), "Level");
    }

    let names = controller.call(3, ASSIGN.get(), (4, 5));
    assert_eq!(names.parameters(1), b"\0\x02\0\x03Off\0\x02On");
    let range = controller.call(4, ASSIGN.get(), GET_POSITION);
    assert_eq!(be16(range.parameters(3)), [2, 1, 2]);
    let event = [
        ASSIGN.get().to_be_bytes().as_slice(),
        &[0, 1, 0, 1, 1, 0, 0],
    ]
    .concat();
    controller.call_with(5, 4, (3, 8), 3, &event).parameters(0);

    controller.send_command(6, ASSIGN.get(), SET_POSITION, 1, &[0, 1]);
    let ticket = hardware.recv_timeout(TIMEOUT).unwrap();
    controller.send_command(7, ASSIGN.get(), GET_POSITION, 0, &[]);
    let bytes = controller.next_non_keepalive();
    let frame = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
    let Message::Response(response) = frame.messages().next().unwrap().unwrap() else {
        panic!("expected GetPosition to return while SetPosition is pending");
    };
    assert_eq!(response.handle, Handle::new(7));
    assert_eq!(response.status, OcaStatus::Ok);
    assert_eq!(be16(response.parameters.data()), [2, 1, 2]);

    effective.store(1, Ordering::Release);
    runtime
        .completion_handle()
        .complete(ticket, Completion::Status(OcaStatus::Ok))
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap()
        .unwrap();
    expect_nested_position_notification(&mut controller, 1);
    let bytes = controller.next_non_keepalive();
    let frame = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
    let Message::Response(response) = frame.messages().next().unwrap().unwrap() else {
        panic!("expected the completed SetPosition response");
    };
    assert_eq!(
        (
            response.handle,
            response.status,
            response.parameters.count()
        ),
        (Handle::new(6), OcaStatus::Ok, 0)
    );

    effective.store(2, Ordering::Release);
    let counts = runtime
        .injection_handle()
        .inject_property_changed(ASSIGN, POSITION, &[0, 2])
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap()
        .unwrap();
    assert_eq!(counts.delivered, 1);
    expect_nested_position_notification(&mut controller, 2);
    runtime.stop().unwrap();
}

fn expect_nested_position_notification(controller: &mut Controller, value: u8) {
    expect_property_notification(controller, ASSIGN, POSITION, &[0, value]);
}

fn expect_property_notification(
    controller: &mut Controller,
    ono: ONo,
    property: PropertyId,
    value: &[u8],
) {
    let bytes = controller.next_non_keepalive();
    let frame = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
    let Message::Notification2(event) = frame.messages().next().unwrap().unwrap() else {
        panic!("expected a PropertyChanged notification");
    };
    assert_eq!((event.emitter, event.event), (ono, EventId::new(1, 1)));
    let mut payload = Reader::new(event.data);
    assert_eq!(PropertyId::decode(&mut payload).unwrap(), property);
    assert_eq!(payload.read_bytes(value.len()).unwrap(), value);
    assert_eq!(payload.read_u8().unwrap(), 1);
    payload.expect_exhausted().unwrap();
}

struct DeferredProperty {
    property: PropertyId,
    effective: Arc<Mutex<Vec<u8>>>,
    requested: mpsc::Sender<(ONo, CompletionTicket, Vec<u8>)>,
}

impl PropertyBacking for DeferredProperty {
    fn backs(&self, _: ONo, id: PropertyId) -> bool {
        id == self.property
    }

    fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        out.write_bytes(&self.effective.lock().unwrap())?;
        Ok(())
    }

    fn write_command(
        &mut self,
        _: ONo,
        _: PropertyId,
        _: &[u8],
    ) -> Result<BackingResult, MethodError> {
        Ok(BackingResult::Pending)
    }

    fn deferred(
        &mut self,
        ono: ONo,
        _: PropertyId,
        operation: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        let PendingProperty::Set(bytes) = operation else {
            panic!("expected a deferred Set");
        };
        self.requested
            .send((ono, ticket, bytes.to_vec()))
            .map_err(|_| MethodError::DEVICE_ERROR)
    }
}

#[test]
fn the_factory_runtime_defers_and_injects_nested_gain_and_switch_names() {
    const LEVEL: ONo = ONo::new(5009);
    const GAIN: PropertyId = PropertyId::new(4, 1);
    const NAMES: PropertyId = PropertyId::new(4, 2);
    const OFF: &[u8] = b"\0\x01\0\x03Off";
    const OFF_ON: &[u8] = b"\0\x02\0\x03Off\0\x02On";
    const THREE_NAMES: &[u8] = b"\0\x03\0\x03Off\0\x02On\0\x04Auto";
    const FOUR_NAMES: &[u8] = b"\0\x04\0\x03Off\0\x02On\0\x04Auto\0\x07Standby";
    const TIMEOUT: Duration = Duration::from_secs(5);

    let mut spec = DeviceSpec::from_yaml_str(include_str!("../examples/realistic.yaml")).unwrap();
    spec.network = runtime_spec("Nested Updates").network;
    let gain = Arc::new(Mutex::new(0.0_f32.to_be_bytes().to_vec()));
    let names = Arc::new(Mutex::new(OFF_ON.to_vec()));
    let (requested, hardware) = mpsc::channel();
    let backings = [(LEVEL, GAIN, &gain), (ASSIGN, NAMES, &names)]
        .into_iter()
        .map(|(ono, property, effective)| {
            let backing: Box<dyn PropertyBacking + Send> = Box::new(DeferredProperty {
                property,
                effective: Arc::clone(effective),
                requested: requested.clone(),
            });
            (ono, backing)
        })
        .collect();
    let runtime = DeviceRuntime::start_with_backings(spec, backings).unwrap();
    let complete = runtime.completion_handle();
    let inject = runtime.injection_handle();
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();
    assert_eq!(
        controller
            .call_with(1, ASSIGN.get(), SET_POSITION, 1, &[0, 2])
            .status,
        0
    );
    for (handle, ono) in [(2, LEVEL), (3, ASSIGN)] {
        let event = [ono.get().to_be_bytes().as_slice(), &[0, 1, 0, 1, 1, 0, 0]].concat();
        controller
            .call_with(handle, 4, (3, 8), 3, &event)
            .parameters(0);
    }

    for (handle, ono, id, index, state, requested, effective, injected, status) in [
        (
            10,
            LEVEL,
            GAIN,
            2,
            &gain,
            (-6.0_f32).to_be_bytes().as_slice(),
            (-5.0_f32).to_be_bytes().as_slice(),
            (-4.0_f32).to_be_bytes().as_slice(),
            OcaStatus::Ok,
        ),
        (
            20,
            ASSIGN,
            NAMES,
            6,
            &names,
            FOUR_NAMES,
            THREE_NAMES,
            FOUR_NAMES,
            OcaStatus::Ok,
        ),
        (
            24,
            ASSIGN,
            NAMES,
            6,
            &names,
            THREE_NAMES,
            OFF,
            THREE_NAMES,
            OcaStatus::DeviceError,
        ),
    ] {
        controller.send_command(handle, ono.get(), (4, index), 1, requested);
        let (target, ticket, bytes) = hardware.recv_timeout(TIMEOUT).unwrap();
        assert_eq!((target, bytes.as_slice()), (ono, requested));

        // A later request is answered while the Set is still pending.
        controller.send_command(handle + 1, ono.get(), GET_ROLE, 0, &[]);
        let bytes = controller.next_non_keepalive();
        let pdu = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
        let Message::Response(response) = pdu.messages().next().unwrap().unwrap() else {
            panic!("expected GetRole while Set is pending");
        };
        assert_eq!(
            (response.handle, response.status),
            (Handle::new(handle + 1), OcaStatus::Ok)
        );

        *state.lock().unwrap() = effective.to_vec();
        complete
            .complete(ticket, Completion::Status(OcaStatus::Ok))
            .unwrap()
            .recv_timeout(TIMEOUT)
            .unwrap()
            .unwrap();
        if status == OcaStatus::DeviceError {
            expect_property_notification(&mut controller, ASSIGN, POSITION, &[0, 1]);
        }
        expect_property_notification(&mut controller, ono, id, effective);
        let bytes = controller.next_non_keepalive();
        let pdu = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
        let Message::Response(response) = pdu.messages().next().unwrap().unwrap() else {
            panic!("expected the completed Set response");
        };
        assert_eq!(
            (response.handle, response.status),
            (Handle::new(handle), status)
        );
        if id == NAMES {
            let position = controller.call(handle + 2, ASSIGN.get(), GET_POSITION);
            let expected = if status == OcaStatus::Ok {
                [2, 1, 3]
            } else {
                [1, 1, 1]
            };
            assert_eq!(be16(position.parameters(3)), expected);
            let names = controller.call(handle + 3, ASSIGN.get(), (4, 5));
            assert_eq!(names.parameters(1), effective);
        }

        *state.lock().unwrap() = injected.to_vec();
        let counts = inject
            .inject_property_changed(ono, id, injected)
            .unwrap()
            .recv_timeout(TIMEOUT)
            .unwrap()
            .unwrap();
        assert_eq!(counts.delivered, 1);
        expect_property_notification(&mut controller, ono, id, injected);
    }

    let level = controller.call(30, LEVEL.get(), (4, 1));
    assert_eq!(be32f(level.parameters(3)), [-4.0, -99.0, 15.0]);
    let names = controller.call(31, ASSIGN.get(), (4, 5));
    assert_eq!(names.parameters(1), THREE_NAMES);
    let position = controller.call(32, ASSIGN.get(), GET_POSITION);
    assert_eq!(be16(position.parameters(3)), [1, 1, 3]);
    runtime.stop().unwrap();
}

struct ColdMute(mpsc::Sender<(ONo, CompletionTicket)>);

impl PropertyBacking for ColdMute {
    fn backs(&self, _: ONo, property: PropertyId) -> bool {
        property == PropertyId::new(4, 1)
    }

    fn read(&self, _: ONo, _: PropertyId, _: &mut dyn Writer) -> Result<(), MethodError> {
        Err(MethodError::DEVICE_ERROR)
    }

    fn read_command(
        &self,
        _: ONo,
        _: PropertyId,
        _: &mut dyn Writer,
    ) -> Result<BackingResult, MethodError> {
        Ok(BackingResult::Pending)
    }

    fn deferred(
        &mut self,
        ono: ONo,
        _: PropertyId,
        operation: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        assert_eq!(operation, PendingProperty::Get);
        self.0
            .send((ono, ticket))
            .map_err(|_| MethodError::DEVICE_ERROR)
    }
}

#[test]
fn configured_pending_capacity_completes_24_cold_gets_from_three_tcp_controllers() {
    const TIMEOUT: Duration = Duration::from_secs(5);
    const FIRST_ONO: u32 = 4096;
    const PROPERTIES: u32 = 8;
    const EXPECTED_STATES: [u8; PROPERTIES as usize] = [1, 2, 1, 1, 2, 2, 1, 2];

    let mut spec = runtime_spec("Cold Gets");
    spec.objects = (FIRST_ONO..FIRST_ONO + PROPERTIES)
        .map(|ono| ObjectSpec {
            ono,
            role: format!("Mute {ono}"),
            class: ObjectClass::Mute(MuteState::Muted),
        })
        .collect();
    let (requested, hardware) = mpsc::channel();
    let backings = spec
        .objects
        .iter()
        .map(|object| {
            let backing: Box<dyn PropertyBacking + Send> = Box::new(ColdMute(requested.clone()));
            (ONo::new(object.ono), backing)
        })
        .collect();
    let runtime = DeviceRuntime::start_with_backings_and_options(
        spec,
        backings,
        RuntimeOptions::default().with_pending_command_capacity(32),
    )
    .unwrap();
    let completion = runtime.completion_handle();
    let mut controllers = [
        Controller::connect(runtime.local_addr()),
        Controller::connect(runtime.local_addr()),
        Controller::connect(runtime.local_addr()),
    ];
    for (index, controller) in (0u32..).zip(&mut controllers) {
        controller.keepalive();
        for property in 0..PROPERTIES {
            controller.send_command(
                index * PROPERTIES + property,
                FIRST_ONO + property,
                (4, 1),
                0,
                &[],
            );
        }
    }

    // Hold every completion until the backing has accepted all 24 Gets.
    let pending = (0..24)
        .map(|_| {
            hardware
                .recv_timeout(TIMEOUT)
                .expect("all 24 Gets should defer")
        })
        .collect::<Vec<_>>();
    let receipts = pending
        .into_iter()
        .map(|(ono, ticket)| {
            let state = EXPECTED_STATES[(ono.get() - FIRST_ONO) as usize];
            completion
                .complete(ticket, Completion::Value(&[state]))
                .unwrap()
        })
        .collect::<Vec<_>>();
    for receipt in receipts {
        receipt.recv_timeout(TIMEOUT).unwrap().unwrap();
    }

    for (index, controller) in (0u32..).zip(&mut controllers) {
        let mut replies = Vec::new();
        while replies.len() < PROPERTIES as usize {
            let bytes = controller.next_non_keepalive();
            let pdu = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
            for message in pdu.messages() {
                let Message::Response(response) = message.unwrap() else {
                    panic!("expected a Get response")
                };
                assert_eq!(response.status, OcaStatus::Ok);
                assert_eq!(response.parameters.count(), 1);
                let &[state] = response.parameters.data() else {
                    panic!("expected one MuteState byte")
                };
                replies.push((response.handle.get(), state));
            }
        }
        replies.sort_unstable();
        let expected = (index * PROPERTIES..(index + 1) * PROPERTIES)
            .zip(EXPECTED_STATES)
            .collect::<Vec<_>>();
        assert_eq!(replies, expected);
    }
    runtime.stop().unwrap();
}

#[test]
fn hardware_injects_while_a_tcp_controller_sends_commands() {
    const MUTE: ONo = ONo::new(4096);
    const STATE: PropertyId = PropertyId::new(4, 1);
    const TIMEOUT: Duration = Duration::from_secs(5);

    let runtime = DeviceRuntime::start(runtime_spec("Injection")).unwrap();
    let injection = runtime.injection_handle();
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();
    let event = [0, 0, 0x10, 0, 0, 1, 0, 1, 1, 0, 0];
    controller.call_with(1, 4, (3, 8), 3, &event).parameters(0);

    let (begin, ready) = mpsc::channel();
    let worker_injection = injection.clone();
    let worker = thread::spawn(move || {
        ready.recv_timeout(TIMEOUT).unwrap();
        worker_injection
            .inject_property_changed(MUTE, STATE, &[2])
            .unwrap()
            .recv_timeout(TIMEOUT)
            .unwrap()
            .unwrap()
    });

    controller.send_command(10, MUTE.get(), GET_ROLE, 0, &[]);
    begin.send(()).unwrap();
    for handle in 11..=20 {
        controller.send_command(handle, MUTE.get(), GET_ROLE, 0, &[]);
    }

    let mut responses = Vec::new();
    let mut notifications = 0;
    for _ in 0..12 {
        let bytes = controller.next_non_keepalive();
        let pdu = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
        for message in pdu.messages() {
            match message.unwrap() {
                Message::Notification2(event) => {
                    assert_eq!((event.emitter, event.event), (MUTE, EventId::new(1, 1)));
                    assert_eq!(event.data, [0, 4, 0, 1, 2, 1]);
                    notifications += 1;
                }
                Message::Response(response) => {
                    assert_eq!(response.status, OcaStatus::Ok);
                    assert_eq!(response.parameters.data(), b"\0\x04Mute");
                    responses.push(response.handle.get());
                }
                message => panic!("unexpected message {message:?}"),
            }
        }
        if responses.len() == 11 && notifications == 1 {
            break;
        }
    }
    assert_eq!(responses, (10..=20).collect::<Vec<_>>());
    assert_eq!(notifications, 1);
    assert_eq!(worker.join().unwrap().delivered, 1);

    let counts = injection
        .inject_property_changed(MUTE, STATE, &[2])
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap()
        .unwrap();
    assert_eq!(counts, Default::default());
    // The following response is a wire barrier: no duplicate notification precedes it.
    controller.send_command(21, MUTE.get(), (4, 1), 0, &[]);
    let bytes = controller.next_non_keepalive();
    let pdu = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
    let mut messages = pdu.messages();
    let Message::Response(response) = messages.next().unwrap().unwrap() else {
        panic!("expected Get response without a duplicate notification");
    };
    assert_eq!(response.handle, Handle::new(21));
    assert_eq!(response.status, OcaStatus::Ok);
    assert_eq!(response.parameters.count(), 1);
    assert_eq!(response.parameters.data(), [2]);
    assert!(messages.next().is_none());

    runtime.stop().unwrap();
    assert!(matches!(
        injection.inject_property_changed(MUTE, STATE, &[1]),
        Err(RuntimeStopped)
    ));
}

fn wait_for_session_count(runtime: &DeviceRuntime, expected: usize) {
    let poll_interval = ServerConfig::default().poll_interval;
    let deadline = Instant::now() + poll_interval;
    loop {
        let now = Instant::now();
        let count = runtime.session_count();
        assert!(
            now < deadline,
            "expected {expected} open sessions within {poll_interval:?}, saw {count}"
        );
        if count == expected {
            return;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn session_count_tracks_two_orderly_controller_closes() {
    let runtime = DeviceRuntime::start(runtime_spec("Count")).unwrap();
    assert_eq!(runtime.session_count(), 0);

    let first = Controller::connect(runtime.local_addr());
    wait_for_session_count(&runtime, 1);
    let second = Controller::connect(runtime.local_addr());
    wait_for_session_count(&runtime, 2);

    first.socket.shutdown(Shutdown::Write).unwrap();
    wait_for_session_count(&runtime, 1);
    second.socket.shutdown(Shutdown::Write).unwrap();
    wait_for_session_count(&runtime, 0);
}

#[test]
fn session_count_falls_when_the_controller_socket_is_dropped() {
    let runtime = DeviceRuntime::start(runtime_spec("Drop")).unwrap();
    let controller = Controller::connect(runtime.local_addr());
    wait_for_session_count(&runtime, 1);

    drop(controller);
    wait_for_session_count(&runtime, 0);
}

#[test]
fn session_count_is_independent_across_runtimes_and_shutdown() {
    let a = DeviceRuntime::start(runtime_spec("A")).unwrap();
    let b = DeviceRuntime::start(runtime_spec("B")).unwrap();

    let _a_first = Controller::connect(a.local_addr());
    wait_for_session_count(&a, 1);
    assert_eq!(b.session_count(), 0);
    let _b_first = Controller::connect(b.local_addr());
    wait_for_session_count(&b, 1);
    let _a_second = Controller::connect(a.local_addr());
    wait_for_session_count(&a, 2);
    assert_eq!(b.session_count(), 1);

    assert_eq!(a.stop().unwrap().closed, 2);
    assert_eq!(b.session_count(), 1);
}

#[test]
fn two_runtimes_answer_controllers_with_their_own_identities() {
    let a = DeviceRuntime::start(runtime_spec("A")).unwrap();
    let b = DeviceRuntime::start(runtime_spec("B")).unwrap();
    assert_ne!(a.local_addr().port(), b.local_addr().port());

    for (runtime, label) in [(&a, "A"), (&b, "B")] {
        let mut controller = Controller::connect(runtime.local_addr());
        controller.keepalive();
        let members = controller.call(1, 100, GET_ACTION_OBJECTS);
        assert_eq!(onos(members.parameters(1)), [4096]);

        let manufacturer = controller.call(2, 1, GET_MANUFACTURER);
        let manufacturer =
            OcaManufacturer::decode(&mut Reader::new(manufacturer.parameters(1))).unwrap();
        assert_eq!(manufacturer.name.0, format!("Manufacturer {label}"));
        let model = controller.call(3, 1, GET_PRODUCT);
        let model = OcaProduct::decode(&mut Reader::new(model.parameters(1))).unwrap();
        assert_eq!(model.name.0, format!("Model {label}"));
        assert_eq!(model.model_id.0, format!("Model {label}"));
        assert_eq!(
            controller.text(4, GET_SERIAL_NUMBER),
            format!("Serial {label}")
        );
        assert_eq!(
            controller.text(5, GET_DEVICE_NAME),
            format!("Device {label}")
        );
        assert_eq!(controller.text(6, GET_MESSAGE), format!("Message {label}"));
    }
}

#[test]
fn stopping_a_runtime_closes_its_listener_and_session_only() {
    let a = DeviceRuntime::start(runtime_spec("A")).unwrap();
    let b = DeviceRuntime::start(runtime_spec("B")).unwrap();
    let address = a.local_addr();
    let mut first = Controller::connect(address);
    let mut second = Controller::connect(b.local_addr());
    first.keepalive();
    second.keepalive();
    assert_eq!(first.text(1, GET_DEVICE_NAME), "Device A");
    assert_eq!(second.text(1, GET_DEVICE_NAME), "Device B");

    let stats = a.stop().unwrap();

    assert_eq!(stats.closed, 1);
    assert_eq!(
        TcpStream::connect_timeout(&address, Duration::from_secs(2))
            .unwrap_err()
            .kind(),
        ErrorKind::ConnectionRefused
    );
    assert_eq!(first.socket.read(&mut [0]).unwrap(), 0, "expected EOF");
    assert_eq!(second.text(2, GET_DEVICE_NAME), "Device B");
}

#[test]
fn starting_a_runtime_preserves_existing_sessions() {
    let a = DeviceRuntime::start(runtime_spec("A")).unwrap();
    let b = DeviceRuntime::start(runtime_spec("B")).unwrap();
    let mut existing = [
        (Controller::connect(a.local_addr()), "Device A"),
        (Controller::connect(b.local_addr()), "Device B"),
    ];
    for (controller, name) in &mut existing {
        controller.keepalive();
        assert_eq!(controller.text(1, GET_DEVICE_NAME), *name);
    }

    let c = DeviceRuntime::start(runtime_spec("C")).unwrap();

    for (controller, name) in &mut existing {
        assert_eq!(controller.text(2, GET_DEVICE_NAME), *name);
    }
    let mut controller = Controller::connect(c.local_addr());
    controller.keepalive();
    assert_eq!(controller.text(1, GET_DEVICE_NAME), "Device C");
}

#[test]
fn rejected_runtime_start_leaves_the_existing_runtime_reachable() {
    let active = DeviceRuntime::start(runtime_spec("Active")).unwrap();
    let mut conflicting = runtime_spec("Conflicting");
    conflicting.network.port = active.local_addr().port();
    let Err(RuntimeError::Server(ServerError::Bind(error))) = DeviceRuntime::start(conflicting)
    else {
        panic!("starting with an occupied port must fail at bind");
    };
    assert_eq!(error.kind(), ErrorKind::AddrInUse);
    let mut controller = Controller::connect(active.local_addr());
    controller.keepalive();
    assert_eq!(controller.text(1, GET_DEVICE_NAME), "Device Active");
}

#[test]
fn controllers_enumerate_a_programmatic_tree_and_read_its_controls() {
    let mut spec = runtime_spec("Mixer");
    spec.objects = vec![ObjectSpec {
        ono: 4200,
        role: "Channel".into(),
        class: ObjectClass::Block(BlockSpec {
            objects: vec![
                ObjectSpec {
                    ono: 4201,
                    role: "Trim".into(),
                    class: ObjectClass::Gain(GainSpec {
                        initial_gain: -3.0,
                        gain_min: -18.0,
                        gain_max: 6.0,
                    }),
                },
                ObjectSpec {
                    ono: 4202,
                    role: "Signal Mute".into(),
                    class: ObjectClass::Mute(MuteState::Unmuted),
                },
            ],
        }),
    }];
    let runtime = DeviceRuntime::start(spec).unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();

    let root = controller.call(1, 100, GET_ACTION_OBJECTS);
    assert_members(root.parameters(1), &[(4200, &[1, 1, 3])]);
    let channel = controller.call(2, 4200, GET_ACTION_OBJECTS);
    assert_members(
        channel.parameters(1),
        &[(4201, &[1, 1, 1, 5]), (4202, &[1, 1, 1, 2])],
    );
    assert_eq!(role(&controller.call(3, 4200, GET_ROLE)), "Channel");
    assert_eq!(role(&controller.call(4, 4201, GET_ROLE)), "Trim");
    assert_eq!(role(&controller.call(5, 4202, GET_ROLE)), "Signal Mute");
    let gain = controller.call(6, 4201, (4, 1)); // GetGain
    assert_eq!(be32f(gain.parameters(3)), [-3.0, -18.0, 6.0]);
    let mute = controller.call(7, 4202, (4, 1)); // GetState
    assert_eq!(mute.parameters(1), [2]); // Unmuted
}

fn assert_members(data: &[u8], expected: &[(u32, &[u16])]) {
    let mut reader = Reader::new(data);
    assert_eq!(
        usize::from(u16::decode(&mut reader).unwrap()),
        expected.len()
    );
    for &(ono, class) in expected {
        let member = OcaObjectIdentification::decode(&mut reader).unwrap();
        assert_eq!(member.o_no, ono);
        assert_eq!(member.class_identification.class_id, ClassId::new(class));
    }
    reader.expect_exhausted().unwrap();
}

#[test]
fn yaml_message_reaches_the_device_manager() {
    let mut spec = DeviceSpec::from_yaml_str("device:\n  message: Prêt").unwrap();
    spec.network = runtime_spec("YAML").network;
    let runtime = DeviceRuntime::start(spec).unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();
    assert_eq!(controller.text(1, GET_MESSAGE), "Prêt");
}

#[test]
#[expect(deprecated, reason = "exercise the classic EV1 notification fallback")]
fn property_change_bursts_deliver_both_notifications_and_keep_the_session_open() {
    let mut spec = DeviceSpec::from_yaml_str(include_str!("../examples/realistic.yaml")).unwrap();
    spec.network = runtime_spec("Burst").network;
    let runtime = DeviceRuntime::start(spec).unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();

    let ranges = writable_ranges(&mut controller);
    assert_eq!(
        ranges.len(),
        18,
        "the example's writable value+range properties"
    );

    // Send repeated min/max sweeps as one command PDU and read only after the send.
    // This leaves the TCP receive window open while making the dispatch burst repeatable.
    let mut commands = Vec::new();
    let mut expected = Vec::new();
    for _ in 0..8 {
        for range in &ranges {
            for value in [&range.min, &range.max] {
                let handle = Handle::new(1000 + u32::try_from(expected.len()).unwrap());
                let setter = Ocp1Command::new(
                    true,
                    handle,
                    range.target,
                    range.setter,
                    Ocp1Parameters::new(1, value).unwrap(),
                );
                commands.extend_from_slice(&setter.encode_to_vec().unwrap());
                expected.push((handle, range, value));
            }
        }
    }
    controller.send(&pdu(1, u16::try_from(expected.len()).unwrap(), &commands));

    let frames: Vec<_> = std::iter::repeat_with(|| controller.pdu())
        .filter(|frame| frame[7] != 4) // the server can interleave heartbeats
        .take(3 * expected.len())
        .collect();
    for ((handle, range, value), frames) in expected.into_iter().zip(frames.chunks_exact(3)) {
        let payload = [
            range.property.encode_to_vec().unwrap().as_slice(),
            value,
            &[1], // CurrentChanged
        ]
        .concat();
        let mut received = [false; 2];
        for frame in frames {
            let frame = Pdu::decode(&mut Reader::new(frame)).unwrap();
            assert_eq!(frame.message_count(), 1);
            match frame.messages().next().unwrap().unwrap() {
                Message::Notification1(event) => {
                    assert!(
                        !received[0],
                        "duplicate classic notification for {handle:?}"
                    );
                    assert_eq!(event.target, ONo::new(7000));
                    assert_eq!(event.method, MethodId::new(1, 1));
                    assert_eq!(event.context, b"classic");
                    assert_eq!(event.emitter, range.target);
                    assert_eq!(event.event, EventId::new(1, 1));
                    assert_eq!(event.parameters, payload);
                    received[0] = true;
                }
                Message::Notification2(event) => {
                    assert!(!received[1], "duplicate EV2 notification for {handle:?}");
                    assert_eq!(event.emitter, range.target);
                    assert_eq!(event.event, EventId::new(1, 1));
                    assert_eq!(event.kind, Notification2Type::Event);
                    assert_eq!(event.data, payload);
                    received[1] = true;
                }
                Message::Response(response) => {
                    assert_eq!(response.handle, handle);
                    assert_eq!(response.status, OcaStatus::Ok);
                    assert_eq!(received, [true; 2], "missing notifications for {handle:?}");
                }
                other => panic!("unexpected outbound message {other:?}"),
            }
        }
    }
    assert_eq!(controller.text(2000, GET_DEVICE_NAME), "Rack Unit 3000");
}

struct WritableRange {
    target: ONo,
    property: PropertyId,
    setter: MethodId,
    min: Vec<u8>,
    max: Vec<u8>,
}

fn writable_ranges(controller: &mut Controller) -> Vec<WritableRange> {
    let members = controller.call(1, 100, (3, 6)); // GetMembersRecursive
    let mut reader = Reader::new(members.parameters(1));
    let count = u16::decode(&mut reader).unwrap();
    let mut handle = 2;
    let mut ranges = Vec::new();

    for _ in 0..count {
        let member = OcaBlockMember::decode(&mut reader)
            .unwrap()
            .member_object_identification;
        let ono = member.o_no;
        let mut class = ALL_CLASSES
            .iter()
            .copied()
            .find(|class| class.class_id == member.class_identification.class_id);
        let before = ranges.len();
        while let Some(definition) = class {
            for (index, property) in definition.properties.iter().enumerate() {
                let (Some(getter), Some(setter)) = (property.getter, property.setter) else {
                    continue;
                };
                if definition.find_method(getter).unwrap().returns != 3 {
                    continue;
                }
                let response = controller.call(handle, ono, (getter.def_level, getter.index));
                handle += 1;
                let values = response.parameters(3);
                let (min, max) = match property.type_name {
                    "OcaUint16" => {
                        assert_eq!(values.len(), 6);
                        (values[2..4].to_vec(), values[4..6].to_vec())
                    }
                    "OcaFloat32" => {
                        assert_eq!(values.len(), 12);
                        (values[4..8].to_vec(), values[8..12].to_vec())
                    }
                    "OcaDBr" => {
                        // Threshold bounds are floats. Keep the current value's reference
                        // when rebuilding the OcaDBr passed to SetThreshold.
                        assert_eq!(values.len(), 16);
                        (
                            [&values[8..12], &values[4..8]].concat(),
                            [&values[12..16], &values[4..8]].concat(),
                        )
                    }
                    other => panic!("unexpected range type {other}"),
                };
                ranges.push(WritableRange {
                    target: ONo::new(ono),
                    property: PropertyId::new(
                        definition.def_level,
                        u16::try_from(index + 1).unwrap(),
                    ),
                    setter,
                    min,
                    max,
                });
            }
            class = definition.parent;
        }
        if ranges.len() != before {
            subscribe_to_property_changes(controller, ono, handle);
            handle += 2;
        }
    }
    reader.expect_exhausted().unwrap();
    ranges
}

fn subscribe_to_property_changes(controller: &mut Controller, ono: u32, handle: u32) {
    let event = [ono.to_be_bytes().as_slice(), &[0, 1, 0, 1]].concat();
    let ev2 = [event.as_slice(), &[1, 0, 0]].concat(); // normal mode, empty destination
    let reply = controller.call_with(handle, 4, (3, 8), 3, &ev2);
    assert!(reply.parameters(0).is_empty());

    // Subscriber method (7000, 1.1), context, normal mode, empty destination.
    let ev1 = [
        event.as_slice(),
        &7000u32.to_be_bytes(),
        &[0, 1, 0, 1, 0, 7],
        b"classic",
        &[1, 0, 0],
    ]
    .concat();
    let reply = controller.call_with(handle + 1, 4, (3, 1), 5, &ev1);
    assert!(reply.parameters(0).is_empty());
}

#[test]
fn a_device_spawned_from_the_example_yaml_serves_a_real_controller() {
    let spec = DeviceSpec::from_path(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/realistic.yaml"
    ))
    .expect("the shipped example must be valid");

    let server = Server::bind(ServerConfig::new(SocketAddr::from(([127, 0, 0, 1], 0))))
        .expect("could not bind the test listener");
    let addr = server.local_addr();
    let handle = server.handle();

    // Exactly what `oca-factory spawn` does: build the device on this frame and let the
    // server borrow it. The test thread plays controller.
    let device_thread = thread::spawn(move || {
        with_device(&spec, |device| {
            assert_eq!(
                device.tree().len(),
                21,
                "3 mandatory objects + 18 from the description"
            );
            server.serve(device).expect("the server failed")
        })
        .expect("the example must build into a device")
    });

    let stats = {
        let guard = StopOnPanic(handle.clone());
        let mut controller = Controller::connect(addr);

        // 1. The gate: no controller sends a command until the device keep-alives back.
        controller.send(&pdu(4, 1, &1u16.to_be_bytes()));
        let keepalive = controller.pdu();
        assert_eq!(
            keepalive[7], 4,
            "the device must answer a keep-alive with one"
        );

        // 2. Tree discovery from the hard-coded root block. Four direct members, in
        //    declaration order, and `Fixed Room Sensor`'s explicit ONo honoured.
        let members = controller.call(1, 100, GET_ACTION_OBJECTS);
        assert_eq!(members.status, 0, "GetActionObjects on the root block");
        assert_eq!(members.count, 1);
        assert_eq!(u16::from_be_bytes([members.data[0], members.data[1]]), 4);
        assert_eq!(onos(&members.data), [4096, 4100, 4102, 5000]);

        // 3. Recursing into a block finds its own members, at their own numbers.
        let nested = controller.call(2, 4096, GET_ACTION_OBJECTS);
        assert_eq!(nested.status, 0);
        assert_eq!(
            onos(&nested.data),
            [4097, 4098, 4099, 5001, 5002, 5005, 5007]
        );

        // 4. Roles come back from the YAML, per object.
        assert_eq!(role(&controller.call(3, 4097, GET_ROLE)), "Mute");
        assert_eq!(role(&controller.call(4, 4099, GET_ROLE)), "Compressor");
        assert_eq!(
            role(&controller.call(5, 5000, GET_ROLE)),
            "Fixed Room Sensor"
        );

        // 5. Initial property values reached the objects. `positions: ["Off", "On"]` with
        //    `initial_position: 1` must read back as 1, bounded by 1..=2 — the bounds the
        //    conformance suite then drives the property through.
        let position = controller.call(6, 4097, GET_POSITION);
        assert_eq!(position.status, 0);
        assert_eq!(position.count, 3);
        assert_eq!(be16(&position.data), [1, 1, 2]);

        // 6. A write lands, and is visible to the next read.
        let set = controller.call_with(7, 4097, SET_POSITION, 1, &2u16.to_be_bytes());
        assert_eq!(set.status, 0, "SetPosition");
        assert_eq!(
            be16(&controller.call(8, 4097, GET_POSITION).data),
            [2, 1, 2]
        );

        // 7. A float property, with the range the YAML widened.
        let reading = controller.call(9, 4102, GET_READING);
        assert_eq!(reading.status, 0);
        assert_eq!(reading.count, 3);
        assert_eq!(be32f(&reading.data), [21.5, -10.0, 60.0]);

        // 8. An object number nothing occupies is `BadONo` (5), not a dropped command:
        //    AES70.js reads any other answer as "this device is broken", not "absent".
        assert_eq!(controller.call(10, 9999, GET_ROLE).status, 5);

        drop(guard);
        handle.shutdown();
        device_thread.join().expect("the device thread panicked")
    };

    assert_eq!(stats.accepted, 1);
    assert_eq!(stats.closed, 1);
    assert_eq!(stats.framing_errors, 0);
    assert!(stats.pdus_out >= 10);
}

/// Stops the server even if an assertion unwinds, so a failing test cannot hang the run.
struct StopOnPanic(ServerHandle);

impl Drop for StopOnPanic {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

// ---------------------------------------------------------------------------------------
// The controller
// ---------------------------------------------------------------------------------------

/// One decoded `Ocp1Response`.
#[derive(Debug)]
struct Response {
    status: u8,
    count: u8,
    data: Vec<u8>,
}

impl Response {
    fn parameters(&self, count: u8) -> &[u8] {
        assert_eq!(self.status, 0);
        assert_eq!(self.count, count);
        &self.data
    }
}

struct Controller {
    socket: TcpStream,
}

impl Controller {
    fn connect(addr: SocketAddr) -> Controller {
        let socket = TcpStream::connect(addr).expect("could not reach the device");
        socket.set_nodelay(true).expect("nodelay");
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("read timeout");
        Controller { socket }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.socket.write_all(bytes).expect("write to the device");
    }

    fn keepalive(&mut self) {
        self.send(&pdu(4, 1, &5u16.to_be_bytes()));
        assert_eq!(self.pdu()[7], 4, "expected a keep-alive response");
    }

    fn text(&mut self, handle: u32, method: (u16, u16)) -> String {
        let response = self.call(handle, 1, method);
        OcaString::decode(&mut Reader::new(response.parameters(1)))
            .unwrap()
            .0
            .to_owned()
    }

    /// One `Ocp1CmdRrq` with no parameters, and its response.
    fn call(&mut self, handle: u32, target: u32, method: (u16, u16)) -> Response {
        self.call_with(handle, target, method, 0, &[])
    }

    /// One `Ocp1CmdRrq` with `count` marshalled parameters, and its response.
    fn call_with(
        &mut self,
        handle: u32,
        target: u32,
        method: (u16, u16),
        count: u8,
        parameters: &[u8],
    ) -> Response {
        self.send_command(handle, target, method, count, parameters);

        // The device may interleave a heartbeat of its own; skip anything that is not the
        // response to this handle.
        loop {
            let frame = self.pdu();
            if frame[7] != 3 {
                continue;
            }
            // sync(1) version(2) size(4) type(1) count(2) then the response body:
            // u32 ResponseSize | u32 Handle | u8 StatusCode | u8 ParameterCount | params
            let echoed = u32::from_be_bytes([frame[14], frame[15], frame[16], frame[17]]);
            if echoed != handle {
                continue;
            }
            return Response {
                status: frame[18],
                count: frame[19],
                data: frame[20..].to_vec(),
            };
        }
    }

    fn send_command(
        &mut self,
        handle: u32,
        target: u32,
        method: (u16, u16),
        count: u8,
        parameters: &[u8],
    ) {
        let mut body = Vec::new();
        // u32 CommandSize | u32 Handle | u32 TargetONo | u16 DefLevel | u16 MethodIndex
        // | u8 ParameterCount | parameters
        body.extend_from_slice(&((17 + parameters.len()) as u32).to_be_bytes());
        body.extend_from_slice(&handle.to_be_bytes());
        body.extend_from_slice(&target.to_be_bytes());
        body.extend_from_slice(&method.0.to_be_bytes());
        body.extend_from_slice(&method.1.to_be_bytes());
        body.push(count);
        body.extend_from_slice(parameters);
        self.send(&pdu(1, 1, &body));
    }

    fn next_non_keepalive(&mut self) -> Vec<u8> {
        loop {
            let frame = self.pdu();
            if frame[7] != 4 {
                return frame;
            }
        }
    }

    /// One whole PDU off the wire, header included.
    fn pdu(&mut self) -> Vec<u8> {
        let mut header = [0u8; 7];
        self.socket
            .read_exact(&mut header)
            .expect("the device closed the connection");
        assert_eq!(header[0], 0x3B, "SyncVal");
        assert_eq!(
            u16::from_be_bytes([header[1], header[2]]),
            4,
            "protocol version"
        );
        let size = u32::from_be_bytes([header[3], header[4], header[5], header[6]]) as usize;
        let mut rest = vec![0u8; size - 6];
        self.socket.read_exact(&mut rest).expect("truncated PDU");
        let mut whole = header.to_vec();
        whole.extend_from_slice(&rest);
        whole
    }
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

/// The object numbers in an `OcaList<OcaObjectIdentification>`.
///
/// Each entry is `u32 ONo ‖ String16 ClassID ‖ u16 ClassVersion`, and `String16` is a
/// `u16` count of `u16` levels — so an entry's length depends on how deep its class sits.
fn onos(list: &[u8]) -> Vec<u32> {
    let count = usize::from(u16::from_be_bytes([list[0], list[1]]));
    let mut at = 2;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(u32::from_be_bytes([
            list[at],
            list[at + 1],
            list[at + 2],
            list[at + 3],
        ]));
        at += 4;
        let levels = usize::from(u16::from_be_bytes([list[at], list[at + 1]]));
        at += 2 + levels * 2 + 2;
    }
    out
}

/// An `OcaString`: a `u16` length prefix and UTF-8 bytes.
fn role(response: &Response) -> String {
    assert_eq!(response.status, 0, "GetRole");
    assert_eq!(response.count, 1);
    let len = usize::from(u16::from_be_bytes([response.data[0], response.data[1]]));
    String::from_utf8(response.data[2..2 + len].to_vec()).expect("roles are UTF-8")
}

fn be16(data: &[u8]) -> Vec<u16> {
    data.chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect()
}

fn be32f(data: &[u8]) -> Vec<f32> {
    data.chunks_exact(4)
        .map(|quad| f32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]))
        .collect()
}

#[test]
fn the_large_device_serves_its_complete_tree_and_resolves_the_deepest_role_path() {
    let mut spec = DeviceSpec::from_yaml_str(include_str!("fixtures/large-tree.yaml")).unwrap();
    assert_eq!(spec.object_count(), 3003);
    spec.network = runtime_spec("Large Tree").network;
    let runtime = DeviceRuntime::start(spec).unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();

    let response = controller.call(1, 100, (3, 6));
    let members = OcaListRef::<OcaBlockMember>::decode_exact(response.parameters(1)).unwrap();
    assert_eq!(members.len(), 3000);
    for (member, ono) in members.iter().zip(4096..=7095) {
        assert_eq!(member.unwrap().member_object_identification.o_no, ono);
    }

    let path = b"\0\x04\0\x08Group 60\0\x08Controls\0\x07Block 8\0\x05State\0\x1f";
    let response = controller.call_with(2, 100, (3, 20), 2, path);
    let matches =
        OcaListRef::<OcaActionObjectSearchResult>::decode_exact(response.parameters(1)).unwrap();
    assert_eq!(matches.len(), 1);
    let found = matches.iter().next().unwrap().unwrap();
    assert_eq!(found.identification.o_no, 7095);
    assert_eq!(found.role.as_str(), "State");
    assert_eq!(
        found
            .container_path
            .iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
        [7046, 7055, 7091]
    );
    runtime.stop().unwrap();
}

#[test]
fn the_large_factory_device_accepts_one_subscription_per_object() {
    let mut spec = DeviceSpec::from_yaml_str(include_str!("fixtures/large-tree.yaml")).unwrap();
    spec.network = runtime_spec("Large Tree").network;
    let runtime = DeviceRuntime::start(spec).unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();

    for ono in [1_u32, 4, 100].into_iter().chain(4096..=7095) {
        let mut event = ono.to_be_bytes().to_vec();
        event.extend_from_slice(&[0, 1, 0, 1, 1, 0, 0]);
        controller
            .call_with(ono, 4, (3, 8), 3, &event)
            .parameters(0);
    }
    runtime.stop().unwrap();
}

fn backed_values_spec() -> DeviceSpec {
    let mut spec =
        DeviceSpec::from_yaml_str(include_str!("../examples/backed-values.yaml")).unwrap();
    spec.network.port = 0;
    spec
}

#[test]
fn frequency_and_string_advertise_the_current_controller_class_ids() {
    let runtime = DeviceRuntime::start(backed_values_spec()).unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    let response = controller.call(1, 100, GET_ACTION_OBJECTS);
    let members =
        OcaListRef::<OcaObjectIdentification>::decode_exact(response.parameters(1)).unwrap();
    for (ono, lineage, expected_role) in [
        (4097, &[1, 1, 1, 8][..], "Filter Frequency"),
        (4101, &[1, 1, 2, 1, 12][..], "Display Text"),
    ] {
        let expected = OcaClassIdentification {
            class_id: ClassId::new(lineage),
            class_version: 3,
        };
        let member = members
            .iter()
            .map(Result::unwrap)
            .find(|member| member.o_no == ono)
            .unwrap();
        assert_eq!(member.class_identification, expected);
        let identification = controller.call(2, ono, (1, 1));
        assert_eq!(
            OcaClassIdentification::decode_exact(identification.parameters(1)).unwrap(),
            expected
        );
        assert_eq!(role(&controller.call(3, ono, GET_ROLE)), expected_role);
        assert_eq!(controller.call(4, ono, (2, 1)).parameters(1), [1]);
    }
    assert_eq!(controller.call(5, 4101, (3, 1)).parameters(1), [1]);
}

#[test]
fn yaml_delay_reports_seconds_and_accepts_its_inclusive_bounds() {
    let runtime = DeviceRuntime::start(backed_values_spec()).unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    let expected: Vec<_> = [0.125_f32, 0.0, 0.5]
        .into_iter()
        .flat_map(f32::to_be_bytes)
        .collect();
    assert_eq!(controller.call(1, 4096, (4, 1)).parameters(3), expected);
    controller
        .call_with(2, 4096, (4, 2), 1, &0.5_f32.to_be_bytes())
        .parameters(0);
    assert_eq!(
        controller
            .call_with(3, 4096, (4, 2), 1, &0.75_f32.to_be_bytes())
            .status,
        OcaStatus::ParameterOutOfRange.as_u8()
    );
}

fn encode_value(text: &str) -> Vec<u8> {
    let mut bytes = u16::try_from(text.chars().count())
        .unwrap()
        .to_be_bytes()
        .to_vec();
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

#[test]
fn yaml_values_use_class_specific_accessors_and_sensor_readings_are_read_only() {
    let runtime = DeviceRuntime::start(backed_values_spec()).unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    for (ono, level, values) in [
        (4097, 4, [1000.0_f32, 20.0, 20_000.0]),
        (4098, 5, [0.5, -1.0, 1.0]),
        (4099, 5, [24.0, -20.0, 85.0]),
    ] {
        let expected: Vec<_> = values.into_iter().flat_map(f32::to_be_bytes).collect();
        assert_eq!(controller.call(1, ono, (level, 1)).parameters(3), expected);
        if ono == 4099 {
            assert_eq!(
                controller
                    .call_with(2, ono, (level, 2), 1, &expected[..4])
                    .status,
                11
            );
        } else {
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(
                    controller
                        .call_with(2, ono, (level, 2), 1, &bad.to_be_bytes())
                        .status,
                    7
                );
            }
            controller
                .call_with(3, ono, (level, 2), 1, &expected[4..8])
                .parameters(0);
            let reading = controller.call(4, ono, (level, 1));
            assert_eq!(&reading.parameters(3)[..4], &expected[4..8]);
        }
    }

    assert_eq!(controller.call(1, 4100, (5, 1)).parameters(1), [1]);
    assert_eq!(controller.call_with(2, 4100, (5, 2), 1, &[0]).status, 11);
    assert_eq!(
        controller.call(3, 4101, (5, 1)).parameters(1),
        b"\0\x06Gr\xc3\xbcn \xf0\x9f\x8e\x9b"
    );
    assert_eq!(controller.call(4, 4101, (5, 2)).parameters(1), [0, 12]);
    assert_eq!(controller.call_with(5, 4101, (5, 3), 1, &[0, 9]).status, 7);
    controller
        .call_with(6, 4101, (5, 3), 1, &[0, 10])
        .parameters(0);
    assert_eq!(controller.call(7, 4101, (5, 2)).parameters(1), [0, 10]);

    assert_eq!(
        controller.call(8, 4102, (5, 1)).parameters(1),
        encode_value(r#"{"ready":true,"label":"Grün 🎛"}"#)
    );
    assert_eq!(controller.call(9, 4102, (5, 2)).parameters(1), [8, 0]);
    assert_eq!(
        controller.call_with(10, 4102, (5, 3), 1, &[0, 34]).status,
        7
    );
    controller
        .call_with(10, 4102, (5, 3), 1, &[0, 35])
        .parameters(0);
    assert_eq!(controller.call(11, 4102, (5, 2)).parameters(1), [0, 35]);
    assert_eq!(
        controller.call(12, 4103, (5, 3)).parameters(1),
        3600u16.to_be_bytes()
    );
    assert_eq!(
        controller.call_with(13, 4103, (5, 4), 1, &[0, 5]).status,
        11
    );

    for json in [
        r#"{"c":[true,false,null,-0.25E+2,"\uD83C\uDF9B"]}"#.to_owned(),
        format!("\"{}é\"", "🎛".repeat(899)),
    ] {
        let wire = encode_value(&json);
        controller
            .call_with(14, 4103, (5, 2), 1, &wire)
            .parameters(0);
        assert_eq!(controller.call(15, 4103, (5, 1)).parameters(1), wire);
    }
    let too_large = encode_value(&format!("\"{}éa\"", "🎛".repeat(899)));
    assert_eq!(
        controller.call_with(16, 4103, (5, 2), 1, &too_large).status,
        7
    );
    for json in [r#""\uD800""#, "01", "[1.]", "true false", "{\"value\":}"] {
        assert_eq!(
            controller
                .call_with(16, 4103, (5, 2), 1, &encode_value(json))
                .status,
            4
        );
    }
}

#[derive(Debug)]
enum ValueRequest {
    Read(CompletionTicket),
    Write(CompletionTicket, Vec<u8>),
}

struct ValueBacking {
    current: Arc<Mutex<Vec<u8>>>,
    requests: mpsc::Sender<ValueRequest>,
    defer_reads: bool,
}

impl PropertyBacking for ValueBacking {
    fn backs(&self, _: ONo, id: PropertyId) -> bool {
        id == PropertyId::new(5, 1)
    }

    fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        out.write_bytes(&self.current.lock().unwrap())?;
        Ok(())
    }

    fn read_command(
        &self,
        ono: ONo,
        property: PropertyId,
        out: &mut dyn Writer,
    ) -> Result<BackingResult, MethodError> {
        if self.defer_reads {
            return Ok(BackingResult::Pending);
        }
        self.read(ono, property, out)?;
        Ok(BackingResult::Ready)
    }

    fn write_command(
        &mut self,
        _: ONo,
        _: PropertyId,
        _: &[u8],
    ) -> Result<BackingResult, MethodError> {
        Ok(BackingResult::Pending)
    }

    fn deferred(
        &mut self,
        _: ONo,
        _: PropertyId,
        operation: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        let request = match operation {
            PendingProperty::Get => ValueRequest::Read(ticket),
            PendingProperty::Set(bytes) => ValueRequest::Write(ticket, bytes.to_vec()),
        };
        self.requests
            .send(request)
            .map_err(|_| MethodError::DEVICE_ERROR)
    }
}

fn subscribe_to_value(controller: &mut Controller, ono: ONo, property: PropertyId) {
    let mut subscription = ono.get().to_be_bytes().to_vec();
    property.encode(&mut subscription).unwrap();
    subscription.extend([1, 0, 0]); // Normal delivery, empty destination.
    controller
        .call_with(1, 4, (3, 10), 4, &subscription)
        .parameters(0);
}

fn expect_deferred_reply(
    controller: &mut Controller,
    handle: u32,
    status: OcaStatus,
    count: u8,
    data: &[u8],
) {
    let bytes = controller.next_non_keepalive();
    let frame = Pdu::decode(&mut Reader::new(&bytes)).unwrap();
    let Message::Response(response) = frame.messages().next().unwrap().unwrap() else {
        panic!("expected response for handle {handle}");
    };
    assert_eq!(response.handle, Handle::new(handle));
    assert_eq!(response.status, status);
    assert_eq!(response.parameters.count(), count);
    assert_eq!(response.parameters.data(), data);
}

#[test]
fn structured_backing_confirms_each_explicit_write_and_validates_deferred_reads() {
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Settings {
        label: String,
    }

    const ONO: ONo = ONo::new(4103);
    const MAX_LEN: u16 = 3600;
    const VALUE: PropertyId = PropertyId::new(5, 1);
    const WAIT: Duration = Duration::from_secs(5);
    let restored = encode_value(r#"{"label":"restored"}"#);
    let current = Arc::new(Mutex::new(restored.clone()));
    let (requests, hardware) = mpsc::channel();
    let runtime = DeviceRuntime::start_with_backings(
        backed_values_spec(),
        vec![(
            ONO,
            Box::new(ValueBacking {
                current: Arc::clone(&current),
                requests,
                defer_reads: true,
            }),
        )],
    )
    .unwrap();
    let completion = runtime.completion_handle();
    let finish = |ticket, result| {
        completion
            .complete(ticket, result)
            .unwrap()
            .recv_timeout(WAIT)
            .unwrap()
            .unwrap();
    };
    let mut controller = Controller::connect(runtime.local_addr());
    controller.keepalive();
    subscribe_to_value(&mut controller, ONO, VALUE);
    assert!(
        hardware.try_recv().is_err(),
        "install and subscribe cannot write"
    );

    controller.send_command(2, ONO.get(), (5, 1), 0, &[]);
    let ValueRequest::Read(ticket) = hardware.recv_timeout(WAIT).unwrap() else {
        panic!("a Get must deliver a read request");
    };
    finish(ticket, Completion::Value(&restored));
    expect_deferred_reply(&mut controller, 2, OcaStatus::Ok, 1, &restored);

    let desired = Settings {
        label: "é🎛".repeat(598),
    };
    let value = oca_factory::encode_json_value(&desired, MAX_LEN).unwrap();
    assert_eq!(value.len(), usize::from(MAX_LEN) + 2);
    assert_eq!(
        oca_factory::decode_json_value::<Settings>(&value, MAX_LEN).unwrap(),
        desired
    );
    assert_eq!(
        oca_factory::encode_json_value(&desired, MAX_LEN - 1),
        Err(MethodError::OUT_OF_RANGE)
    );
    assert_eq!(
        oca_factory::decode_json_value::<Settings>(&value, MAX_LEN - 1).unwrap_err(),
        MethodError::OUT_OF_RANGE
    );
    for handle in [3, 4] {
        controller.send_command(handle, ONO.get(), (5, 2), 1, &value);
        let ValueRequest::Write(ticket, requested) = hardware.recv_timeout(WAIT).unwrap() else {
            panic!("each explicit Set must deliver a write request");
        };
        assert_eq!(requested, value);
        // GetMaxLen returns while the setting is still waiting for confirmation.
        assert_eq!(
            controller.call(50, ONO.get(), (5, 3)).parameters(1),
            MAX_LEN.to_be_bytes()
        );
        *current.lock().unwrap() = requested;
        finish(ticket, Completion::Status(OcaStatus::Ok));
        expect_property_notification(&mut controller, ONO, VALUE, &value);
        expect_deferred_reply(&mut controller, handle, OcaStatus::Ok, 0, &[]);
    }
    for (handle, status) in [(5, OcaStatus::DeviceError), (6, OcaStatus::Timeout)] {
        controller.send_command(handle, ONO.get(), (5, 2), 1, &restored);
        let ValueRequest::Write(ticket, _) = hardware.recv_timeout(WAIT).unwrap() else {
            panic!("expected pending Set");
        };
        finish(ticket, Completion::Status(status));
        expect_deferred_reply(&mut controller, handle, status, 0, &[]);
    }

    let malformed = encode_value("{]");
    let over_limit = encode_value(&format!("\"{}éa\"", "🎛".repeat(899)));
    for (handle, bytes, status, count, data) in [
        (7, &malformed, OcaStatus::BadFormat, 0, &[][..]),
        (17, &over_limit, OcaStatus::ParameterOutOfRange, 0, &[][..]),
        (27, &value, OcaStatus::Ok, 1, value.as_slice()),
    ] {
        controller.send_command(handle, ONO.get(), (5, 1), 0, &[]);
        let ValueRequest::Read(ticket) = hardware.recv_timeout(WAIT).unwrap() else {
            panic!("expected pending Get");
        };
        finish(ticket, Completion::Value(bytes));
        expect_deferred_reply(&mut controller, handle, status, count, data);
    }

    let mut trailing = restored.clone();
    trailing.push(b' ');
    let over_capacity = encode_value(&format!("\"{}\"", "🎛".repeat(1024)));
    for (count, bytes, status) in [
        (1, trailing, 6),
        (2, restored.clone(), 6),
        (1, vec![0, 1, 0xff], 4),
        (1, encode_value("[1,]"), 4),
        (1, over_limit.clone(), 7),
        (1, over_capacity, 7),
    ] {
        assert_eq!(
            controller
                .call_with(8, ONO.get(), (5, 2), count, &bytes)
                .status,
            status
        );
    }
    assert_eq!(
        controller.call_with(9, ONO.get(), (5, 1), 1, &[0]).status,
        6
    );
    assert!(
        hardware.try_recv().is_err(),
        "invalid commands cannot start hardware work"
    );

    controller.send_command(30, ONO.get(), (5, 2), 1, &restored);
    let ValueRequest::Write(ticket, _) = hardware.recv_timeout(WAIT).unwrap() else {
        panic!("expected pending Set");
    };
    *current.lock().unwrap() = over_limit.clone();
    finish(ticket, Completion::Status(OcaStatus::Ok));
    // The backing confirmed the Set, but its over-limit readback cannot be published.
    expect_deferred_reply(&mut controller, 30, OcaStatus::Ok, 0, &[]);

    let external = encode_value(&format!("\"{}\"", "🎛".repeat(890)));
    *current.lock().unwrap() = external.clone();
    let injection = runtime.injection_handle();
    let inject = || {
        injection
            .inject_property_changed(ONO, VALUE, &external)
            .unwrap()
            .recv_timeout(WAIT)
            .unwrap()
            .unwrap()
            .delivered
    };
    assert_eq!(inject(), 1);
    expect_property_notification(&mut controller, ONO, VALUE, &external);
    assert_eq!(inject(), 0, "the baseline retains a complete large value");
    assert!(
        hardware.try_recv().is_err(),
        "external changes cannot start a Set"
    );
}

#[test]
fn sensor_backing_is_read_only_for_controllers_and_publishes_external_changes() {
    const ONO: ONo = ONo::new(4102);
    const READING: PropertyId = PropertyId::new(5, 1);
    const WAIT: Duration = Duration::from_secs(5);
    let restored = encode_value(r#"{"ready":false}"#);
    let current = Arc::new(Mutex::new(restored.clone()));
    let (requests, hardware) = mpsc::channel();
    let runtime = DeviceRuntime::start_with_backings(
        backed_values_spec(),
        vec![(
            ONO,
            Box::new(ValueBacking {
                current: Arc::clone(&current),
                requests,
                defer_reads: false,
            }),
        )],
    )
    .unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    subscribe_to_value(&mut controller, ONO, READING);
    assert_eq!(
        controller.call(2, ONO.get(), (5, 1)).parameters(1),
        restored
    );
    let changed = encode_value(r#"{"ready":true}"#);
    assert_eq!(
        controller
            .call_with(3, ONO.get(), (5, 2), 1, &changed)
            .status,
        6
    );
    let inject = runtime.injection_handle();
    let publish = |value: &[u8]| {
        inject
            .inject_property_changed(ONO, READING, value)
            .unwrap()
            .recv_timeout(WAIT)
            .unwrap()
    };
    assert_eq!(publish(&changed), Err(OcaStatus::InvalidRequest));
    *current.lock().unwrap() = changed.clone();
    assert_eq!(publish(&changed).unwrap().delivered, 1);
    expect_property_notification(&mut controller, ONO, READING, &changed);

    let invalid = encode_value("null null");
    *current.lock().unwrap() = invalid.clone();
    assert_eq!(publish(&invalid), Err(OcaStatus::BadFormat));
    assert_eq!(controller.call(4, ONO.get(), (5, 1)).status, 4);
    assert!(
        hardware.try_recv().is_err(),
        "the controller cannot write a sensor reading"
    );
}

#[test]
fn deferred_float_readings_obey_the_sensor_range() {
    const ONO: ONo = ONo::new(4099);
    const WAIT: Duration = Duration::from_secs(5);
    let valid = 25.0_f32.to_be_bytes();
    let (requests, hardware) = mpsc::channel();
    let runtime = DeviceRuntime::start_with_backings(
        backed_values_spec(),
        vec![(
            ONO,
            Box::new(ValueBacking {
                current: Arc::new(Mutex::new(valid.to_vec())),
                requests,
                defer_reads: true,
            }),
        )],
    )
    .unwrap();
    let mut controller = Controller::connect(runtime.local_addr());
    let completion = runtime.completion_handle();
    let expected: Vec<_> = [25.0_f32, -20.0, 85.0]
        .into_iter()
        .flat_map(f32::to_be_bytes)
        .collect();
    for (handle, value, status, count, data) in [
        (1, valid, OcaStatus::Ok, 3, expected.as_slice()),
        (
            2,
            86.0_f32.to_be_bytes(),
            OcaStatus::ParameterOutOfRange,
            0,
            &[],
        ),
        (
            3,
            f32::NAN.to_be_bytes(),
            OcaStatus::ParameterOutOfRange,
            0,
            &[],
        ),
    ] {
        controller.send_command(handle, ONO.get(), (5, 1), 0, &[]);
        let ValueRequest::Read(ticket) = hardware.recv_timeout(WAIT).unwrap() else {
            panic!("expected deferred sensor read");
        };
        completion
            .complete(ticket, Completion::Value(&value))
            .unwrap()
            .recv_timeout(WAIT)
            .unwrap()
            .unwrap();
        expect_deferred_reply(&mut controller, handle, status, count, data);
    }
}

#[test]
fn yaml_max_len_limits_initial_utf8_bytes() {
    for (class, field, initial, limit) in [
        ("OcaStringSensor", "initial_reading", "é", 2),
        ("OcaJsonSensor", "initial_value", r#""é""#, 4),
        ("OcaJsonActuator", "initial_value", r#""é""#, 4),
    ] {
        let yaml = |max_len| {
            format!(
                "objects:\n  - class: {class}\n    role: Value\n    {field}: '{initial}'\n    max_len: {max_len}\n"
            )
        };
        assert!(DeviceSpec::from_yaml_str(&yaml(limit)).is_ok(), "{class}");
        let error = DeviceSpec::from_yaml_str(&yaml(limit - 1)).unwrap_err();
        assert!(error.to_string().contains("UTF-8 bytes"), "{error}");
    }
}

#[test]
fn backed_sensors_use_utf8_bytes_for_reads_injections_and_limit_changes() {
    const ONO: ONo = ONo::new(4096);
    const VALUE: PropertyId = PropertyId::new(5, 1);
    const MAX_LEN: PropertyId = PropertyId::new(5, 2);
    const WAIT: Duration = Duration::from_secs(5);

    for (class, initial, changed, oversized, limit) in [
        ("OcaStringSensor", "é🎛", "è🎛", "è🎛a", 6_u16),
        ("OcaJsonSensor", r#""é🎛""#, r#""è🎛""#, r#""è🎛a""#, 8),
    ] {
        let mut spec = DeviceSpec::from_yaml_str(&format!(
            "network:\n  bind_address: 127.0.0.1\n  mdns: false\nobjects:\n  - class: {class}\n    role: Value\n    max_len: 20\n"
        ))
        .unwrap();
        spec.network.port = 0;
        let current = Arc::new(Mutex::new(encode_value(initial)));
        let (requests, hardware) = mpsc::channel();
        let runtime = DeviceRuntime::start_with_backings(
            spec,
            vec![(
                ONO,
                Box::new(ValueBacking {
                    current: Arc::clone(&current),
                    requests,
                    defer_reads: false,
                }),
            )],
        )
        .unwrap();
        let injection = runtime.injection_handle();
        let publish = |property, bytes: &[u8]| {
            injection
                .inject_property_changed(ONO, property, bytes)
                .unwrap()
                .recv_timeout(WAIT)
                .unwrap()
        };
        let mut controller = Controller::connect(runtime.local_addr());
        subscribe_to_value(&mut controller, ONO, VALUE);

        let too_small = (limit - 1).to_be_bytes();
        assert_eq!(
            controller
                .call_with(2, ONO.get(), (5, 3), 1, &too_small)
                .status,
            OcaStatus::ParameterOutOfRange.as_u8()
        );
        assert_eq!(
            publish(MAX_LEN, &too_small),
            Err(OcaStatus::ParameterOutOfRange)
        );
        let exact = limit.to_be_bytes();
        publish(MAX_LEN, &exact).unwrap();
        assert_eq!(controller.call(3, ONO.get(), (5, 2)).parameters(1), exact);
        assert_eq!(
            controller.call(4, ONO.get(), (5, 1)).parameters(1),
            encode_value(initial)
        );

        let changed = encode_value(changed);
        *current.lock().unwrap() = changed.clone();
        assert_eq!(publish(VALUE, &changed).unwrap().delivered, 1);
        expect_property_notification(&mut controller, ONO, VALUE, &changed);

        let oversized = encode_value(oversized);
        *current.lock().unwrap() = oversized.clone();
        assert_eq!(
            publish(VALUE, &oversized),
            Err(OcaStatus::ParameterOutOfRange)
        );
        assert_eq!(
            controller.call(5, ONO.get(), (5, 1)).status,
            OcaStatus::ParameterOutOfRange.as_u8()
        );
        assert!(hardware.try_recv().is_err());
    }
}
