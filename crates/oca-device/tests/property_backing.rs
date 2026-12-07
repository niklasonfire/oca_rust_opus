//! A controller exercises backed properties through OCP.1, without a transport.

mod common;

use std::cell::{Cell, RefCell};

use common::{
    commands_pdu, subscription1_params, subscription2_params, Command, Frame, Wire, ROOT_BLOCK,
    SUBSCRIPTION_MANAGER, SWITCH,
};
use oca_classes::manual::subscription::Subscriptions;
use oca_classes::{
    OcaBlock, OcaDeviceManager, OcaDynamics, OcaGain, OcaMute, OcaPanBalance,
    OcaSubscriptionManager, OcaSwitch, OcaTemperatureSensor,
};
use oca_codec::{
    Decode, Encode, OcaActionObjectSearchResult, OcaBlockMember, OcaList, OcaListRef, OcaString,
    SliceWriter, Writer,
};
#[cfg(feature = "alloc")]
use oca_core::ObjectTree;
use oca_core::{
    BackingResult, BackingValueCache, Completion, CompletionError, CompletionTicket, MethodError,
    Node, OcaObject, PendingProperty, PropertyBacking, Role, MAX_PENDING_COMMANDS, PROPERTY_ROLE,
};
use oca_device::{
    Device, DeviceBuffers, Disposition, KeepAliveConfig, Millis, Session, SubscriptionRegistry,
    RECOMMENDED_DEVICE_BUFFER,
};
use oca_types::{ONo, OcaStatus, PropertyId};

const POSITION: PropertyId = PropertyId::new(4, 1);
const GET_POSITION: (u16, u16) = (4, 1);
const SET_POSITION: (u16, u16) = (4, 2);
const LOCAL_SWITCH: ONo = ONo::new(4097);
const DYNAMICS: ONo = ONo::new(4098);
const TEMPERATURE: ONo = ONo::new(4099);
const GAIN: ONo = ONo::new(4100);
const MUTE: ONo = ONo::new(4101);
const PAN_BALANCE: ONo = ONo::new(4102);
const OUTER: ONo = ONo::new(4103);
const INNER: ONo = ONo::new(4104);
const PAN_MIN: f32 = -0.75;
const PAN_MAX: f32 = 0.5;

struct SwitchBacking {
    position: u16,
    effective: Result<u16, MethodError>,
    read_error: Option<MethodError>,
}

impl Default for SwitchBacking {
    fn default() -> Self {
        Self {
            position: 3,
            effective: Ok(2),
            read_error: None,
        }
    }
}

impl PropertyBacking for SwitchBacking {
    fn backs(&self, _: ONo, property: PropertyId) -> bool {
        property == POSITION || property == PROPERTY_ROLE
    }

    fn read(
        &self,
        ono: ONo,
        property: PropertyId,
        out: &mut dyn Writer,
    ) -> Result<(), MethodError> {
        assert_eq!((ono, property), (SWITCH, POSITION));
        if let Some(error) = self.read_error {
            return Err(error);
        }
        out.write_u16(self.position).map_err(MethodError::from)
    }

    fn write(&mut self, ono: ONo, property: PropertyId, value: &[u8]) -> Result<(), MethodError> {
        assert_eq!((ono, property), (SWITCH, POSITION));
        assert_eq!(value, &[0, 4]);
        self.position = self.effective?;
        Ok(())
    }
}

fn with_backing<R>(
    ono: ONo,
    backing: &mut dyn PropertyBacking,
    body: impl FnOnce(&mut Device<'_>) -> R,
) -> R {
    with_backing_capacity(ono, backing, None, body)
}

fn with_backing_capacity<R>(
    ono: ONo,
    backing: &mut dyn PropertyBacking,
    pending_capacity: Option<usize>,
    body: impl FnOnce(&mut Device<'_>) -> R,
) -> R {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    let mut outer = OcaBlock::new(OUTER, Role::new("Outer"), ROOT_BLOCK, true);
    let mut inner = OcaBlock::new(INNER, Role::new("Inner"), OUTER, true);
    let mut switch = OcaSwitch::new(SWITCH, Role::new("Switch"), INNER, true);
    switch.position_max = 4;
    for _ in 1..4 {
        switch
            .position_names
            .push(oca_classes::storage::Text::EMPTY)
            .unwrap();
    }
    let mut local_switch =
        OcaSwitch::new(LOCAL_SWITCH, Role::new("Local Switch"), ROOT_BLOCK, true);
    local_switch.position_max = 2;
    local_switch
        .position_names
        .push(oca_classes::storage::Text::EMPTY)
        .unwrap();
    let mut dynamics = OcaDynamics::new(DYNAMICS, Role::new("Dynamics"), ROOT_BLOCK, true);
    let mut temperature =
        OcaTemperatureSensor::new(TEMPERATURE, Role::new("Temperature"), ROOT_BLOCK, true);

    let mut gain = OcaGain::new(GAIN, Role::new("Gain"), INNER, true);
    gain.gain_min = -24.0;
    gain.gain_max = 6.0;

    let mut mute = OcaMute::new(MUTE, Role::new("Mute"), ROOT_BLOCK, true);
    let mut pan_balance = OcaPanBalance::new(PAN_BALANCE, Role::new("Pan"), ROOT_BLOCK, true);
    pan_balance.position_min = PAN_MIN;
    pan_balance.position_max = PAN_MAX;

    let mut objects: [&mut dyn OcaObject; 12] = [
        &mut manager,
        &mut subscriptions,
        &mut root,
        &mut outer,
        &mut inner,
        &mut switch,
        &mut local_switch,
        &mut dynamics,
        &mut temperature,
        &mut gain,
        &mut mute,
        &mut pan_balance,
    ];
    let mut nodes = [Node::UNSET; 12];
    let mut storage = [0; RECOMMENDED_DEVICE_BUFFER];
    let buffers = DeviceBuffers::split(&mut storage).unwrap();
    let mut backings: [(ONo, &mut dyn PropertyBacking); 1] = [(ono, &mut *backing)];
    let mut baseline_cache = BackingValueCache::new();
    #[cfg(feature = "alloc")]
    let mut device = match pending_capacity {
        Some(capacity) => {
            let tree = ObjectTree::build_with_pending_capacity(&mut nodes, &mut objects, capacity)
                .unwrap();
            Device::from_tree(tree, &registry, buffers)
        }
        None => Device::build(&mut nodes, &mut objects, &registry, buffers),
    }
    .unwrap();
    #[cfg(not(feature = "alloc"))]
    let mut device = {
        assert!(pending_capacity.is_none());
        Device::build(&mut nodes, &mut objects, &registry, buffers).unwrap()
    };
    device
        .tree_mut()
        .set_backings_with_cache(&mut backings, &mut baseline_cache);
    body(&mut device)
}

fn exchange(device: &mut Device<'_>, commands: &[Command]) -> Vec<Frame> {
    let mut buffer = [0; 512];
    let mut session = open_session(device, &mut buffer);
    feed(device, &mut session, commands)
}

fn open_session<'a>(device: &mut Device<'_>, buffer: &'a mut [u8]) -> Session<'a> {
    Session::new(
        device.open_session(),
        buffer,
        KeepAliveConfig::DEFAULT,
        Millis::ZERO,
    )
}

fn feed(device: &mut Device<'_>, session: &mut Session<'_>, commands: &[Command]) -> Vec<Frame> {
    let mut wire = Wire::default();
    assert_eq!(
        device.feed(session, &commands_pdu(commands), Millis::ZERO, &mut wire),
        Disposition::Open
    );
    wire.frames()
}

#[test]
fn out_of_range_switch_positions_never_reach_the_backing_or_notify() {
    // This backing only accepts a write of 4 and will fail the test on any other write.
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let frames = exchange(
            device,
            &[
                subscribe_to(SWITCH),
                Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 0]),
                Command::rrq(3, SWITCH, SET_POSITION).with_params(1, vec![0, 5]),
                Command::rrq(4, SWITCH, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 4);
        for (frame, handle) in frames[1..3].iter().zip([2, 3]) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::ParameterOutOfRange, 0, &[][..])
            );
        }
        assert_eq!(
            frames[3].expect_response(),
            (4, OcaStatus::Ok, 3, &[0, 3, 0, 1, 0, 4][..])
        );
    });
}

#[test]
fn get_uses_the_backing_for_the_value_and_the_object_for_bounds_and_role() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SWITCH, GET_POSITION),
                Command::rrq(2, SWITCH, (1, 5)), // GetRole
                Command::rrq(3, SWITCH, (4, 5)), // GetPositionNames
            ],
        );
        assert_eq!(frames.len(), 3);
        assert_eq!(
            frames[0].expect_response(),
            (1, OcaStatus::Ok, 3, &[0, 3, 0, 1, 0, 4][..])
        );
        assert_eq!(
            frames[1].expect_response(),
            (2, OcaStatus::Ok, 1, b"\0\x06Switch".as_slice())
        );
        assert_eq!(
            frames[2].expect_response(),
            (3, OcaStatus::Ok, 1, &[0, 4, 0, 0, 0, 0, 0, 0, 0, 0][..])
        );
    });
}

#[test]
fn successful_set_notifies_and_reads_back_the_effective_value_without_storing_it() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 8))
                    .with_params(3, subscription2_params(SWITCH, (1, 1))),
                Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 4]),
                Command::rrq(3, SWITCH, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[1],
            Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: SWITCH,
                event: (1, 1),
                data: vec![0, 4, 0, 1, 0, 2, 1],
            }
        );
        assert_eq!(frames[2].expect_response(), (2, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[3].expect_response(),
            (3, OcaStatus::Ok, 3, &[0, 2, 0, 1, 0, 4][..])
        );

        device.tree_mut().set_backings(&mut []);
        let frames = exchange(device, &[Command::rrq(4, SWITCH, GET_POSITION)]);
        assert_eq!(
            frames[0].expect_response(),
            (4, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 4][..])
        );
    });
}

#[test]
fn rejected_set_returns_the_backings_status_without_a_notification() {
    let mut backing = SwitchBacking {
        effective: Err(MethodError::INVALID_REQUEST),
        ..SwitchBacking::default()
    };
    with_backing(SWITCH, &mut backing, |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 8))
                    .with_params(3, subscription2_params(SWITCH, (1, 1))),
                Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 4]),
                Command::rrq(3, SWITCH, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[1].expect_response(),
            (2, OcaStatus::InvalidRequest, 0, &[][..])
        );
        assert_eq!(
            frames[2].expect_response(),
            (3, OcaStatus::Ok, 3, &[0, 3, 0, 1, 0, 4][..])
        );
    });
}

#[test]
fn generic_property_reads_use_the_same_source_as_the_getters() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let mut bytes = [0; 16];
        let mut out = SliceWriter::new(&mut bytes);
        device
            .tree()
            .read_property(SWITCH, POSITION, &mut out)
            .unwrap();
        assert_eq!(out.written(), &[0, 3]);

        let mut out = SliceWriter::new(&mut bytes);
        device
            .tree()
            .read_property(SWITCH, PROPERTY_ROLE, &mut out)
            .unwrap();
        assert_eq!(out.written(), b"\0\x06Switch");
    });
}

#[test]
fn a_backed_collection_can_exceed_local_storage_capacity() {
    const POSITION_NAMES: PropertyId = PropertyId::new(4, 2);

    struct PositionNamesBacking<'a>(&'a [u8]);
    impl PropertyBacking for PositionNamesBacking<'_> {
        fn backs(&self, _: ONo, property: PropertyId) -> bool {
            property == POSITION_NAMES
        }

        fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
            out.write_bytes(self.0).map_err(MethodError::from)
        }

        fn write(
            &mut self,
            ono: ONo,
            property: PropertyId,
            value: &[u8],
        ) -> Result<(), MethodError> {
            assert_eq!((ono, property, value), (SWITCH, POSITION_NAMES, self.0));
            Ok(())
        }
    }

    let names = [b"\x00\x11".as_slice(), &[0; 34]].concat(); // 17 empty OcaStrings
    with_backing(SWITCH, &mut PositionNamesBacking(&names), |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SWITCH, (4, 6)).with_params(1, names.clone()), // SetPositionNames
                Command::rrq(2, SWITCH, (4, 5)),                               // GetPositionNames
            ],
        );
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[1].expect_response(),
            (2, OcaStatus::Ok, 1, names.as_slice())
        );
    });
}

#[test]
fn an_unbacked_object_of_the_same_class_still_stores_and_notifies() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 8))
                    .with_params(3, subscription2_params(LOCAL_SWITCH, (1, 1))),
                Command::rrq(2, LOCAL_SWITCH, SET_POSITION).with_params(1, vec![0, 2]),
                Command::rrq(3, LOCAL_SWITCH, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[1],
            Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: LOCAL_SWITCH,
                event: (1, 1),
                data: vec![0, 4, 0, 1, 0, 2, 1],
            }
        );
        assert_eq!(frames[2].expect_response(), (2, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[3].expect_response(),
            (3, OcaStatus::Ok, 3, &[0, 2, 0, 1, 0, 2][..])
        );
    });
}

#[test]
fn malformed_backed_set_never_reaches_the_backing() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SWITCH, SET_POSITION).with_params(1, vec![0]),
                Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 4, 0]),
                Command::rrq(3, SWITCH, SET_POSITION).with_params(2, vec![0, 4]),
                Command::rrq(4, SWITCH, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 4);
        for (frame, handle) in frames.iter().zip(1..=3) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::ParameterError, 0, &[][..])
            );
        }
        assert_eq!(
            frames[3].expect_response(),
            (4, OcaStatus::Ok, 3, &[0, 3, 0, 1, 0, 4][..])
        );
    });
}

#[test]
fn readback_error_preserves_set_status_and_suppresses_the_notification() {
    let mut backing = SwitchBacking {
        read_error: Some(MethodError::DEVICE_ERROR),
        ..SwitchBacking::default()
    };
    with_backing(SWITCH, &mut backing, |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 8))
                    .with_params(3, subscription2_params(SWITCH, (1, 1))),
                Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 4]),
                Command::rrq(3, SWITCH, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(frames[1].expect_response(), (2, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[2].expect_response(),
            (3, OcaStatus::DeviceError, 0, &[][..])
        );
    });
}

struct FloatBacking {
    key: (ONo, PropertyId),
    current: f32,
    accepted_write: Option<(f32, f32)>,
}

impl PropertyBacking for FloatBacking {
    fn backs(&self, ono: ONo, property: PropertyId) -> bool {
        self.key == (ono, property)
    }

    fn read(
        &self,
        ono: ONo,
        property: PropertyId,
        out: &mut dyn Writer,
    ) -> Result<(), MethodError> {
        assert_eq!(self.key, (ono, property));
        out.write_f32(self.current).map_err(MethodError::from)
    }

    fn write(&mut self, ono: ONo, property: PropertyId, value: &[u8]) -> Result<(), MethodError> {
        assert_eq!(self.key, (ono, property));
        let (requested, effective) = self.accepted_write.expect("read-only property");
        assert_eq!(value, requested.to_be_bytes());
        self.current = effective;
        Ok(())
    }
}

#[test]
fn dynamics_set_routes_by_property_id_and_keeps_its_ratio_bounds() {
    let mut backing = FloatBacking {
        key: (DYNAMICS, PropertyId::new(4, 4)),
        current: 2.0,
        accepted_write: Some((12.0, 10.0)),
    };
    with_backing(DYNAMICS, &mut backing, |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, DYNAMICS, (4, 6)).with_params(1, 12.0_f32.to_be_bytes().to_vec()),
                Command::rrq(2, DYNAMICS, (4, 5)),
            ],
        );
        let ratio = [10.0_f32, 1.0, 100.0].map(f32::to_be_bytes).concat();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[1].expect_response(),
            (2, OcaStatus::Ok, 3, ratio.as_slice())
        );
    });
}

#[test]
fn a_read_only_sensor_also_uses_the_backing() {
    let mut backing = FloatBacking {
        key: (TEMPERATURE, PropertyId::new(4, 1)),
        current: 23.5,
        accepted_write: None,
    };
    with_backing(TEMPERATURE, &mut backing, |device| {
        let frames = exchange(device, &[Command::rrq(1, TEMPERATURE, (4, 1))]);
        let reading = [23.5_f32, -50.0, 150.0].map(f32::to_be_bytes).concat();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].expect_response(),
            (1, OcaStatus::Ok, 3, reading.as_slice())
        );
    });
}

#[test]
fn backed_gain_validates_object_bounds_and_reports_the_effective_value() {
    // The backing accepts only the legal request, and returns a different effective value.
    let mut backing = FloatBacking {
        key: (GAIN, PropertyId::new(4, 1)),
        current: 1.0,
        accepted_write: Some((6.0, 5.0)),
    };
    with_backing(GAIN, &mut backing, |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 8))
                    .with_params(3, subscription2_params(GAIN, (1, 1))),
                Command::rrq(2, GAIN, (4, 2)).with_params(1, (-25.0_f32).to_be_bytes().to_vec()),
                Command::rrq(3, GAIN, (4, 2)).with_params(1, 7.0_f32.to_be_bytes().to_vec()),
                Command::rrq(4, GAIN, (4, 1)),
                Command::rrq(5, GAIN, (4, 2)).with_params(1, 6.0_f32.to_be_bytes().to_vec()),
                Command::rrq(6, GAIN, (4, 1)),
            ],
        );
        let before = [1.0_f32, -24.0, 6.0].map(f32::to_be_bytes).concat();
        let after = [5.0_f32, -24.0, 6.0].map(f32::to_be_bytes).concat();
        assert_eq!(frames.len(), 7);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        for (frame, handle) in frames[1..3].iter().zip(2..=3) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::ParameterOutOfRange, 0, &[][..])
            );
        }
        assert_eq!(
            frames[3].expect_response(),
            (4, OcaStatus::Ok, 3, before.as_slice())
        );
        assert_eq!(
            frames[4],
            Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: GAIN,
                event: (1, 1),
                data: vec![0, 4, 0, 1, 0x40, 0xa0, 0, 0, 1],
            }
        );
        assert_eq!(frames[5].expect_response(), (5, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[6].expect_response(),
            (6, OcaStatus::Ok, 3, after.as_slice())
        );
    });
}

struct MuteBacking(u8);

impl PropertyBacking for MuteBacking {
    fn backs(&self, ono: ONo, property: PropertyId) -> bool {
        (ono, property) == (MUTE, PropertyId::new(4, 1))
    }

    fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        out.write_u8(self.0).map_err(MethodError::from)
    }

    fn write(&mut self, _: ONo, _: PropertyId, value: &[u8]) -> Result<(), MethodError> {
        assert_eq!(value, &[1]);
        self.0 = 1;
        Ok(())
    }
}

#[test]
fn backed_mute_validates_state_before_writing_and_notifies_on_success() {
    with_backing(MUTE, &mut MuteBacking(2), |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 8))
                    .with_params(3, subscription2_params(MUTE, (1, 1))),
                Command::rrq(2, MUTE, (4, 2)).with_params(1, vec![3]),
                Command::rrq(3, MUTE, (4, 1)),
                Command::rrq(4, MUTE, (4, 2)).with_params(1, vec![1]),
                Command::rrq(5, MUTE, (4, 1)),
            ],
        );
        assert_eq!(frames.len(), 6);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[1].expect_response(),
            (2, OcaStatus::BadFormat, 0, &[][..])
        );
        assert_eq!(frames[2].expect_response(), (3, OcaStatus::Ok, 1, &[2][..]));
        assert_eq!(
            frames[3],
            Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: MUTE,
                event: (1, 1),
                data: vec![0, 4, 0, 1, 1, 1],
            }
        );
        assert_eq!(frames[4].expect_response(), (4, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(frames[5].expect_response(), (5, OcaStatus::Ok, 1, &[1][..]));
    });
}

#[derive(Default)]
struct Hardware {
    current: Cell<Option<u16>>,
    tickets: RefCell<Vec<CompletionTicket>>,
}

impl Hardware {
    fn take_ticket(&self) -> CompletionTicket {
        self.tickets.borrow_mut().pop().unwrap()
    }
}

struct DeferredSwitch<'a>(&'a Hardware);

impl PropertyBacking for DeferredSwitch<'_> {
    fn backs(&self, ono: ONo, property: PropertyId) -> bool {
        (ono, property) == (SWITCH, POSITION)
    }

    fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        let current = self.0.current.get().ok_or(MethodError::DEVICE_ERROR)?;
        out.write_u16(current)?;
        Ok(())
    }

    fn read_command(
        &self,
        _: ONo,
        _: PropertyId,
        _: &mut dyn Writer,
    ) -> Result<BackingResult, MethodError> {
        Ok(BackingResult::Pending)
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
        property: PropertyId,
        operation: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        assert_eq!((ono, property), (SWITCH, POSITION));
        if let PendingProperty::Set(bytes) = operation {
            assert_eq!(bytes, [0, 4]);
        }
        self.0.tickets.borrow_mut().push(ticket);
        Ok(())
    }
}

fn subscribe_to(ono: ONo) -> Command {
    Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 8)).with_params(3, subscription2_params(ono, (1, 1)))
}

fn set_position(handle: u32) -> Command {
    Command::rrq(handle, SWITCH, SET_POSITION).with_params(1, vec![0, 4])
}

#[test]
fn pending_get_emits_the_original_handle_and_value_with_object_bounds() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        assert!(exchange(device, &[Command::rrq(51, SWITCH, GET_POSITION)]).is_empty());

        let mut wire = Wire::default();
        device
            .complete(
                hardware.take_ticket(),
                Completion::Value(&[0, 3]),
                &mut wire,
            )
            .unwrap();
        let frames = wire.frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].expect_response(),
            (51, OcaStatus::Ok, 3, &[0, 3, 0, 1, 0, 4][..])
        );
    });
}

#[test]
fn pending_set_emits_the_original_handle_and_notifies_with_the_effective_value() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        let subscriber_frames = exchange(device, &[subscribe_to(SWITCH)]);
        assert_eq!(subscriber_frames[0].expect_response().1, OcaStatus::Ok);
        assert!(exchange(device, &[set_position(52)]).is_empty());

        hardware.current.set(Some(2));
        let mut wire = Wire::default();
        device
            .complete(
                hardware.take_ticket(),
                Completion::Status(OcaStatus::Ok),
                &mut wire,
            )
            .unwrap();
        assert_eq!(
            wire.frames(),
            [
                Frame::Notification2 {
                    session: oca_core::SessionId::new(1),
                    emitter: SWITCH,
                    event: (1, 1),
                    data: vec![0, 4, 0, 1, 0, 2, 1],
                },
                Frame::Response {
                    session: oca_core::SessionId::new(2),
                    handle: 52,
                    status: OcaStatus::Ok,
                    count: 0,
                    parameters: vec![],
                },
            ]
        );
    });
}

#[test]
fn deferred_set_readback_failure_preserves_success_and_invalidates_the_baseline() {
    let hardware = Hardware::default();
    hardware.current.set(Some(3));
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        assert!(exchange(device, &[set_position(64)]).is_empty());

        hardware.current.set(None);
        let mut wire = Wire::default();
        device
            .complete(
                hardware.take_ticket(),
                Completion::Status(OcaStatus::Ok),
                &mut wire,
            )
            .unwrap();
        let frames = wire.frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].expect_response(), (64, OcaStatus::Ok, 0, &[][..]));

        wire.take();
        hardware.current.set(Some(3));
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 3], &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: SWITCH,
                event: (1, 1),
                data: vec![0, 4, 0, 1, 0, 3, 1],
            }]
        );
    });
}

#[test]
fn pending_get_and_set_errors_return_status_only_and_do_not_notify() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        assert_eq!(
            feed(device, &mut session, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );

        for (command, status) in [
            (
                Command::rrq(53, SWITCH, GET_POSITION),
                OcaStatus::ProcessingFailed,
            ),
            (set_position(54), OcaStatus::InvalidRequest),
        ] {
            let handle = command.handle;
            assert!(feed(device, &mut session, &[command]).is_empty());
            let mut wire = Wire::default();
            device
                .complete(
                    hardware.take_ticket(),
                    Completion::Status(status),
                    &mut wire,
                )
                .unwrap();
            let frames = wire.frames();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].expect_response(), (handle, status, 0, &[][..]));
        }
    });
}

#[test]
fn pending_command_leaves_its_session_and_other_sessions_free_to_dispatch() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        let frames = feed(
            device,
            &mut session,
            &[
                Command::rrq(55, SWITCH, GET_POSITION),
                Command::rrq(56, LOCAL_SWITCH, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].expect_response(),
            (56, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 2][..])
        );

        let frames = exchange(device, &[Command::rrq(57, LOCAL_SWITCH, (1, 5))]);
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].expect_response(),
            (57, OcaStatus::Ok, 1, b"\0\x0cLocal Switch".as_slice())
        );
        assert_eq!(hardware.tickets.borrow().len(), 1);
        device.close_session(session.id());
    });
}

#[test]
fn pending_commands_can_complete_in_reverse_order() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        assert!(exchange(
            device,
            &[
                Command::rrq(58, SWITCH, GET_POSITION),
                Command::rrq(59, SWITCH, GET_POSITION),
            ]
        )
        .is_empty());

        let mut wire = Wire::default();
        for value in [4, 2] {
            device
                .complete(
                    hardware.take_ticket(),
                    Completion::Value(&[0, value]),
                    &mut wire,
                )
                .unwrap();
        }
        let frames = wire.frames();
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[0].expect_response(),
            (59, OcaStatus::Ok, 3, &[0, 4, 0, 1, 0, 4][..])
        );
        assert_eq!(
            frames[1].expect_response(),
            (58, OcaStatus::Ok, 3, &[0, 2, 0, 1, 0, 4][..])
        );
    });
}

#[test]
fn a_full_pending_table_returns_busy_without_starting_external_work() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        let commands = (0..=MAX_PENDING_COMMANDS as u32)
            .map(|handle| Command::rrq(handle, SWITCH, GET_POSITION))
            .collect::<Vec<_>>();
        let frames = exchange(device, &commands);
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].expect_response(),
            (MAX_PENDING_COMMANDS as u32, OcaStatus::Busy, 0, &[][..])
        );
        assert_eq!(hardware.tickets.borrow().len(), MAX_PENDING_COMMANDS);
    });
}

#[cfg(feature = "alloc")]
#[test]
fn default_pending_capacity_with_alloc_returns_busy_on_seventeenth_get() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        let mut first_buffer = [0; 512];
        let mut second_buffer = [0; 512];
        let mut first = open_session(device, &mut first_buffer);
        let mut second = open_session(device, &mut second_buffer);
        let commands = (1..=16)
            .map(|handle| Command::rrq(handle, SWITCH, GET_POSITION))
            .collect::<Vec<_>>();
        assert!(feed(device, &mut first, &commands).is_empty());
        let frames = feed(
            device,
            &mut second,
            &[Command::rrq(17, SWITCH, GET_POSITION)],
        );
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].expect_response(),
            (17, OcaStatus::Busy, 0, &[][..])
        );
        assert_eq!(hardware.tickets.borrow().len(), 16);
    });
}

#[cfg(feature = "alloc")]
#[test]
fn configured_pending_capacity_admits_and_routes_gets_across_sessions() {
    let hardware = Hardware::default();
    with_backing_capacity(SWITCH, &mut DeferredSwitch(&hardware), Some(32), |device| {
        let mut buffers = [[0; 512]; 4];
        let mut sessions = buffers
            .each_mut()
            .map(|buffer| open_session(device, buffer));
        let mut expected = Vec::new();
        for (index, session) in (0u32..).zip(&mut sessions) {
            let commands = (index * 8..index * 8 + 8)
                .map(|handle| Command::rrq(handle, SWITCH, GET_POSITION))
                .collect::<Vec<_>>();
            assert!(feed(device, session, &commands).is_empty());
            expected.extend(commands.iter().map(|command| Frame::Response {
                session: session.id(),
                handle: command.handle,
                status: OcaStatus::Ok,
                count: 3,
                parameters: vec![0, 3, 0, 1, 0, 4],
            }));
        }

        let too_many = Command::rrq(32, SWITCH, GET_POSITION);
        assert_eq!(
            feed(device, &mut sessions[0], &[too_many])[0].expect_response(),
            (32, OcaStatus::Busy, 0, &[][..])
        );
        let mut wire = Wire::default();
        for _ in &expected {
            device
                .complete(
                    hardware.take_ticket(),
                    Completion::Value(&[0, 3]),
                    &mut wire,
                )
                .unwrap();
        }
        let by_handle = |frame: &Frame| frame.expect_response().0;
        let mut responses = wire.frames();
        responses.sort_unstable_by_key(by_handle);
        expected.sort_unstable_by_key(by_handle);
        assert_eq!(responses, expected);
        assert!(hardware.tickets.borrow().is_empty());

        let commands = (100..116)
            .map(|handle| Command::rrq(handle, SWITCH, GET_POSITION))
            .collect::<Vec<_>>();
        assert!(feed(device, &mut sessions[0], &commands).is_empty());
        assert!(feed(device, &mut sessions[1], &commands).is_empty());
        let stale = hardware.take_ticket();
        device.close_session(sessions[1].id());
        assert!(feed(device, &mut sessions[2], &commands).is_empty());
        let full_again = Command::rrq(116, SWITCH, GET_POSITION);
        assert_eq!(
            feed(device, &mut sessions[2], &[full_again])[0].expect_response(),
            (116, OcaStatus::Busy, 0, &[][..])
        );
        wire.take();
        assert_eq!(
            device.complete(stale, Completion::Value(&[0, 4]), &mut wire),
            Err(CompletionError)
        );
        assert!(wire.is_empty());
    });
}

#[cfg(feature = "alloc")]
#[test]
fn configured_pending_capacity_of_zero_keeps_synchronous_commands_available() {
    let hardware = Hardware::default();
    with_backing_capacity(SWITCH, &mut DeferredSwitch(&hardware), Some(0), |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SWITCH, GET_POSITION),
                Command::rrq(2, LOCAL_SWITCH, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[0].expect_response(),
            (1, OcaStatus::Busy, 0, &[][..])
        );
        assert_eq!(
            frames[1].expect_response(),
            (2, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 2][..])
        );
        assert!(hardware.tickets.borrow().is_empty());
    });
}

#[cfg(feature = "alloc")]
#[test]
fn configured_pending_capacity_rejects_an_oversized_request_at_construction() {
    let mut root = OcaBlock::root_block();
    let mut objects: [&mut dyn OcaObject; 1] = [&mut root];
    let mut nodes = [Node::UNSET; 1];
    let error =
        ObjectTree::build_with_pending_capacity(&mut nodes, &mut objects, usize::MAX).unwrap_err();
    assert_eq!(
        error,
        oca_core::TreeError::PendingCapacity {
            requested: usize::MAX
        }
    );
}

#[test]
fn closing_a_session_frees_its_slots_and_late_tickets_cannot_complete_reused_slots() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        assert!(feed(
            device,
            &mut session,
            &[Command::rrq(60, SWITCH, GET_POSITION)]
        )
        .is_empty());
        let stale = hardware.take_ticket();

        let other_commands = (1..MAX_PENDING_COMMANDS as u32)
            .map(|handle| Command::rrq(handle, SWITCH, GET_POSITION))
            .collect::<Vec<_>>();
        assert!(exchange(device, &other_commands).is_empty());
        device.close_session(session.id());

        assert!(exchange(device, &[Command::rrq(61, SWITCH, GET_POSITION)]).is_empty());
        let replacement = hardware.take_ticket();
        let mut wire = Wire::default();
        assert_eq!(
            device.complete(stale, Completion::Value(&[0, 4]), &mut wire),
            Err(CompletionError),
        );
        assert!(wire.is_empty());

        device
            .complete(replacement, Completion::Value(&[0, 2]), &mut wire)
            .unwrap();
        device
            .complete(
                hardware.take_ticket(),
                Completion::Value(&[0, 3]),
                &mut wire,
            )
            .unwrap();
        let frames = wire.frames();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].expect_response().0, 61);
        assert_eq!(
            frames[1].expect_response().0,
            MAX_PENDING_COMMANDS as u32 - 1
        );
    });
}

#[test]
fn a_late_set_for_a_closed_session_emits_nothing_even_if_subscribers_remain() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        assert!(feed(device, &mut session, &[set_position(62)]).is_empty());

        device.close_session(session.id());
        let mut wire = Wire::default();
        assert_eq!(
            device.complete(
                hardware.take_ticket(),
                Completion::Status(OcaStatus::Ok),
                &mut wire
            ),
            Err(CompletionError),
        );
        assert!(wire.is_empty());
    });
}

#[test]
fn a_deferred_set_without_response_requested_still_notifies() {
    let hardware = Hardware::default();
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        assert!(exchange(device, &[set_position(63).no_response()]).is_empty());
        hardware.current.set(Some(2));

        let mut wire = Wire::default();
        device
            .complete(
                hardware.take_ticket(),
                Completion::Status(OcaStatus::Ok),
                &mut wire,
            )
            .unwrap();
        assert!(matches!(
            wire.frames().as_slice(),
            [Frame::Notification2 { .. }]
        ));
    });
}

#[test]
fn a_backed_set_locked_by_another_session_never_reaches_the_backing() {
    // The test backing asserts if called with this request.
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        assert_eq!(
            exchange(device, &[Command::rrq(1, SWITCH, (1, 6))])[0]
                .expect_response()
                .1,
            OcaStatus::Ok,
        );
        let frames = exchange(
            device,
            &[Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 2])],
        );
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].expect_response(),
            (2, OcaStatus::Locked, 0, &[][..])
        );
    });
}

#[test]
fn an_unselected_property_on_a_backed_object_stores_locally_and_notifies() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let names = b"\0\x03\0\x01A\0\x01B\0\x01C";
        let frames = exchange(
            device,
            &[
                Command::rrq(1, SUBSCRIPTION_MANAGER, (3, 8))
                    .with_params(3, subscription2_params(SWITCH, (1, 1))),
                Command::rrq(2, SWITCH, (4, 6)).with_params(1, names.to_vec()),
                Command::rrq(3, SWITCH, (4, 5)),
            ],
        );
        assert_eq!(frames.len(), 4);
        assert_eq!(
            frames[1],
            Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: SWITCH,
                event: (1, 1),
                data: [b"\0\x04\0\x02".as_slice(), names, &[1]].concat(),
            }
        );
        assert_eq!(frames[2].expect_response(), (2, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[3].expect_response(),
            (3, OcaStatus::Ok, 1, names.as_slice())
        );
    });
}

#[test]
fn injection_notifies_ev2_and_classic_sessions_with_the_setter_payload() {
    common::with_device(|device| {
        let (mut ev2_buffer, mut classic_buffer) = ([0; 512], [0; 512]);
        let mut ev2 = open_session(device, &mut ev2_buffer);
        let mut classic = open_session(device, &mut classic_buffer);
        assert_eq!(
            feed(device, &mut ev2, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let classic_subscribe = Command::rrq(2, SUBSCRIPTION_MANAGER, (3, 1)).with_params(
            5,
            subscription1_params(SWITCH, (1, 1), (1055, 1, 1), &[0xc0, 0xde]),
        );
        assert_eq!(
            feed(device, &mut classic, &[classic_subscribe])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );

        let mut wire = Wire::default();
        let counts = device
            .inject_property_changed(SWITCH, POSITION, &[0, 2], &mut wire)
            .unwrap();
        assert_eq!((counts.delivered, counts.dropped), (2, 0));
        assert_eq!(
            wire.frames(),
            [
                Frame::Notification2 {
                    session: ev2.id(),
                    emitter: SWITCH,
                    event: (1, 1),
                    data: vec![0, 4, 0, 1, 0, 2, 1],
                },
                Frame::Notification1 {
                    session: classic.id(),
                    target: ONo::new(1055),
                    context: vec![0xc0, 0xde],
                    emitter: SWITCH,
                    data: vec![0, 4, 0, 1, 0, 2, 1],
                },
            ]
        );
    });
}

struct LiveSwitch<'a>(&'a Cell<u16>);

impl PropertyBacking for LiveSwitch<'_> {
    fn backs(&self, _: ONo, property: PropertyId) -> bool {
        property == POSITION
    }

    fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        out.write_u16(self.0.get())?;
        Ok(())
    }
}

#[test]
fn backed_injection_publishes_the_external_value_and_get_reads_it() {
    let current = Cell::new(3);
    with_backing(SWITCH, &mut LiveSwitch(&current), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        // The new backing value happens to equal the unused local field.
        current.set(1);
        let mut wire = Wire::default();
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 1], &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: SWITCH,
                event: (1, 1),
                data: vec![0, 4, 0, 1, 0, 1, 1],
            }]
        );
        let get = exchange(device, &[Command::rrq(2, SWITCH, GET_POSITION)]);
        assert_eq!(
            get[0].expect_response(),
            (2, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 4][..])
        );
    });
}

#[test]
fn injecting_the_backed_setters_effective_value_sends_nothing() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        assert!(exchange(device, &[set_position(3)]).iter().any(|frame| {
            matches!(frame, Frame::Notification2 { data, .. } if data == &[0, 4, 0, 1, 0, 2, 1])
        }));

        let mut wire = Wire::default();
        assert_eq!(
            device
                .inject_property_changed(SWITCH, POSITION, &[0, 2], &mut wire)
                .unwrap(),
            Default::default()
        );
        assert!(wire.is_empty());
    });
}

#[test]
fn inject_changes_an_unsubscribed_object_without_sending_a_pdu() {
    common::with_device(|device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        assert_eq!(
            feed(
                device,
                &mut session,
                &[Command::rrq(1, SWITCH, GET_POSITION)]
            )[0]
            .expect_response()
            .3,
            [0, 1, 0, 1, 0, 4]
        );
        let mut wire = Wire::default();
        assert_eq!(
            device
                .inject_property_changed(SWITCH, POSITION, &[0, 2], &mut wire)
                .unwrap(),
            Default::default()
        );
        assert!(wire.is_empty());
    });
}

#[test]
fn unbacked_get_returns_the_injected_value_and_original_bounds() {
    common::with_device(|device| {
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 4], &mut Wire::default())
            .unwrap();
        let get = exchange(device, &[Command::rrq(2, SWITCH, GET_POSITION)]);
        assert_eq!(
            get[0].expect_response(),
            (2, OcaStatus::Ok, 3, &[0, 4, 0, 1, 0, 4][..])
        );
    });
}

#[test]
fn injecting_the_held_unbacked_value_sends_nothing() {
    common::with_device(|device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 1], &mut wire)
            .unwrap();
        assert!(wire.is_empty());
    });
}

#[test]
fn injecting_the_held_backing_value_sends_nothing_before_and_after_a_change() {
    let current = Cell::new(3);
    with_backing(SWITCH, &mut LiveSwitch(&current), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );

        let mut wire = Wire::default();
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 3], &mut wire)
            .unwrap();
        assert!(wire.is_empty());

        current.set(4);
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 4], &mut wire)
            .unwrap();
        assert_eq!(wire.take().len(), 1);
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 4], &mut wire)
            .unwrap();
        assert!(wire.is_empty());
    });
}

#[test]
fn malformed_injections_are_rejected_without_writing_or_notifying() {
    common::with_device(|device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        for bytes in [&[0][..], &[0, 2, 0]] {
            assert_eq!(
                device.inject_property_changed(SWITCH, POSITION, bytes, &mut wire),
                Err(OcaStatus::ParameterError)
            );
        }
        let get = exchange(device, &[Command::rrq(2, SWITCH, GET_POSITION)]);
        assert_eq!(get[0].expect_response().3, [0, 1, 0, 1, 0, 4]);
        assert!(wire.is_empty());
    });
}

#[test]
fn injection_rejects_an_unknown_object_without_output() {
    common::with_device(|device| {
        let mut wire = Wire::default();
        assert_eq!(
            device.inject_property_changed(ONo::new(9999), POSITION, &[0, 2], &mut wire),
            Err(OcaStatus::BadONo)
        );
        assert!(wire.is_empty());
    });
}

#[test]
fn injection_rejects_an_unknown_property_without_output() {
    common::with_device(|device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        assert_eq!(
            device.inject_property_changed(SWITCH, PropertyId::new(4, 99), &[0, 2], &mut wire),
            Err(OcaStatus::ParameterError)
        );
        assert!(wire.is_empty());
    });
}

#[test]
fn injection_rejects_a_read_only_property_without_output() {
    common::with_device(|device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        assert_eq!(
            device.inject_property_changed(SWITCH, PROPERTY_ROLE, b"\0\x04Test", &mut wire),
            Err(OcaStatus::InvalidRequest)
        );
        assert!(wire.is_empty());
    });
}

#[test]
fn injection_bypasses_a_session_lock_and_notifies_another_session() {
    common::with_device(|device| {
        let mut buffer = [0; 512];
        let mut owner = open_session(device, &mut buffer);
        assert_eq!(
            feed(device, &mut owner, &[Command::rrq(1, SWITCH, (1, 3))])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );

        let mut wire = Wire::default();
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 2], &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [Frame::Notification2 {
                session: oca_core::SessionId::new(2),
                emitter: SWITCH,
                event: (1, 1),
                data: vec![0, 4, 0, 1, 0, 2, 1],
            }]
        );
        let get = feed(device, &mut owner, &[Command::rrq(2, SWITCH, GET_POSITION)]);
        assert_eq!(get[0].expect_response().3, [0, 2, 0, 1, 0, 4]);
    });
}

#[test]
fn injection_rejects_values_outside_the_advertised_range() {
    common::with_device(|device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        assert_eq!(
            device.inject_property_changed(SWITCH, POSITION, &[0, 5], &mut wire),
            Err(OcaStatus::ParameterOutOfRange)
        );
        let get = exchange(device, &[Command::rrq(2, SWITCH, GET_POSITION)]);
        assert_eq!(get[0].expect_response().3, [0, 1, 0, 1, 0, 4]);
        assert!(wire.is_empty());
    });
}

#[test]
fn backed_injection_rejects_a_stale_report_without_changing_the_baseline() {
    let current = Cell::new(3);
    with_backing(SWITCH, &mut LiveSwitch(&current), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        assert_eq!(
            device.inject_property_changed(SWITCH, POSITION, &[0, 2], &mut wire),
            Err(OcaStatus::InvalidRequest)
        );
        assert!(wire.is_empty());

        current.set(2);
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 2], &mut wire)
            .unwrap();
        assert_eq!(wire.frames().len(), 1);
    });
}

#[test]
fn injection_leaves_a_pending_set_to_complete_once_under_its_original_handle() {
    let hardware = Hardware::default();
    hardware.current.set(Some(3));
    with_backing(SWITCH, &mut DeferredSwitch(&hardware), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        assert!(exchange(device, &[set_position(52)]).is_empty());

        hardware.current.set(Some(1));
        let mut wire = Wire::default();
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 1], &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: SWITCH,
                event: (1, 1),
                data: vec![0, 4, 0, 1, 0, 1, 1],
            }]
        );
        wire.take();

        hardware.current.set(Some(4));
        device
            .complete(
                hardware.take_ticket(),
                Completion::Status(OcaStatus::Ok),
                &mut wire,
            )
            .unwrap();
        assert_eq!(
            wire.frames(),
            [
                Frame::Notification2 {
                    session: oca_core::SessionId::new(1),
                    emitter: SWITCH,
                    event: (1, 1),
                    data: vec![0, 4, 0, 1, 0, 4, 1],
                },
                Frame::Response {
                    session: oca_core::SessionId::new(2),
                    handle: 52,
                    status: OcaStatus::Ok,
                    count: 0,
                    parameters: vec![],
                },
            ]
        );
        wire.take();
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 4], &mut wire)
            .unwrap();
        assert!(wire.is_empty());
    });
}

#[test]
fn injecting_a_backed_value_published_by_notify_sends_nothing() {
    let current = Cell::new(3);
    with_backing(SWITCH, &mut LiveSwitch(&current), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        current.set(2);
        let mut wire = Wire::default();
        device
            .notify_property_changed(
                SWITCH,
                POSITION,
                oca_core::PropertyChangeType::CurrentChanged,
                &mut wire,
            )
            .unwrap();
        assert_eq!(wire.take().len(), 1);
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 2], &mut wire)
            .unwrap();
        assert!(wire.is_empty());
    });
}

#[test]
fn injecting_a_backed_list_uses_wire_capacity_and_keeps_other_baselines() {
    const POSITION_NAMES: PropertyId = PropertyId::new(4, 2);
    const ENABLE_FLAGS: PropertyId = PropertyId::new(4, 3);

    struct SwitchWithNames<'a>(&'a Cell<&'a [u8]>);

    impl PropertyBacking for SwitchWithNames<'_> {
        fn backs(&self, ono: ONo, id: PropertyId) -> bool {
            ono == SWITCH && (id == POSITION_NAMES || id == ENABLE_FLAGS)
        }

        fn read(&self, _: ONo, id: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
            if id == POSITION_NAMES {
                out.write_bytes(self.0.get())?;
            } else {
                out.write_bytes(&[0, 1, 1])?;
            }
            Ok(())
        }
    }

    let names = [b"\x00\x11".as_slice(), &[0; 34]].concat(); // 17 empty OcaStrings
    let current = Cell::new(b"\0\0".as_slice());
    with_backing(SWITCH, &mut SwitchWithNames(&current), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        current.set(&names);
        device
            .inject_property_changed(SWITCH, POSITION_NAMES, &names, &mut wire)
            .unwrap();
        let data = [&[0, 4, 0, 2], names.as_slice(), &[1]].concat();
        assert_eq!(
            wire.frames(),
            [Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: SWITCH,
                event: (1, 1),
                data,
            }]
        );
        wire.take();

        device
            .inject_property_changed(SWITCH, ENABLE_FLAGS, &[0, 1, 1], &mut wire)
            .unwrap();
        assert!(wire.is_empty());
    });
}

#[test]
fn injecting_an_inherited_boolean_compares_the_canonical_value() {
    const ENABLED: PropertyId = PropertyId::new(2, 1);
    common::with_device(|device| {
        assert_eq!(
            exchange(device, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        device
            .inject_property_changed(SWITCH, ENABLED, &[0], &mut wire)
            .unwrap();
        wire.take();

        device
            .inject_property_changed(SWITCH, ENABLED, &[0xff], &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [Frame::Notification2 {
                session: oca_core::SessionId::new(1),
                emitter: SWITCH,
                event: (1, 1),
                data: vec![0, 2, 0, 1, 1, 1],
            }]
        );
        wire.take();
        device
            .inject_property_changed(SWITCH, ENABLED, &[1], &mut wire)
            .unwrap();
        assert!(wire.is_empty());
    });
}

#[test]
fn a_full_backing_cache_still_notifies_a_property_beyond_the_entry_limit() {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    let switch_numbers = (4096..4129).map(ONo::new);
    let mut switches: Vec<_> = switch_numbers
        .clone()
        .map(|ono| {
            let mut switch = OcaSwitch::new(
                ono,
                Role::new(&format!("Switch {}", ono.get())),
                ROOT_BLOCK,
                true,
            );
            switch.position_max = 4;
            switch.position_names.clear();
            for name in ["Off", "On", "Auto", "Standby"] {
                switch
                    .position_names
                    .push(oca_classes::storage::Text::new(name))
                    .unwrap();
            }
            switch
        })
        .collect();
    let mut objects: Vec<&mut dyn OcaObject> = vec![&mut manager, &mut subscriptions, &mut root];
    objects.extend(
        switches
            .iter_mut()
            .map(|switch| switch as &mut dyn OcaObject),
    );

    let mut nodes = vec![Node::UNSET; objects.len()];
    let mut storage = [0; RECOMMENDED_DEVICE_BUFFER];
    let buffers = DeviceBuffers::split(&mut storage).unwrap();
    let current = Cell::new(3);
    let mut backing_storage: Vec<_> = switch_numbers
        .clone()
        .map(|_| LiveSwitch(&current))
        .collect();
    let mut backings: Vec<_> = switch_numbers
        .zip(
            backing_storage
                .iter_mut()
                .map(|backing| backing as &mut dyn PropertyBacking),
        )
        .collect();
    let mut baseline_cache = BackingValueCache::new();
    let mut device = Device::build(&mut nodes, &mut objects, &registry, buffers).unwrap();
    device
        .tree_mut()
        .set_backings_with_cache(&mut backings, &mut baseline_cache);

    let last = ONo::new(4128);
    assert_eq!(
        exchange(&mut device, &[subscribe_to(last)])[0]
            .expect_response()
            .1,
        OcaStatus::Ok
    );
    current.set(4);
    let mut wire = Wire::default();
    device
        .inject_property_changed(last, POSITION, &[0, 4], &mut wire)
        .unwrap();
    assert_eq!(
        wire.frames(),
        [Frame::Notification2 {
            session: oca_core::SessionId::new(1),
            emitter: last,
            event: (1, 1),
            data: vec![0, 4, 0, 1, 0, 4, 1],
        }]
    );
}

#[test]
fn a_full_backing_cache_still_notifies_when_a_cached_value_grows() {
    const POSITION_NAMES: PropertyId = PropertyId::new(4, 2);
    const ENABLE_FLAGS: PropertyId = PropertyId::new(4, 3);

    struct SwitchLists<'a> {
        names: &'a [u8],
        flags: &'a Cell<&'a [u8]>,
    }

    impl PropertyBacking for SwitchLists<'_> {
        fn backs(&self, _: ONo, id: PropertyId) -> bool {
            matches!(id, POSITION_NAMES | ENABLE_FLAGS)
        }

        fn read(&self, _: ONo, id: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
            let value = if id == POSITION_NAMES {
                self.names
            } else {
                self.flags.get()
            };
            out.write_bytes(value)?;
            Ok(())
        }
    }

    // A list of 1,022 empty strings occupies 2,046 bytes. The empty flags
    // list uses the two remaining bytes of the baseline cache.
    let mut names = vec![0; 2046];
    names[..2].copy_from_slice(&1022u16.to_be_bytes());
    let flags = Cell::new(b"\0\0".as_slice());
    with_backing(
        SWITCH,
        &mut SwitchLists {
            names: &names,
            flags: &flags,
        },
        |device| {
            assert_eq!(
                exchange(device, &[subscribe_to(SWITCH)])[0]
                    .expect_response()
                    .1,
                OcaStatus::Ok
            );

            let mut wire = Wire::default();
            for (value, expected) in [
                (b"\0\x01\x01".as_slice(), vec![0, 4, 0, 3, 0, 1, 1, 1]),
                (b"\0\0".as_slice(), vec![0, 4, 0, 3, 0, 0, 1]),
            ] {
                flags.set(value);
                device
                    .inject_property_changed(SWITCH, ENABLE_FLAGS, value, &mut wire)
                    .unwrap();
                assert_eq!(
                    wire.frames(),
                    [Frame::Notification2 {
                        session: oca_core::SessionId::new(1),
                        emitter: SWITCH,
                        event: (1, 1),
                        data: expected,
                    }]
                );
                wire.take();
            }
        },
    );
}

#[test]
fn synchronous_set_event_encoding_failure_invalidates_the_baseline() {
    const POSITION_NAMES: PropertyId = PropertyId::new(4, 2);

    struct GrowingList<'a> {
        current: &'a Cell<&'a [u8]>,
        effective: &'a [u8],
    }

    impl PropertyBacking for GrowingList<'_> {
        fn backs(&self, _: ONo, id: PropertyId) -> bool {
            id == POSITION_NAMES
        }

        fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
            out.write_bytes(self.current.get())?;
            Ok(())
        }

        fn write(&mut self, _: ONo, _: PropertyId, _: &[u8]) -> Result<(), MethodError> {
            self.current.set(self.effective);
            Ok(())
        }
    }

    // The effective value and PropertyID fill the 1,024-byte event scratch.
    // The final ChangeType byte cannot be encoded.
    let mut names = vec![0; 1020];
    names[..2].copy_from_slice(&509u16.to_be_bytes());
    let current = Cell::new(b"\0\x01\0\0".as_slice());
    with_backing(
        SWITCH,
        &mut GrowingList {
            current: &current,
            effective: &names,
        },
        |device| {
            assert_eq!(
                exchange(device, &[subscribe_to(SWITCH)])[0]
                    .expect_response()
                    .1,
                OcaStatus::Ok
            );
            let set = Command::rrq(51, SWITCH, (4, 6)).with_params(1, vec![0, 1, 0, 0]);
            let frames = exchange(device, &[set]);
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].expect_response(), (51, OcaStatus::Ok, 0, &[][..]));
            let range = exchange(device, &[Command::rrq(52, SWITCH, GET_POSITION)]);
            assert_eq!(
                range[0].expect_response(),
                (52, OcaStatus::Ok, 3, &[0, 1, 0, 1, 1, 253][..])
            );

            current.set(b"\0\x01\0\0");
            let mut wire = Wire::default();
            device
                .inject_property_changed(SWITCH, POSITION_NAMES, b"\0\x01\0\0", &mut wire)
                .unwrap();
            assert_eq!(
                wire.frames(),
                [Frame::Notification2 {
                    session: oca_core::SessionId::new(1),
                    emitter: SWITCH,
                    event: (1, 1),
                    data: vec![0, 4, 0, 2, 0, 1, 0, 0, 1],
                }]
            );
        },
    );
}

fn pan_position(value: f32) -> Vec<u8> {
    [value, PAN_MIN, PAN_MAX].map(f32::to_be_bytes).concat()
}

fn pan_set(handle: u32, position: f32) -> Command {
    Command::rrq(handle, PAN_BALANCE, SET_POSITION).with_params(1, position.to_be_bytes().to_vec())
}

fn pan_notification(position: f32) -> Frame {
    let mut data = vec![0, 4, 0, 1];
    data.extend(position.to_be_bytes());
    data.push(1); // CurrentChanged
    Frame::Notification2 {
        session: oca_core::SessionId::new(1),
        emitter: PAN_BALANCE,
        event: (1, 1),
        data,
    }
}

#[test]
fn local_pan_position_round_trips_configured_bounds_and_notifies() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        let mut call = |command| feed(device, &mut session, &[command]);
        assert_eq!(
            call(subscribe_to(PAN_BALANCE))[0].expect_response(),
            (1, OcaStatus::Ok, 0, &[][..])
        );

        let get_position = Command::rrq(2, PAN_BALANCE, GET_POSITION);
        assert_eq!(
            call(get_position.clone())[0].expect_response(),
            (2, OcaStatus::Ok, 3, pan_position(0.0).as_slice())
        );
        for bound in [PAN_MIN, PAN_MAX] {
            let frames = call(pan_set(3, bound));
            assert_eq!(frames.len(), 2);
            assert_eq!(frames[0], pan_notification(bound));
            assert_eq!(frames[1].expect_response(), (3, OcaStatus::Ok, 0, &[][..]));
            assert_eq!(
                call(get_position.clone())[0].expect_response(),
                (2, OcaStatus::Ok, 3, pan_position(bound).as_slice())
            );
        }

        for invalid in [-1.0, 1.0, f32::NAN] {
            let frames = call(pan_set(4, invalid));
            assert_eq!(frames.len(), 1);
            assert_eq!(
                frames[0].expect_response(),
                (4, OcaStatus::ParameterOutOfRange, 0, &[][..])
            );
            assert_eq!(
                call(get_position.clone())[0].expect_response(),
                (2, OcaStatus::Ok, 3, pan_position(PAN_MAX).as_slice())
            );
        }
    });
}

const MIDPOINT_GAIN: PropertyId = PropertyId::new(4, 2);
const GET_MIDPOINT_GAIN: (u16, u16) = (4, 3);
const SET_MIDPOINT_GAIN: (u16, u16) = (4, 4);

struct PanBacking<'a> {
    position: &'a Cell<f32>,
    ticket: Option<&'a RefCell<Option<CompletionTicket>>>,
}

impl PropertyBacking for PanBacking<'_> {
    fn backs(&self, ono: ONo, property: PropertyId) -> bool {
        ono == PAN_BALANCE && [POSITION, MIDPOINT_GAIN].contains(&property)
    }

    fn read(
        &self,
        ono: ONo,
        property: PropertyId,
        out: &mut dyn Writer,
    ) -> Result<(), MethodError> {
        assert_eq!((ono, property), (PAN_BALANCE, POSITION));
        self.position.get().encode(out)?;
        Ok(())
    }

    fn write_command(
        &mut self,
        ono: ONo,
        property: PropertyId,
        bytes: &[u8],
    ) -> Result<BackingResult, MethodError> {
        assert_eq!((ono, property), (PAN_BALANCE, POSITION));
        assert_eq!(bytes, PAN_MIN.to_be_bytes());
        if self.ticket.is_some() {
            return Ok(BackingResult::Pending);
        }
        self.position.set(-0.5);
        Ok(BackingResult::Ready)
    }

    fn deferred(
        &mut self,
        ono: ONo,
        property: PropertyId,
        operation: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        assert_eq!((ono, property), (PAN_BALANCE, POSITION));
        assert!(matches!(operation, PendingProperty::Set(bytes) if bytes == PAN_MIN.to_be_bytes()));
        assert!(self.ticket.unwrap().borrow_mut().replace(ticket).is_none());
        Ok(())
    }
}

#[test]
fn pan_midpoint_gain_is_local_and_read_only_even_with_a_backing() {
    let position = Cell::new(0.25);
    let mut backing = PanBacking {
        position: &position,
        ticket: None,
    };
    with_backing(PAN_BALANCE, &mut backing, |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        assert_eq!(
            feed(device, &mut session, &[subscribe_to(PAN_BALANCE)])[0].expect_response(),
            (1, OcaStatus::Ok, 0, &[][..])
        );

        let get = Command::rrq(2, PAN_BALANCE, GET_MIDPOINT_GAIN);
        let expected = [-3.0_f32; 3].map(f32::to_be_bytes).concat();
        assert_eq!(
            feed(device, &mut session, std::slice::from_ref(&get))[0].expect_response(),
            (2, OcaStatus::Ok, 3, expected.as_slice())
        );
        for value in [-3.0_f32, 0.0, f32::NAN] {
            let set = Command::rrq(3, PAN_BALANCE, SET_MIDPOINT_GAIN)
                .with_params(1, value.to_be_bytes().to_vec());
            let frames = feed(device, &mut session, &[set]);
            assert_eq!(frames.len(), 1);
            assert_eq!(
                frames[0].expect_response(),
                (3, OcaStatus::NotImplemented, 0, &[][..])
            );
        }
        let mut wire = Wire::default();
        assert_eq!(
            device.inject_property_changed(
                PAN_BALANCE,
                MIDPOINT_GAIN,
                &0.0_f32.to_be_bytes(),
                &mut wire
            ),
            Err(OcaStatus::InvalidRequest)
        );
        assert!(wire.frames().is_empty());
        assert_eq!(
            feed(device, &mut session, &[get])[0].expect_response(),
            (2, OcaStatus::Ok, 3, expected.as_slice())
        );
    });
}

#[test]
fn backed_pan_position_checks_bounds_and_notifies_with_the_effective_value() {
    let position = Cell::new(0.25);
    let mut backing = PanBacking {
        position: &position,
        ticket: None,
    };
    with_backing(PAN_BALANCE, &mut backing, |device| {
        let frames = exchange(
            device,
            &[
                subscribe_to(PAN_BALANCE),
                pan_set(2, -1.0),
                pan_set(3, 1.0),
                Command::rrq(4, PAN_BALANCE, GET_POSITION),
                pan_set(5, PAN_MIN),
                Command::rrq(6, PAN_BALANCE, GET_POSITION),
            ],
        );
        assert_eq!(frames.len(), 7);
        assert_eq!(frames[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));
        for (frame, handle) in frames[1..3].iter().zip([2, 3]) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::ParameterOutOfRange, 0, &[][..])
            );
        }
        assert_eq!(
            frames[3].expect_response(),
            (4, OcaStatus::Ok, 3, pan_position(0.25).as_slice())
        );
        assert_eq!(frames[4], pan_notification(-0.5));
        assert_eq!(frames[5].expect_response(), (5, OcaStatus::Ok, 0, &[][..]));
        assert_eq!(
            frames[6].expect_response(),
            (6, OcaStatus::Ok, 3, pan_position(-0.5).as_slice())
        );
    });
}

#[test]
fn deferred_pan_set_notifies_and_replies_only_on_completion() {
    let position = Cell::new(0.25);
    let ticket = RefCell::new(None);
    let mut backing = PanBacking {
        position: &position,
        ticket: Some(&ticket),
    };
    with_backing(PAN_BALANCE, &mut backing, |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        assert_eq!(
            feed(device, &mut session, &[subscribe_to(PAN_BALANCE)])[0].expect_response(),
            (1, OcaStatus::Ok, 0, &[][..])
        );

        assert!(feed(device, &mut session, &[pan_set(2, PAN_MIN)]).is_empty());
        position.set(-0.5);
        let mut wire = Wire::default();
        device
            .complete(
                ticket.take().unwrap(),
                Completion::Status(OcaStatus::Ok),
                &mut wire,
            )
            .unwrap();
        let frames = wire.frames();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], pan_notification(-0.5));
        assert_eq!(
            frames[1],
            Frame::Response {
                session: session.id(),
                handle: 2,
                status: OcaStatus::Ok,
                count: 0,
                parameters: vec![],
            }
        );
    });
}

#[test]
fn rejected_deferred_pan_set_replies_without_changing_position_or_notifying() {
    let position = Cell::new(0.25);
    let ticket = RefCell::new(None);
    let mut backing = PanBacking {
        position: &position,
        ticket: Some(&ticket),
    };
    with_backing(PAN_BALANCE, &mut backing, |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        assert_eq!(
            feed(device, &mut session, &[subscribe_to(PAN_BALANCE)])[0].expect_response(),
            (1, OcaStatus::Ok, 0, &[][..])
        );

        assert!(feed(device, &mut session, &[pan_set(77, PAN_MIN)]).is_empty());
        let mut wire = Wire::default();
        device
            .complete(
                ticket.take().unwrap(),
                Completion::Status(OcaStatus::ParameterOutOfRange),
                &mut wire,
            )
            .unwrap();
        assert_eq!(
            wire.frames(),
            [Frame::Response {
                session: session.id(),
                handle: 77,
                status: OcaStatus::ParameterOutOfRange,
                count: 0,
                parameters: vec![],
            }]
        );
        let get = Command::rrq(78, PAN_BALANCE, GET_POSITION);
        let frames = feed(device, &mut session, &[get]);
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].expect_response(),
            (78, OcaStatus::Ok, 3, pan_position(0.25).as_slice())
        );
    });
}

#[test]
fn injected_pan_position_updates_the_local_value_and_checks_bounds() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(PAN_BALANCE)])[0].expect_response(),
            (1, OcaStatus::Ok, 0, &[][..])
        );
        assert_pan_injection(device);
    });
}

#[test]
fn injected_pan_position_uses_the_backing_value_and_checks_bounds() {
    let position = Cell::new(0.25);
    let mut backing = PanBacking {
        position: &position,
        ticket: None,
    };
    with_backing(PAN_BALANCE, &mut backing, |device| {
        assert_eq!(
            exchange(device, &[subscribe_to(PAN_BALANCE)])[0].expect_response(),
            (1, OcaStatus::Ok, 0, &[][..])
        );
        position.set(-0.5);
        assert_pan_injection(device);
    });
}

fn assert_pan_injection(device: &mut Device<'_>) {
    let mut wire = Wire::default();
    device
        .inject_property_changed(PAN_BALANCE, POSITION, &(-0.5_f32).to_be_bytes(), &mut wire)
        .unwrap();
    assert_eq!(wire.frames(), [pan_notification(-0.5)]);

    let mut wire = Wire::default();
    for invalid in [-1.0_f32, 1.0] {
        assert_eq!(
            device.inject_property_changed(
                PAN_BALANCE,
                POSITION,
                &invalid.to_be_bytes(),
                &mut wire
            ),
            Err(OcaStatus::ParameterOutOfRange)
        );
    }
    assert!(wire.frames().is_empty());
    assert_eq!(
        exchange(device, &[Command::rrq(2, PAN_BALANCE, GET_POSITION)])[0].expect_response(),
        (2, OcaStatus::Ok, 3, pan_position(-0.5).as_slice())
    );
}

const POSITION_NAMES: PropertyId = PropertyId::new(4, 2);
const OFF_ON: &[u8] = b"\0\x02\0\x03Off\0\x02On";
const THREE_NAMES: &[u8] = b"\0\x03\0\x03Off\0\x02On\0\x04Auto";
const OFF_ONLY: &[u8] = b"\0\x01\0\x03Off";

struct NamedPositions<'a> {
    position: &'a Cell<u16>,
    names: &'a Cell<&'static [u8]>,
    deferred: &'a Cell<bool>,
    ticket: &'a Cell<Option<CompletionTicket>>,
    effective: &'a Cell<Option<&'static [u8]>>,
}

impl PropertyBacking for NamedPositions<'_> {
    fn backs(&self, _: ONo, id: PropertyId) -> bool {
        matches!(id, POSITION | POSITION_NAMES)
    }

    fn read(&self, _: ONo, id: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        if id == POSITION {
            out.write_u16(self.position.get())?;
        } else {
            out.write_bytes(self.names.get())?;
        }
        Ok(())
    }

    fn write_command(
        &mut self,
        _: ONo,
        id: PropertyId,
        value: &[u8],
    ) -> Result<BackingResult, MethodError> {
        if id == POSITION {
            if self.deferred.get() {
                assert_eq!(value, &[0, 1]);
                return Ok(BackingResult::Pending);
            }
            assert_eq!(value, &[0, 2]);
            self.position.set(2);
        } else {
            assert_eq!(value, THREE_NAMES);
            if self.deferred.get() {
                return Ok(BackingResult::Pending);
            }
            self.names.set(self.effective.get().unwrap_or(THREE_NAMES));
        }
        Ok(BackingResult::Ready)
    }

    fn deferred(
        &mut self,
        _: ONo,
        _: PropertyId,
        _: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        self.ticket.set(Some(ticket));
        Ok(())
    }
}

fn set_names(handle: u32, ono: ONo, names: &[u8]) -> Command {
    Command::rrq(handle, ono, (4, 6)).with_params(1, names.to_vec())
}

#[test]
fn backed_switch_publishes_the_effective_position_names_even_on_contract_violation() {
    let position = Cell::new(1);
    let names = Cell::new(OFF_ON);
    let deferred = Cell::new(false);
    let ticket = Cell::new(None);
    let effective = Cell::new(None);
    let mut backing = NamedPositions {
        position: &position,
        names: &names,
        deferred: &deferred,
        ticket: &ticket,
        effective: &effective,
    };
    with_backing(SWITCH, &mut backing, |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        let mut wire = Wire::default();
        let subscribe = subscribe_to(SWITCH);
        assert_eq!(
            feed(device, &mut session, &[subscribe])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let range = |device: &mut Device<'_>, session: &mut Session<'_>, current, max| {
            assert_eq!(
                feed(device, session, &[Command::rrq(8, SWITCH, GET_POSITION)])[0]
                    .expect_response(),
                (8, OcaStatus::Ok, 3, &[0, current, 0, 1, 0, max][..])
            );
        };
        range(device, &mut session, 1, 2);
        let frames = feed(
            device,
            &mut session,
            &[
                Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 2]),
                Command::rrq(3, SWITCH, SET_POSITION).with_params(1, vec![0, 0]),
                Command::rrq(4, SWITCH, SET_POSITION).with_params(1, vec![0, 3]),
                set_names(5, SWITCH, b"\0\0"),
                set_names(6, SWITCH, OFF_ONLY),
            ],
        );
        assert_eq!(frames.len(), 6);
        assert_eq!(
            frames[0],
            property_notification(session.id(), SWITCH, POSITION, &[0, 2])
        );
        assert_eq!(frames[1].expect_response(), (2, OcaStatus::Ok, 0, &[][..]));
        for (frame, handle) in frames[2..].iter().zip(3..=6) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::ParameterOutOfRange, 0, &[][..])
            );
        }
        range(device, &mut session, 2, 2);

        effective.set(Some(OFF_ONLY));
        let frames = feed(device, &mut session, &[set_names(9, SWITCH, THREE_NAMES)]);
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[0],
            property_notification(session.id(), SWITCH, POSITION_NAMES, OFF_ONLY)
        );
        assert_eq!(
            frames[1].expect_response(),
            (9, OcaStatus::DeviceError, 0, &[][..])
        );
        range(device, &mut session, 2, 1);
        let reply = feed(device, &mut session, &[Command::rrq(99, SWITCH, (4, 5))]);
        assert_eq!(reply[0].expect_response(), (99, OcaStatus::Ok, 1, OFF_ONLY));

        names.set(OFF_ON);
        device
            .inject_property_changed(SWITCH, POSITION_NAMES, OFF_ON, &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [property_notification(
                session.id(),
                SWITCH,
                POSITION_NAMES,
                OFF_ON
            )]
        );
        wire.take();
        effective.set(None);

        let frames = feed(device, &mut session, &[set_names(10, SWITCH, THREE_NAMES)]);
        assert_eq!(
            frames[0],
            property_notification(session.id(), SWITCH, POSITION_NAMES, THREE_NAMES)
        );
        assert_eq!(frames[1].expect_response(), (10, OcaStatus::Ok, 0, &[][..]));
        range(device, &mut session, 2, 3);

        for invalid in [b"\0\0".as_slice(), OFF_ONLY] {
            names.set(invalid);
            assert_eq!(
                device.inject_property_changed(SWITCH, POSITION_NAMES, invalid, &mut wire),
                Err(OcaStatus::ParameterOutOfRange)
            );
            assert!(wire.is_empty());
            range(device, &mut session, 2, 3);
        }

        names.set(OFF_ON);
        device
            .inject_property_changed(SWITCH, POSITION_NAMES, OFF_ON, &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [property_notification(
                session.id(),
                SWITCH,
                POSITION_NAMES,
                OFF_ON
            )]
        );
        wire.take();
        range(device, &mut session, 2, 2);

        deferred.set(true);
        assert!(feed(device, &mut session, &[set_names(11, SWITCH, THREE_NAMES)]).is_empty());
        range(device, &mut session, 2, 2);
        names.set(THREE_NAMES);
        device
            .complete(
                ticket.take().unwrap(),
                Completion::Status(OcaStatus::Ok),
                &mut wire,
            )
            .unwrap();
        assert_eq!(
            wire.frames()[0],
            property_notification(session.id(), SWITCH, POSITION_NAMES, THREE_NAMES)
        );
        assert_eq!(
            wire.frames()[1].expect_response(),
            (11, OcaStatus::Ok, 0, &[][..])
        );
        wire.take();
        range(device, &mut session, 2, 3);

        assert!(feed(device, &mut session, &[set_names(12, SWITCH, THREE_NAMES)]).is_empty());
        names.set(OFF_ONLY);
        device
            .complete(
                ticket.take().unwrap(),
                Completion::Status(OcaStatus::Ok),
                &mut wire,
            )
            .unwrap();
        assert_eq!(wire.frames().len(), 2);
        assert_eq!(
            wire.frames()[0],
            property_notification(session.id(), SWITCH, POSITION_NAMES, OFF_ONLY)
        );
        assert_eq!(
            wire.frames()[1].expect_response(),
            (12, OcaStatus::DeviceError, 0, &[][..])
        );
        wire.take();
        range(device, &mut session, 2, 1);

        assert!(feed(
            device,
            &mut session,
            &[Command::rrq(13, SWITCH, SET_POSITION).with_params(1, vec![0, 1]),]
        )
        .is_empty());
        position.set(1);
        device
            .complete(
                ticket.take().unwrap(),
                Completion::Status(OcaStatus::Ok),
                &mut wire,
            )
            .unwrap();
        assert_eq!(
            wire.frames()[0],
            property_notification(session.id(), SWITCH, POSITION, &[0, 1])
        );
        assert_eq!(
            wire.frames()[1].expect_response(),
            (13, OcaStatus::Ok, 0, &[][..])
        );
        wire.take();

        device
            .inject_property_changed(SWITCH, POSITION_NAMES, OFF_ONLY, &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [property_notification(
                session.id(),
                SWITCH,
                POSITION_NAMES,
                OFF_ONLY
            )]
        );
        wire.take();

        names.set(OFF_ON);
        device
            .inject_property_changed(SWITCH, POSITION_NAMES, OFF_ON, &mut wire)
            .unwrap();
        wire.take();
        position.set(2);
        device
            .inject_property_changed(SWITCH, POSITION, &[0, 2], &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [property_notification(
                session.id(),
                SWITCH,
                POSITION,
                &[0, 2]
            )]
        );
        device.tree_mut().set_backings(&mut []);
        range(device, &mut session, 1, 4);
    });
}

fn property_notification(
    session: oca_core::SessionId,
    emitter: ONo,
    property: PropertyId,
    value: &[u8],
) -> Frame {
    let data = [
        property.def_level.to_be_bytes().as_slice(),
        property.index.to_be_bytes().as_slice(),
        value,
        &[1],
    ]
    .concat();
    Frame::Notification2 {
        session,
        emitter,
        event: (1, 1),
        data,
    }
}

#[test]
fn locally_injected_switch_names_change_the_position_range() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let mut wire = Wire::default();
        let ono = LOCAL_SWITCH;
        device
            .inject_property_changed(ono, POSITION_NAMES, THREE_NAMES, &mut wire)
            .unwrap();
        let frames = exchange(
            device,
            &[
                Command::rrq(1, ono, GET_POSITION),
                Command::rrq(2, ono, SET_POSITION).with_params(1, vec![0, 3]),
            ],
        );
        assert_eq!(
            frames[0].expect_response(),
            (1, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 3][..])
        );
        assert_eq!(frames[1].expect_response(), (2, OcaStatus::Ok, 0, &[][..]));
        for invalid in [OFF_ONLY, b"\0\0"] {
            assert_eq!(
                device.inject_property_changed(ono, POSITION_NAMES, invalid, &mut wire),
                Err(OcaStatus::ParameterOutOfRange)
            );
        }
        assert!(wire.is_empty());
        assert_eq!(
            exchange(device, &[Command::rrq(3, ono, GET_POSITION)])[0].expect_response(),
            (3, OcaStatus::Ok, 3, &[0, 3, 0, 1, 0, 3][..])
        );
    });
}

fn search(handle: u32, block: ONo, path: &[&str], flags: u16) -> Command {
    let path: Vec<_> = path.iter().copied().map(OcaString::new).collect();
    let mut bytes = [0; 512];
    let mut params = SliceWriter::new(&mut bytes);
    OcaList::new(&path).encode(&mut params).unwrap();
    flags.encode(&mut params).unwrap();
    Command::rrq(handle, block, (3, 20)).with_params(2, params.written().to_vec())
}

#[test]
fn nested_members_are_discoverable_with_relative_roles_and_selected_fields() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let frames = exchange(
            device,
            &[
                Command::rrq(1, GAIN, (2, 9)).with_params(1, b"\0\x05Level".to_vec()),
                Command::rrq(2, ROOT_BLOCK, (3, 6)),
                search(3, ROOT_BLOCK, &["Outer", "Inner", "Gain"], 31),
                search(4, OUTER, &["Inner", "Gain"], 31),
                search(5, INNER, &["Switch"], 1 | 8),
                search(6, OUTER, &["Missing", "Gain"], 31),
                search(7, ROOT_BLOCK, &["Outer", "Inner", "Gain", "Child"], 31),
                search(8, ROOT_BLOCK, &[], 31),
                search(9, ROOT_BLOCK, &["Missing", ""], 31),
                Command::rrq(11, ROOT_BLOCK, (3, 20)).with_params(2, vec![0, 1, 0, 1, 0xff, 0, 31]),
            ],
        );

        let members =
            OcaListRef::<OcaBlockMember>::decode_exact(frames[1].expect_response().3).unwrap();
        for (member, owner) in [
            (OUTER, ROOT_BLOCK),
            (INNER, OUTER),
            (GAIN, INNER),
            (SWITCH, INNER),
        ] {
            assert!(members.iter().any(|entry| {
                let entry = entry.unwrap();
                entry.member_object_identification.o_no == member.get()
                    && entry.container_object_number == owner.get()
            }));
        }
        for (frame, handle) in frames[2..4].iter().zip([3, 4]) {
            let (response, status, count, data) = frame.expect_response();
            assert_eq!((response, status, count), (handle, OcaStatus::Ok, 1));
            let results = OcaListRef::<OcaActionObjectSearchResult>::decode_exact(data).unwrap();
            assert_eq!(results.len(), 1);
            let result = results.iter().next().unwrap().unwrap();
            assert_eq!(result.identification.o_no, GAIN.get());
            assert_eq!(
                result.identification.class_identification.class_id.levels(),
                &[1, 1, 1, 5]
            );
            assert_eq!(result.identification.class_identification.class_version, 3);
            assert_eq!(
                result
                    .container_path
                    .iter()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap(),
                [OUTER.get(), INNER.get()]
            );
            assert_eq!(result.role.as_str(), "Gain");
            assert_eq!(result.label.as_str(), "Level");
        }
        assert_eq!(
            frames[4].expect_response(),
            (
                5,
                OcaStatus::Ok,
                1,
                b"\0\x01\0\0\x10\0\0\0\0\0\0\0\0\x06Switch\0\0".as_slice()
            )
        );
        for (frame, handle) in frames[5..7].iter().zip(6..=7) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::Ok, 1, b"\0\0".as_slice())
            );
        }
        for (frame, handle) in frames[7..].iter().zip([8, 9, 11]) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::BadFormat, 0, &[][..])
            );
        }
    });
}

#[test]
fn nested_gain_deferral_and_injection_notify_with_its_own_number() {
    const GAIN_PROPERTY: PropertyId = PropertyId::new(4, 1);
    struct LiveGain<'a> {
        value: &'a Cell<f32>,
        ticket: &'a Cell<Option<CompletionTicket>>,
    }
    impl PropertyBacking for LiveGain<'_> {
        fn backs(&self, ono: ONo, id: PropertyId) -> bool {
            (ono, id) == (GAIN, GAIN_PROPERTY)
        }

        fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
            self.value.get().encode(out)?;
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
            id: PropertyId,
            operation: PendingProperty<'_>,
            ticket: CompletionTicket,
        ) -> Result<(), MethodError> {
            assert_eq!(
                (ono, id, operation),
                (
                    GAIN,
                    GAIN_PROPERTY,
                    PendingProperty::Set(&3.0_f32.to_be_bytes())
                )
            );
            self.ticket.set(Some(ticket));
            Ok(())
        }
    }
    let value = Cell::new(1.0);
    let ticket = Cell::new(None);
    with_backing(
        GAIN,
        &mut LiveGain {
            value: &value,
            ticket: &ticket,
        },
        |device| {
            let mut buffer = [0; 512];
            let mut session = open_session(device, &mut buffer);
            assert_eq!(
                feed(device, &mut session, &[subscribe_to(GAIN)])[0]
                    .expect_response()
                    .1,
                OcaStatus::Ok
            );
            assert!(feed(
                device,
                &mut session,
                &[Command::rrq(2, GAIN, (4, 2)).with_params(1, 3.0_f32.to_be_bytes().to_vec())]
            )
            .is_empty());
            let reply = feed(device, &mut session, &[Command::rrq(3, GAIN, (4, 1))]);
            let before = [1.0_f32, -24.0, 6.0].map(f32::to_be_bytes).concat();
            assert_eq!(
                reply[0].expect_response(),
                (3, OcaStatus::Ok, 3, before.as_slice())
            );

            let mut wire = Wire::default();
            value.set(3.0);
            device
                .complete(
                    ticket.take().unwrap(),
                    Completion::Status(OcaStatus::Ok),
                    &mut wire,
                )
                .unwrap();
            assert_eq!(
                wire.frames()[0],
                property_notification(session.id(), GAIN, GAIN_PROPERTY, &3.0_f32.to_be_bytes())
            );
            assert_eq!(
                wire.frames()[1].expect_response(),
                (2, OcaStatus::Ok, 0, &[][..])
            );
            wire.take();

            value.set(4.0);
            device
                .inject_property_changed(GAIN, GAIN_PROPERTY, &4.0_f32.to_be_bytes(), &mut wire)
                .unwrap();
            assert_eq!(
                wire.frames(),
                [property_notification(
                    session.id(),
                    GAIN,
                    GAIN_PROPERTY,
                    &4.0_f32.to_be_bytes()
                )]
            );
        },
    );
}

struct PendingNames<'a> {
    names: &'a Cell<&'static [u8]>,
    ticket: &'a Cell<Option<CompletionTicket>>,
}

impl PropertyBacking for PendingNames<'_> {
    fn backs(&self, _: ONo, id: PropertyId) -> bool {
        matches!(id, POSITION | POSITION_NAMES)
    }

    fn read(&self, _: ONo, id: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        if id == POSITION {
            out.write_u16(1)?;
        } else {
            out.write_bytes(self.names.get())?;
        }
        Ok(())
    }

    fn write_command(
        &mut self,
        _: ONo,
        id: PropertyId,
        value: &[u8],
    ) -> Result<BackingResult, MethodError> {
        assert!(matches!(
            (id, value),
            (POSITION_NAMES, OFF_ON) | (POSITION, [0, 2])
        ));
        Ok(BackingResult::Pending)
    }

    fn deferred(
        &mut self,
        _: ONo,
        _: PropertyId,
        _: PendingProperty<'_>,
        ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        self.ticket.set(Some(ticket));
        Ok(())
    }
}

#[test]
fn conflicting_deferred_switch_sets_are_refused_across_sessions() {
    let names = Cell::new(THREE_NAMES);
    let ticket = Cell::new(None);
    with_backing(
        SWITCH,
        &mut PendingNames {
            names: &names,
            ticket: &ticket,
        },
        |device| {
            let (mut owner_buffer, mut other_buffer) = ([0; 512], [0; 512]);
            let mut owner = open_session(device, &mut owner_buffer);
            let mut other = open_session(device, &mut other_buffer);
            assert!(feed(device, &mut owner, &[set_names(1, SWITCH, OFF_ON)]).is_empty());
            let reply = feed(
                device,
                &mut other,
                &[Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 3])],
            );
            assert_eq!(reply.len(), 1);
            assert_eq!(
                reply[0].expect_response(),
                (2, OcaStatus::ParameterOutOfRange, 0, &[][..])
            );

            let mut wire = Wire::default();
            names.set(OFF_ON);
            device
                .complete(
                    ticket.take().unwrap(),
                    Completion::Status(OcaStatus::Ok),
                    &mut wire,
                )
                .unwrap();
            assert_eq!(
                wire.frames()[0].expect_response(),
                (1, OcaStatus::Ok, 0, &[][..])
            );
            let reply = feed(device, &mut other, &[Command::rrq(3, SWITCH, GET_POSITION)]);
            assert_eq!(
                reply[0].expect_response(),
                (3, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 2][..])
            );

            let pending = Command::rrq(4, SWITCH, SET_POSITION).with_params(1, vec![0, 2]);
            assert!(feed(device, &mut owner, &[pending]).is_empty());
            let reply = feed(device, &mut other, &[set_names(5, SWITCH, OFF_ONLY)]);
            assert_eq!(
                reply[0].expect_response(),
                (5, OcaStatus::ParameterOutOfRange, 0, &[][..])
            );
        },
    );
}

struct LiveNames<'a>(&'a Cell<Result<&'static [u8], MethodError>>);

impl PropertyBacking for LiveNames<'_> {
    fn backs(&self, _: ONo, id: PropertyId) -> bool {
        id == POSITION_NAMES
    }

    fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
        out.write_bytes(self.0.get()?)?;
        Ok(())
    }
}

#[test]
fn explicit_names_notification_checks_and_updates_switch_bounds() {
    let names = Cell::new(Ok(OFF_ON));
    with_backing(SWITCH, &mut LiveNames(&names), |device| {
        let mut buffer = [0; 512];
        let mut session = open_session(device, &mut buffer);
        assert_eq!(
            feed(
                device,
                &mut session,
                &[
                    Command::rrq(1, SWITCH, SET_POSITION).with_params(1, vec![0, 2]),
                    subscribe_to(SWITCH)
                ]
            )[0]
            .expect_response()
            .1,
            OcaStatus::Ok
        );
        let mut wire = Wire::default();
        let change = oca_core::PropertyChangeType::CurrentChanged;
        names.set(Ok(THREE_NAMES));
        device
            .notify_property_changed(SWITCH, POSITION_NAMES, change, &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [property_notification(
                session.id(),
                SWITCH,
                POSITION_NAMES,
                THREE_NAMES
            )]
        );
        wire.take();
        let reply = feed(
            device,
            &mut session,
            &[Command::rrq(3, SWITCH, GET_POSITION)],
        );
        assert_eq!(
            reply[0].expect_response(),
            (3, OcaStatus::Ok, 3, &[0, 2, 0, 1, 0, 3][..])
        );

        for invalid in [OFF_ONLY, b"\0\0"] {
            names.set(Ok(invalid));
            assert_eq!(
                device.notify_property_changed(SWITCH, POSITION_NAMES, change, &mut wire),
                Err(OcaStatus::ParameterOutOfRange)
            );
            assert!(wire.is_empty());
        }
        let reply = feed(
            device,
            &mut session,
            &[Command::rrq(4, SWITCH, GET_POSITION)],
        );
        assert_eq!(
            reply[0].expect_response(),
            (4, OcaStatus::Ok, 3, &[0, 2, 0, 1, 0, 3][..])
        );
    });
}

#[test]
fn detaching_switch_names_clamps_and_can_be_published_explicitly() {
    let names = Cell::new(Ok(b"\0\x05\0\0\0\0\0\0\0\0\0\0".as_slice()));
    with_backing(SWITCH, &mut LiveNames(&names), |device| {
        let mut storage = [0; 512];
        let mut session = open_session(device, &mut storage);
        let replies = feed(
            device,
            &mut session,
            &[
                Command::rrq(1, SWITCH, SET_POSITION).with_params(1, vec![0, 5]),
                subscribe_to(SWITCH),
            ],
        );
        assert_eq!(replies.len(), 2);
        assert!(replies
            .iter()
            .all(|reply| reply.expect_response().1 == OcaStatus::Ok));

        device.tree_mut().set_backings(&mut []);
        let reply = feed(
            device,
            &mut session,
            &[
                Command::rrq(2, SWITCH, GET_POSITION),
                Command::rrq(3, SWITCH, (4, 5)),
            ],
        );
        assert_eq!(
            reply.len(),
            2,
            "configuration does not queue a controller event"
        );
        assert_eq!(
            reply[0].expect_response(),
            (2, OcaStatus::Ok, 3, &[0, 4, 0, 1, 0, 4][..])
        );
        assert_eq!(reply[1].expect_response().3, b"\0\x04\0\0\0\0\0\0\0\0");

        let mut wire = Wire::default();
        device
            .notify_property_changed(
                SWITCH,
                POSITION,
                oca_core::PropertyChangeType::CurrentChanged,
                &mut wire,
            )
            .unwrap();
        assert_eq!(
            wire.frames(),
            [property_notification(
                session.id(),
                SWITCH,
                POSITION,
                &[0, 4]
            )]
        );
    });
}

#[test]
fn unreadable_switch_names_backing_keeps_reporting_the_local_list_until_reconciled() {
    let names = Cell::new(Err(MethodError::DEVICE_ERROR));
    with_backing(SWITCH, &mut LiveNames(&names), |device| {
        names.set(Ok(THREE_NAMES));
        let reply = exchange(
            device,
            &[
                Command::rrq(1, SWITCH, GET_POSITION),
                Command::rrq(2, SWITCH, (4, 5)),
            ],
        );
        assert_eq!(
            reply[0].expect_response(),
            (1, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 4][..])
        );
        assert_eq!(
            reply[1].expect_response(),
            (2, OcaStatus::Ok, 1, b"\0\x04\0\0\0\0\0\0\0\0".as_slice())
        );

        device
            .inject_property_changed(SWITCH, POSITION_NAMES, THREE_NAMES, &mut Wire::default())
            .unwrap();
        let reply = exchange(
            device,
            &[
                Command::rrq(3, SWITCH, GET_POSITION),
                Command::rrq(4, SWITCH, (4, 5)),
            ],
        );
        assert_eq!(
            reply[0].expect_response(),
            (3, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 3][..])
        );
        assert_eq!(
            reply[1].expect_response(),
            (4, OcaStatus::Ok, 1, THREE_NAMES)
        );
    });
}

#[test]
fn role_path_ignores_unknown_result_flags() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let reply = exchange(
            device,
            &[
                search(1, INNER, &["Switch"], 31),
                search(2, INNER, &["Switch"], 31 | 0x8000),
            ],
        );
        assert_eq!(
            reply[1].expect_response(),
            (2, OcaStatus::Ok, 1, reply[0].expect_response().3)
        );
    });
}

#[test]
fn role_path_count_and_trailing_bytes_are_parameter_errors() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let mut wrong_count = search(1, INNER, &["Switch"], 31);
        wrong_count.count = 1;
        let mut trailing = search(2, INNER, &["Switch"], 31);
        trailing.parameters.push(0);
        let reply = exchange(device, &[wrong_count, trailing]);
        for (frame, handle) in reply.iter().zip([1, 2]) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::ParameterError, 0, &[][..])
            );
        }
    });
}

#[test]
fn role_path_reads_backed_labels_and_hides_them_from_other_sessions_under_total_lock() {
    struct LabelBacking<'a>(&'a Cell<bool>);
    impl PropertyBacking for LabelBacking<'_> {
        fn backs(&self, ono: ONo, id: PropertyId) -> bool {
            (ono, id) == (GAIN, PropertyId::new(2, 3))
        }

        fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
            if self.0.get() {
                return Err(MethodError::DEVICE_ERROR);
            }
            OcaString::new("Live label").encode(out)?;
            Ok(())
        }
    }

    fn label(frame: &Frame) -> &str {
        let (_, status, count, value) = frame.expect_response();
        assert_eq!((status, count), (OcaStatus::Ok, 1));
        OcaListRef::<OcaActionObjectSearchResult>::decode_exact(value)
            .unwrap()
            .iter()
            .next()
            .unwrap()
            .unwrap()
            .label
            .as_str()
    }

    let read_fails = Cell::new(false);
    with_backing(GAIN, &mut LabelBacking(&read_fails), |device| {
        let (mut owner_buffer, mut other_buffer) = ([0; 512], [0; 512]);
        let mut owner = open_session(device, &mut owner_buffer);
        let mut other = open_session(device, &mut other_buffer);
        let query = search(1, INNER, &["Gain"], 31);
        assert_eq!(
            label(&feed(device, &mut other, core::slice::from_ref(&query))[0]),
            "Live label"
        );
        let locked = feed(device, &mut owner, &[Command::rrq(2, GAIN, (1, 3))]);
        assert_eq!(locked[0].expect_response().1, OcaStatus::Ok);
        assert_eq!(
            label(&feed(device, &mut owner, core::slice::from_ref(&query))[0]),
            "Live label"
        );

        read_fails.set(true);
        assert_eq!(
            label(&feed(device, &mut other, core::slice::from_ref(&query))[0]),
            ""
        );
        let reply = feed(device, &mut owner, &[query]);
        assert_eq!(
            reply[0].expect_response(),
            (1, OcaStatus::DeviceError, 0, &[][..])
        );
    });
}

#[test]
fn replacing_switch_names_with_an_unreadable_backing_restores_local_names_and_range() {
    let old = Cell::new(Ok(THREE_NAMES));
    let new = Cell::new(Err(MethodError::DEVICE_ERROR));
    let (mut original, mut replacement) = (LiveNames(&old), LiveNames(&new));
    let mut original: [(ONo, &mut dyn PropertyBacking); 1] = [(SWITCH, &mut original)];
    let mut replacement: [(ONo, &mut dyn PropertyBacking); 1] = [(SWITCH, &mut replacement)];
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    let mut switch = OcaSwitch::new(SWITCH, Role::new("Switch"), ROOT_BLOCK, true);
    let mut objects: [&mut dyn OcaObject; 4] =
        [&mut manager, &mut subscriptions, &mut root, &mut switch];
    let mut nodes = [Node::UNSET; 4];
    let mut storage = [0; RECOMMENDED_DEVICE_BUFFER];
    let buffers = DeviceBuffers::split(&mut storage).unwrap();
    let mut device = Device::build(&mut nodes, &mut objects, &registry, buffers).unwrap();
    device.tree_mut().set_backings(&mut original);

    let reply = exchange(
        &mut device,
        &[Command::rrq(1, SWITCH, SET_POSITION).with_params(1, vec![0, 3])],
    );
    assert_eq!(reply[0].expect_response(), (1, OcaStatus::Ok, 0, &[][..]));

    device.tree_mut().set_backings(&mut replacement);
    new.set(Ok(OFF_ON));
    let reply = exchange(
        &mut device,
        &[
            Command::rrq(2, SWITCH, GET_POSITION),
            Command::rrq(3, SWITCH, (4, 5)),
        ],
    );
    assert_eq!(
        reply[0].expect_response(),
        (2, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 1][..])
    );
    assert_eq!(
        reply[1].expect_response(),
        (3, OcaStatus::Ok, 1, b"\0\x01\0\0".as_slice())
    );

    device
        .notify_property_changed(
            SWITCH,
            POSITION_NAMES,
            oca_core::PropertyChangeType::CurrentChanged,
            &mut Wire::default(),
        )
        .unwrap();
    let reply = exchange(
        &mut device,
        &[
            Command::rrq(4, SWITCH, GET_POSITION),
            Command::rrq(5, SWITCH, (4, 5)),
        ],
    );
    assert_eq!(
        reply[0].expect_response(),
        (4, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 2][..])
    );
    assert_eq!(reply[1].expect_response(), (5, OcaStatus::Ok, 1, OFF_ON));
}

fn assert_bad_names_readback(readback: Result<&'static [u8], MethodError>, deferred: bool) {
    struct NamesReadback<'a> {
        current: &'a Cell<Result<&'static [u8], MethodError>>,
        result: Result<&'static [u8], MethodError>,
        deferred: bool,
        ticket: &'a Cell<Option<CompletionTicket>>,
    }

    impl PropertyBacking for NamesReadback<'_> {
        fn backs(&self, _: ONo, id: PropertyId) -> bool {
            id == POSITION_NAMES
        }

        fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
            out.write_bytes(self.current.get()?)?;
            Ok(())
        }

        fn write_command(
            &mut self,
            _: ONo,
            _: PropertyId,
            value: &[u8],
        ) -> Result<BackingResult, MethodError> {
            assert_eq!(value, THREE_NAMES);
            if self.deferred {
                Ok(BackingResult::Pending)
            } else {
                self.current.set(self.result);
                Ok(BackingResult::Ready)
            }
        }

        fn deferred(
            &mut self,
            _: ONo,
            _: PropertyId,
            _: PendingProperty<'_>,
            ticket: CompletionTicket,
        ) -> Result<(), MethodError> {
            self.ticket.set(Some(ticket));
            Ok(())
        }
    }

    let current = Cell::new(Ok(OFF_ON));
    let ticket = Cell::new(None);
    let mut backing = NamesReadback {
        current: &current,
        result: readback,
        deferred,
        ticket: &ticket,
    };
    with_backing(SWITCH, &mut backing, |device| {
        let mut session_storage = [0; 512];
        let mut session = open_session(device, &mut session_storage);
        assert_eq!(
            feed(device, &mut session, &[subscribe_to(SWITCH)])[0]
                .expect_response()
                .1,
            OcaStatus::Ok
        );
        let mut frames = feed(device, &mut session, &[set_names(2, SWITCH, THREE_NAMES)]);
        let mut wire = Wire::default();
        if deferred {
            assert!(frames.is_empty());
            current.set(readback);
            device
                .complete(
                    ticket.take().unwrap(),
                    Completion::Status(OcaStatus::Ok),
                    &mut wire,
                )
                .unwrap();
            frames = wire.frames();
            wire.take();
        }
        assert_eq!(frames.len(), 1, "an unreadable list cannot be published");
        assert_eq!(
            frames[0].expect_response(),
            (2, OcaStatus::DeviceError, 0, &[][..])
        );

        // The backing can read again. It reports the last published value, so an
        // injection would be suppressed if the failure had retained the baseline.
        current.set(Ok(OFF_ON));
        let reply = feed(device, &mut session, &[Command::rrq(3, SWITCH, (4, 5))]);
        assert_eq!(
            reply[0].expect_response(),
            (3, OcaStatus::DeviceError, 0, &[][..])
        );
        device
            .inject_property_changed(SWITCH, POSITION_NAMES, OFF_ON, &mut wire)
            .unwrap();
        assert_eq!(
            wire.frames(),
            [property_notification(
                session.id(),
                SWITCH,
                POSITION_NAMES,
                OFF_ON
            )]
        );
        wire.take();

        current.set(Ok(THREE_NAMES));
        device
            .notify_property_changed(
                SWITCH,
                POSITION_NAMES,
                oca_core::PropertyChangeType::CurrentChanged,
                &mut wire,
            )
            .unwrap();
        assert_eq!(
            wire.frames(),
            [property_notification(
                session.id(),
                SWITCH,
                POSITION_NAMES,
                THREE_NAMES
            )]
        );
        let reply = feed(
            device,
            &mut session,
            &[
                Command::rrq(4, SWITCH, GET_POSITION),
                Command::rrq(5, SWITCH, (4, 5)),
            ],
        );
        assert_eq!(
            reply[0].expect_response(),
            (4, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 3][..])
        );
        assert_eq!(
            reply[1].expect_response(),
            (5, OcaStatus::Ok, 1, THREE_NAMES)
        );
    });
}

#[test]
fn switch_names_sync_set_fails_if_readback_fails() {
    assert_bad_names_readback(Err(MethodError::new(OcaStatus::ProcessingFailed)), false);
}

#[test]
fn switch_names_deferred_set_fails_if_readback_fails() {
    assert_bad_names_readback(Err(MethodError::new(OcaStatus::ProcessingFailed)), true);
}

#[test]
fn switch_names_malformed_readback_prefix_never_publishes() {
    assert_bad_names_readback(Ok(&[0]), false);
}

#[test]
fn switch_names_sync_set_clamps_and_notifies_an_unbacked_position() {
    struct EffectiveNames<'a>(&'a Cell<&'static [u8]>);

    impl PropertyBacking for EffectiveNames<'_> {
        fn backs(&self, _: ONo, id: PropertyId) -> bool {
            id == POSITION_NAMES
        }

        fn read(&self, _: ONo, _: PropertyId, out: &mut dyn Writer) -> Result<(), MethodError> {
            out.write_bytes(self.0.get())?;
            Ok(())
        }

        fn write(&mut self, _: ONo, _: PropertyId, value: &[u8]) -> Result<(), MethodError> {
            assert_eq!(value, THREE_NAMES);
            self.0.set(OFF_ONLY);
            Ok(())
        }
    }

    let names = Cell::new(OFF_ON);
    with_backing(SWITCH, &mut EffectiveNames(&names), |device| {
        let mut storage = [0; 512];
        let mut session = open_session(device, &mut storage);
        let replies = feed(
            device,
            &mut session,
            &[
                Command::rrq(1, SWITCH, SET_POSITION).with_params(1, vec![0, 2]),
                subscribe_to(SWITCH),
            ],
        );
        assert_eq!(replies.len(), 2);
        assert!(replies
            .iter()
            .all(|reply| reply.expect_response().1 == OcaStatus::Ok));

        let replies = feed(device, &mut session, &[set_names(3, SWITCH, THREE_NAMES)]);
        assert_eq!(replies.len(), 3);
        assert_eq!(
            replies[0],
            property_notification(session.id(), SWITCH, POSITION, &[0, 1])
        );
        assert_eq!(
            replies[1],
            property_notification(session.id(), SWITCH, POSITION_NAMES, OFF_ONLY)
        );
        assert_eq!(
            replies[2].expect_response(),
            (3, OcaStatus::DeviceError, 0, &[][..])
        );

        let reply = feed(
            device,
            &mut session,
            &[Command::rrq(4, SWITCH, GET_POSITION)],
        );
        assert_eq!(
            reply[0].expect_response(),
            (4, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 1][..])
        );
    });
}

fn assert_external_names_shrink_waits_for_pending_position(notify: bool) {
    let names = Cell::new(OFF_ON);
    let ticket = Cell::new(None);
    with_backing(
        SWITCH,
        &mut PendingNames {
            names: &names,
            ticket: &ticket,
        },
        |device| {
            let mut storage = [0; 512];
            let mut session = open_session(device, &mut storage);
            assert_eq!(
                feed(device, &mut session, &[subscribe_to(SWITCH)])[0]
                    .expect_response()
                    .1,
                OcaStatus::Ok
            );
            let pending = Command::rrq(2, SWITCH, SET_POSITION).with_params(1, vec![0, 2]);
            assert!(feed(device, &mut session, &[pending]).is_empty());

            let mut wire = Wire::default();
            names.set(OFF_ONLY);
            let publish = |device: &mut Device<'_>, wire: &mut Wire| {
                if notify {
                    device.notify_property_changed(
                        SWITCH,
                        POSITION_NAMES,
                        oca_core::PropertyChangeType::CurrentChanged,
                        wire,
                    )
                } else {
                    device.inject_property_changed(SWITCH, POSITION_NAMES, OFF_ONLY, wire)
                }
            };
            assert_eq!(
                publish(device, &mut wire),
                Err(OcaStatus::ParameterOutOfRange)
            );
            assert!(wire.is_empty());
            let reply = feed(
                device,
                &mut session,
                &[Command::rrq(3, SWITCH, GET_POSITION)],
            );
            assert_eq!(
                reply[0].expect_response(),
                (3, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 2][..])
            );

            // The rejected report did not consume the Position ticket. Let the backing
            // reject that Set, then retry publishing the names with Position still at 1.
            device
                .complete(
                    ticket.take().unwrap(),
                    Completion::Status(OcaStatus::InvalidRequest),
                    &mut wire,
                )
                .unwrap();
            assert_eq!(
                wire.frames()[0].expect_response(),
                (2, OcaStatus::InvalidRequest, 0, &[][..])
            );
            wire.take();
            assert_eq!(publish(device, &mut wire).unwrap().delivered, 1);
            assert_eq!(
                wire.frames(),
                [property_notification(
                    session.id(),
                    SWITCH,
                    POSITION_NAMES,
                    OFF_ONLY
                )]
            );
            let reply = feed(
                device,
                &mut session,
                &[Command::rrq(4, SWITCH, GET_POSITION)],
            );
            assert_eq!(
                reply[0].expect_response(),
                (4, OcaStatus::Ok, 3, &[0, 1, 0, 1, 0, 1][..])
            );
        },
    );
}

#[test]
fn injected_names_shrink_waits_for_pending_position() {
    assert_external_names_shrink_waits_for_pending_position(false);
}

#[test]
fn notified_names_shrink_waits_for_pending_position() {
    assert_external_names_shrink_waits_for_pending_position(true);
}

#[test]
fn role_path_truncated_arguments_are_parameter_errors() {
    with_backing(SWITCH, &mut SwitchBacking::default(), |device| {
        let missing_role_bytes =
            Command::rrq(1, INNER, (3, 20)).with_params(2, vec![0, 1, 0, 6, b'S']);
        let mut missing_flag_byte = search(2, INNER, &["Switch"], 31);
        missing_flag_byte.parameters.pop();
        let reply = exchange(device, &[missing_role_bytes, missing_flag_byte]);
        assert_eq!(reply.len(), 2);
        for (frame, handle) in reply.iter().zip([1, 2]) {
            assert_eq!(
                frame.expect_response(),
                (handle, OcaStatus::ParameterError, 0, &[][..])
            );
        }
    });
}
