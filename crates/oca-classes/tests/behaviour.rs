//! What the generated classes actually do on the wire.
//!
//! Every assertion here is against *encoded bytes*, not against Rust values: the whole
//! point of this crate is that a controller sees the right octets, and a getter that
//! returns the right `u16` through the wrong marshalling is a bug the type system cannot
//! catch.

mod support;

use oca_classes::manual::subscription::Subscriptions;
use oca_classes::storage::Text;
use oca_classes::{
    OcaActuator, OcaAgent, OcaBlock, OcaDeviceManager, OcaDynamics, OcaGain, OcaManager, OcaMute,
    OcaSensor, OcaSubscriptionManager, OcaSwitch, OcaTemperatureSensor, OcaWorker,
};
use oca_codec::SliceWriter;
use oca_core::{
    CallContext, ClassDef, Invoked, Node, ObjectTree, OcaObject, OcaRoot, Role, Topology,
};
use oca_types::{
    ClassId, ClassVersion, EventId, MethodId, ONo, OcaStatus, PropertyId, ONO_ROOT_BLOCK,
};

use support::{
    invoke, ok, RecordingSink, RecordingStore, StoreCall, ONO_DYNAMICS, ONO_INNER, ONO_SWITCH,
    ONO_TEMP, SESSION,
};

/// Declares the device's objects. Kept apart from [`build_tree`] so a test can configure
/// a property before the tree takes an exclusive borrow of everything.
macro_rules! declare_device {
    ($store:ident, $device:ident, $subs:ident, $root:ident, $inner:ident,
     $switch:ident, $temp:ident, $dynamics:ident) => {
        let $store = RecordingStore::default();
        #[allow(unused_mut)]
        let mut $device = OcaDeviceManager::new();
        #[allow(unused_mut)]
        let mut $subs = OcaSubscriptionManager::new(Subscriptions::new(&$store));
        #[allow(unused_mut)]
        let mut $root = OcaBlock::root_block();
        #[allow(unused_mut)]
        let mut $inner = OcaBlock::new(ONO_INNER, Role::new("Inner"), ONO_ROOT_BLOCK, true);
        #[allow(unused_mut)]
        let mut $switch = OcaSwitch::new(ONO_SWITCH, Role::new("Switch"), ONO_INNER, true);
        #[allow(unused_mut)]
        let mut $temp =
            OcaTemperatureSensor::new(ONO_TEMP, Role::new("Temp"), ONO_ROOT_BLOCK, true);
        #[allow(unused_mut)]
        let mut $dynamics = OcaDynamics::new(ONO_DYNAMICS, Role::new("Comp"), ONO_ROOT_BLOCK, true);
    };
}

macro_rules! build_tree {
    ($tree:ident, $($obj:ident),+ $(,)?) => {
        let mut objects: [&mut dyn OcaObject; count!($($obj),+)] =
            [$(&mut $obj),+];
        let mut nodes = [Node::UNSET; count!($($obj),+)];
        let mut $tree = ObjectTree::build(&mut nodes, &mut objects).expect("valid device tree");
    };
}

macro_rules! count {
    () => (0usize);
    ($head:ident $(, $tail:ident)*) => (1usize + count!($($tail),*));
}

/// The whole device, with no per-test configuration.
macro_rules! device {
    ($store:ident, $tree:ident) => {
        declare_device!($store, device, subs, root, inner, switch, temp, dynamics);
        build_tree!($tree, device, subs, root, inner, switch, temp, dynamics);
    };
}

const M_GET_CLASS_IDENTIFICATION: MethodId = MethodId::new(1, 1);
const M_GET_ROLE: MethodId = MethodId::new(1, 5);

// ---------------------------------------------------------------------------------
// Identity and inheritance
// ---------------------------------------------------------------------------------

#[test]
fn tier_two_class_identities_are_the_model_s() {
    // The lineage key a controller resolves the class through. AES70.js's
    // `find_best_class` walks it, so a wrong level renders the object as an ancestor.
    let expected: [(&ClassDef, &[u16], u16); 14] = [
        (&oca_classes::OCA_WORKER, &[1, 1], 3),
        (&oca_classes::OCA_ACTUATOR, &[1, 1, 1], 3),
        (&oca_classes::OCA_SENSOR, &[1, 1, 2], 3),
        (&oca_classes::OCA_BLOCK, &[1, 1, 3], 3),
        (&oca_classes::OCA_SWITCH, &[1, 1, 1, 4], 3),
        (&oca_classes::OCA_GAIN, &[1, 1, 1, 5], 3),
        (&oca_classes::OCA_PAN_BALANCE, &[1, 1, 1, 6], 3),
        (&oca_classes::OCA_MUTE, &[1, 1, 1, 2], 3),
        (&oca_classes::OCA_DYNAMICS, &[1, 1, 1, 14], 3),
        (&oca_classes::OCA_TEMPERATURE_SENSOR, &[1, 1, 2, 5], 3),
        (&oca_classes::OCA_AGENT, &[1, 2], 3),
        (&oca_classes::OCA_MANAGER, &[1, 3], 3),
        (&oca_classes::OCA_DEVICE_MANAGER, &[1, 3, 1], 3),
        (&oca_classes::OCA_SUBSCRIPTION_MANAGER, &[1, 3, 4], 4),
    ];
    for (class, levels, version) in expected {
        assert_eq!(class.class_id, ClassId::new(levels), "{}", class.name);
        assert_eq!(
            class.class_version,
            ClassVersion::new(version),
            "{}",
            class.name
        );
        assert_eq!(class.def_level as usize, levels.len(), "{}", class.name);
        class.validate().expect(class.name);
    }
}

#[test]
fn get_class_identification_reports_the_leaf_class() {
    device!(store, tree);
    let mut sink = RecordingSink::default();
    // String16 count 4, levels 1.1.1.4, then version 3.
    assert_eq!(
        ok(
            &mut tree,
            &mut sink,
            ONO_SWITCH,
            M_GET_CLASS_IDENTIFICATION,
            &[]
        ),
        &[0x00, 0x04, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x04, 0x00, 0x03]
    );
    assert!(store.take().is_empty());
}

#[test]
fn an_oca_root_method_works_on_a_level_four_class() {
    device!(store, tree);
    let mut sink = RecordingSink::default();
    // GetRole is 1.5 on OcaRoot and reaches OcaSwitch at level 4 through three
    // forwarding links.
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, M_GET_ROLE, &[]),
        b"\x00\x06Switch"
    );
    // ... and every intermediate level answers too.
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(1, 2), &[]),
        &[0x01]
    );
    let _ = store;
}

// ---------------------------------------------------------------------------------
// OcaWorker (level 2), reached through OcaSwitch
// ---------------------------------------------------------------------------------

#[test]
fn worker_accessors_round_trip() {
    device!(store, tree);
    let mut sink = RecordingSink::default();

    // 2.1 GetEnabled / 2.2 SetEnabled
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(2, 1), &[]),
        &[0x00]
    );
    ok(
        &mut tree,
        &mut sink,
        ONO_SWITCH,
        MethodId::new(2, 2),
        &[0x01],
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(2, 1), &[]),
        &[0x01]
    );

    // 2.8 GetLabel / 2.9 SetLabel
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(2, 8), &[]),
        &[0x00, 0x00]
    );
    ok(
        &mut tree,
        &mut sink,
        ONO_SWITCH,
        MethodId::new(2, 9),
        b"\x00\x03Mic",
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(2, 8), &[]),
        b"\x00\x03Mic"
    );

    // 2.10 GetOwner reads OcaRoot's containment rather than a second copy.
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(2, 10), &[]),
        &[0x00, 0x00, 0x10, 0x00]
    );

    // 2.11 GetLatency / 2.12 SetLatency
    ok(
        &mut tree,
        &mut sink,
        ONO_SWITCH,
        MethodId::new(2, 12),
        &[0x3f, 0x80, 0x00, 0x00],
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(2, 11), &[]),
        &[0x3f, 0x80, 0x00, 0x00]
    );
    let _ = store;
}

#[test]
fn a_setter_raises_exactly_one_property_changed() {
    device!(store, tree);
    let mut sink = RecordingSink::default();

    ok(
        &mut tree,
        &mut sink,
        ONO_SWITCH,
        MethodId::new(4, 2),
        &[0x00, 0x01],
    );
    let events = sink.take();
    assert_eq!(events.len(), 1, "one PropertyChanged, not zero and not two");
    let (emitter, event, payload) = &events[0];
    assert_eq!(*emitter, ONO_SWITCH);
    assert_eq!(*event, EventId::new(1, 1));
    // PropertyID 4.1 | new value 0x0001 | ChangeType CurrentChanged (1), positional and
    // with no length prefix around the value.
    assert_eq!(payload, &[0x00, 0x04, 0x00, 0x01, 0x00, 0x01, 0x01]);

    // A getter raises nothing.
    ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 1), &[]);
    assert!(sink.take().is_empty());

    // A level-2 setter names the level-2 property, not the leaf's.
    ok(
        &mut tree,
        &mut sink,
        ONO_SWITCH,
        MethodId::new(2, 9),
        b"\x00\x02Hi",
    );
    let events = sink.take();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].2, b"\x00\x02\x00\x03\x00\x02Hi\x01");
    let _ = store;
}

// ---------------------------------------------------------------------------------
// The leaf classes
// ---------------------------------------------------------------------------------

#[test]
fn switch_position_names_and_enable_flags() {
    device!(store, tree);
    let mut sink = RecordingSink::default();

    // 4.1 GetPosition returns (value, min, max). The seeded range is `1..=1` -- the
    // generator has no position count at `from_root` time, and `0..=0` would tell the
    // conformance suite to write the property outside its own bounds. The value is
    // clamped to that range too: `(0, 1, 1)` would name a position the same response
    // says cannot exist.
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 1), &[]),
        &[0, 1, 0, 1, 0, 1]
    );
    for value in [0, 2] {
        assert_eq!(
            invoke(
                &mut tree,
                &mut sink,
                ONO_SWITCH,
                MethodId::new(4, 2),
                &[0, value]
            )
            .0,
            OcaStatus::ParameterOutOfRange
        );
    }
    assert!(sink.take().is_empty());
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 1), &[]),
        &[0, 1, 0, 1, 0, 1]
    );

    // 4.6 SetPositionNames / 4.5 GetPositionNames
    ok(
        &mut tree,
        &mut sink,
        ONO_SWITCH,
        MethodId::new(4, 6),
        b"\x00\x02\x00\x03Off\x00\x02On",
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 5), &[]),
        b"\x00\x02\x00\x03Off\x00\x02On"
    );

    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 1), &[]),
        &[0, 1, 0, 1, 0, 2]
    );
    ok(
        &mut tree,
        &mut sink,
        ONO_SWITCH,
        MethodId::new(4, 2),
        &[0, 2],
    );
    sink.take();
    for names in [b"\0\0".as_slice(), b"\0\x01\0\x03Off"] {
        assert_eq!(
            invoke(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 6), names).0,
            OcaStatus::ParameterOutOfRange
        );
    }
    assert!(sink.take().is_empty());
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 5), &[]),
        b"\x00\x02\x00\x03Off\x00\x02On"
    );

    // 4.10 SetPositionEnableFlags / 4.9 GetPositionEnableFlags
    ok(
        &mut tree,
        &mut sink,
        ONO_SWITCH,
        MethodId::new(4, 10),
        &[0x00, 0x02, 0x01, 0x00],
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 9), &[]),
        &[0x00, 0x02, 0x01, 0x00]
    );
    let _ = store;
}

#[test]
fn temperature_sensor_reading_and_inherited_sensor_state() {
    declare_device!(store, device, subs, root, inner, switch, temp, dynamics);
    temp.reading = 21.5;
    temp.reading_min = -10.0;
    temp.reading_max = 60.0;
    temp.base.reading_state = oca_types::OcaSensorReadingState::Valid;
    build_tree!(tree, device, subs, root, inner, switch, temp, dynamics);
    let mut sink = RecordingSink::default();

    // 4.1 GetReading -> (reading, min, max)
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_TEMP, MethodId::new(4, 1), &[]),
        &[0x41, 0xac, 0x00, 0x00, 0xc1, 0x20, 0x00, 0x00, 0x42, 0x70, 0x00, 0x00]
    );
    // 3.1 GetReadingState, introduced by OcaSensor one level up.
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_TEMP, MethodId::new(3, 1), &[]),
        &[0x01]
    );
    let _ = store;
}

#[test]
fn dynamics_exposes_what_a_controller_displays() {
    device!(store, tree);
    let mut sink = RecordingSink::default();

    // 4.1 GetTriggered, 4.2 GetDynamicGain: read-only, default.
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_DYNAMICS, MethodId::new(4, 1), &[]),
        &[0x00]
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_DYNAMICS, MethodId::new(4, 2), &[]),
        &[0, 0, 0, 0]
    );

    // 4.4 SetFunction / 4.3 GetFunction -- an enum property.
    ok(
        &mut tree,
        &mut sink,
        ONO_DYNAMICS,
        MethodId::new(4, 4),
        &[0x02],
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_DYNAMICS, MethodId::new(4, 3), &[]),
        &[0x02]
    );

    // 4.6 SetRatio / 4.5 GetRatio -- the (value, min, max) shape, with the seeded
    // 1.0..=100.0 range every construction path gets.
    ok(
        &mut tree,
        &mut sink,
        ONO_DYNAMICS,
        MethodId::new(4, 6),
        &[0x40, 0x80, 0x00, 0x00],
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ONO_DYNAMICS, MethodId::new(4, 5), &[]),
        &[0x40, 0x80, 0x00, 0x00, 0x3f, 0x80, 0x00, 0x00, 0x42, 0xc8, 0x00, 0x00]
    );

    // 4.8 SetThreshold / 4.7 GetThreshold -- OcaDBr is a two-float struct, and its
    // limits are plain floats, so the return is 8 + 4 + 4 bytes.
    ok(
        &mut tree,
        &mut sink,
        ONO_DYNAMICS,
        MethodId::new(4, 8),
        &[0xc1, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    );
    let threshold = ok(&mut tree, &mut sink, ONO_DYNAMICS, MethodId::new(4, 7), &[]);
    assert_eq!(threshold.len(), 16);
    assert_eq!(&threshold[..4], &[0xc1, 0x20, 0x00, 0x00]);

    // 4.14 SetAttackTime / 4.13 GetAttackTime
    ok(
        &mut tree,
        &mut sink,
        ONO_DYNAMICS,
        MethodId::new(4, 14),
        &[0x3d, 0xcc, 0xcc, 0xcd],
    );
    assert_eq!(
        &ok(
            &mut tree,
            &mut sink,
            ONO_DYNAMICS,
            MethodId::new(4, 13),
            &[]
        )[..4],
        &[0x3d, 0xcc, 0xcc, 0xcd]
    );

    // Every setter raised its own notification, and nothing else did.
    assert_eq!(sink.take().len(), 4);
    let _ = store;
}

// ---------------------------------------------------------------------------------
// OcaBlock
// ---------------------------------------------------------------------------------

#[test]
fn block_enumerates_direct_and_recursive_members() {
    device!(store, tree);
    let mut sink = RecordingSink::default();

    // 3.5 GetActionObjects (GetMembers) on the root block: the three objects it
    // directly contains, in construction order.
    let flat = ok(
        &mut tree,
        &mut sink,
        ONO_ROOT_BLOCK,
        MethodId::new(3, 5),
        &[],
    );
    assert_eq!(&flat[..2], &[0x00, 0x03]);
    // First entry: ONo 4096, ClassID 1.1.3, version 3.
    assert_eq!(
        &flat[2..16],
        &[0x00, 0x00, 0x10, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x01, 0x00, 0x03, 0x00, 0x03]
    );

    // 3.6 GetActionObjectsRecursive (GetMembersRecursive): the switch nested inside
    // 4096 appears too, each entry carrying its own container.
    let deep = ok(
        &mut tree,
        &mut sink,
        ONO_ROOT_BLOCK,
        MethodId::new(3, 6),
        &[],
    );
    assert_eq!(&deep[..2], &[0x00, 0x04]);
    assert!(deep.len() > flat.len());

    // The nested block sees only its own member.
    let inner = ok(&mut tree, &mut sink, ONO_INNER, MethodId::new(3, 5), &[]);
    assert_eq!(&inner[..6], &[0x00, 0x01, 0x00, 0x00, 0x10, 0x01]);
    let inner_deep = ok(&mut tree, &mut sink, ONO_INNER, MethodId::new(3, 6), &[]);
    assert_eq!(&inner_deep[..2], &[0x00, 0x01]);

    // 3.1 GetType is an ordinary generated accessor on the same class.
    assert_eq!(
        ok(
            &mut tree,
            &mut sink,
            ONO_ROOT_BLOCK,
            MethodId::new(3, 1),
            &[]
        ),
        &[0, 0, 0, 0]
    );
    let _ = store;
}

// ---------------------------------------------------------------------------------
// OcaDeviceManager
// ---------------------------------------------------------------------------------

#[test]
fn device_manager_answers_the_conformance_floor() {
    declare_device!(store, device, subs, root, inner, switch, temp, dynamics);
    device.oca_version = 4;
    device.serial_number = Text::new("SN-0001");
    device.device_name = Text::new("Rig");
    device.identity.manufacturer_name = Text::new("Acme");
    device.identity.organization_id = [0x00, 0x1b, 0x2c];
    device.identity.product_name = Text::new("Widget");
    device.identity.operational_state = oca_types::OcaDeviceGenericState::NormalOperation;
    build_tree!(tree, device, subs, root, inner, switch, temp, dynamics);
    let mut sink = RecordingSink::default();

    let ono = oca_types::ONO_DEVICE_MANAGER;

    // 3.1 GetOcaVersion
    assert_eq!(
        ok(&mut tree, &mut sink, ono, MethodId::new(3, 1), &[]),
        &[0x00, 0x04]
    );
    // 3.3 GetSerialNumber
    assert_eq!(
        ok(&mut tree, &mut sink, ono, MethodId::new(3, 3), &[]),
        b"\x00\x07SN-0001"
    );
    // 3.4 GetDeviceName / 3.5 SetDeviceName
    assert_eq!(
        ok(&mut tree, &mut sink, ono, MethodId::new(3, 4), &[]),
        b"\x00\x03Rig"
    );
    ok(
        &mut tree,
        &mut sink,
        ono,
        MethodId::new(3, 5),
        b"\x00\x05Stage",
    );
    assert_eq!(
        ok(&mut tree, &mut sink, ono, MethodId::new(3, 4), &[]),
        b"\x00\x05Stage"
    );
    assert_eq!(sink.take().len(), 1, "SetDeviceName notifies");

    // 3.19 GetManagers -- derived from the tree, so exactly the two managers in it.
    let managers = ok(&mut tree, &mut sink, ono, MethodId::new(3, 19), &[]);
    assert_eq!(&managers[..2], &[0x00, 0x02]);
    // First descriptor: ONo 1, name "DeviceManager", ClassID 1.3.1, version 3.
    assert_eq!(&managers[2..6], &[0x00, 0x00, 0x00, 0x01]);
    assert_eq!(&managers[6..21], b"\x00\x0dDeviceManager");
    assert_eq!(
        &managers[21..31],
        &[0x00, 0x03, 0x00, 0x01, 0x00, 0x03, 0x00, 0x01, 0x00, 0x03]
    );
    // Second descriptor starts with ONo 4.
    assert_eq!(&managers[31..35], &[0x00, 0x00, 0x00, 0x04]);

    // 3.21 GetManufacturer: name, 3-byte OUI, then three empty strings.
    assert_eq!(
        ok(&mut tree, &mut sink, ono, MethodId::new(3, 21), &[]),
        b"\x00\x04Acme\x00\x1b\x2c\x00\x00\x00\x00\x00\x00"
    );
    // 3.22 GetProduct: six strings.
    assert_eq!(
        ok(&mut tree, &mut sink, ono, MethodId::new(3, 22), &[]),
        b"\x00\x06Widget\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    );
    // 3.23 GetOperationalState: generic state byte, then an empty details blob.
    assert_eq!(
        ok(&mut tree, &mut sink, ono, MethodId::new(3, 23), &[]),
        &[0x00, 0x00, 0x00]
    );
    let _ = store;
}

// ---------------------------------------------------------------------------------
// OcaSubscriptionManager
// ---------------------------------------------------------------------------------

#[test]
fn subscription_manager_serves_both_generations() {
    device!(store, tree);
    let mut sink = RecordingSink::default();
    let ono = oca_types::ONO_SUBSCRIPTION_MANAGER;

    // 3.8 AddSubscription2: OcaEvent | mode | destination blob.
    let event = [0x00, 0x00, 0x10, 0x01, 0x00, 0x01, 0x00, 0x01];
    let mut params = event.to_vec();
    params.extend_from_slice(&[0x01, 0x00, 0x00]);
    ok(&mut tree, &mut sink, ono, MethodId::new(3, 8), &params);
    assert_eq!(
        store.take(),
        vec![StoreCall::AddEvent {
            session: SESSION,
            generation: oca_classes::manual::subscription::SubscriptionGeneration::Ev2,
            emitter: ONO_SWITCH,
            event: EventId::new(1, 1),
            has_subscriber: false,
        }]
    );

    // 3.9 RemoveSubscription2 takes the same block.
    ok(&mut tree, &mut sink, ono, MethodId::new(3, 9), &params);
    assert!(matches!(
        store.take().as_slice(),
        [StoreCall::RemoveEvent { .. }]
    ));

    // 3.1 AddSubscription: OcaEvent | OcaMethod | context blob | mode | destination blob.
    let mut classic = event.to_vec();
    classic.extend_from_slice(&[0x00, 0x00, 0x10, 0x01, 0x00, 0x04, 0x00, 0x01]);
    classic.extend_from_slice(&[0x00, 0x00]);
    classic.extend_from_slice(&[0x01]);
    classic.extend_from_slice(&[0x00, 0x00]);
    ok(&mut tree, &mut sink, ono, MethodId::new(3, 1), &classic);
    assert_eq!(
        store.take(),
        vec![StoreCall::AddEvent {
            session: SESSION,
            generation: oca_classes::manual::subscription::SubscriptionGeneration::Classic,
            emitter: ONO_SWITCH,
            event: EventId::new(1, 1),
            has_subscriber: true,
        }]
    );

    // 3.2 RemoveSubscription: OcaEvent | OcaMethod.
    let mut classic_remove = event.to_vec();
    classic_remove.extend_from_slice(&[0x00, 0x00, 0x10, 0x01, 0x00, 0x04, 0x00, 0x01]);
    ok(
        &mut tree,
        &mut sink,
        ono,
        MethodId::new(3, 2),
        &classic_remove,
    );
    assert!(matches!(
        store.take().as_slice(),
        [StoreCall::RemoveEvent { .. }]
    ));

    // 3.10 / 3.11: emitter | PropertyID | mode | destination blob.
    let property = [
        0x00, 0x00, 0x10, 0x01, 0x00, 0x04, 0x00, 0x01, 0x01, 0x00, 0x00,
    ];
    ok(&mut tree, &mut sink, ono, MethodId::new(3, 10), &property);
    assert_eq!(
        store.take(),
        vec![StoreCall::AddProperty {
            session: SESSION,
            generation: oca_classes::manual::subscription::SubscriptionGeneration::Ev2,
            emitter: ONO_SWITCH,
            property: PropertyId::new(4, 1),
        }]
    );
    ok(&mut tree, &mut sink, ono, MethodId::new(3, 11), &property);
    assert!(matches!(
        store.take().as_slice(),
        [StoreCall::RemoveProperty { .. }]
    ));

    // 3.3 / 3.4 toggle delivery and move the manager's own State property.
    ok(&mut tree, &mut sink, ono, MethodId::new(3, 3), &[]);
    assert_eq!(
        store.take(),
        vec![StoreCall::Notifications {
            session: SESSION,
            enabled: false
        }]
    );
    let mut buf = [0u8; 8];
    let mut w = SliceWriter::new(&mut buf);
    tree.read_property(ono, PropertyId::new(3, 1), &mut w)
        .expect("State is readable");
    assert_eq!(w.written(), &[0x02]);

    ok(&mut tree, &mut sink, ono, MethodId::new(3, 4), &[]);
    assert_eq!(
        store.take(),
        vec![StoreCall::Notifications {
            session: SESSION,
            enabled: true
        }]
    );

    // 3.7 GetMaximumSubscriberContextLength.
    assert_eq!(
        ok(&mut tree, &mut sink, ono, MethodId::new(3, 7), &[]),
        &[0x00, 0x00]
    );
}

// ---------------------------------------------------------------------------------
// The error contract
// ---------------------------------------------------------------------------------

#[test]
fn declared_but_unimplemented_is_not_implemented_and_unknown_is_bad_method() {
    device!(store, tree);
    let mut sink = RecordingSink::default();

    // OcaWorker 2.3 AddPort: declared by the class, no body here.
    assert_eq!(
        invoke(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(2, 3), &[]).0,
        OcaStatus::NotImplemented
    );
    // OcaBlock 3.2 ConstructActionObject: likewise.
    assert_eq!(
        invoke(
            &mut tree,
            &mut sink,
            ONO_ROOT_BLOCK,
            MethodId::new(3, 2),
            &[]
        )
        .0,
        OcaStatus::NotImplemented
    );
    // OcaSubscriptionManager 3.12 AddSubscription2List: declared, deliberately absent.
    assert_eq!(
        invoke(
            &mut tree,
            &mut sink,
            oca_types::ONO_SUBSCRIPTION_MANAGER,
            MethodId::new(3, 12),
            &[]
        )
        .0,
        OcaStatus::NotImplemented
    );

    // No class in the lineage declares these at all.
    assert_eq!(
        invoke(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(4, 99), &[]).0,
        OcaStatus::BadMethod
    );
    assert_eq!(
        invoke(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(9, 1), &[]).0,
        OcaStatus::BadMethod
    );
    // An object that is not in the tree.
    assert_eq!(
        invoke(&mut tree, &mut sink, ONo::new(5000), M_GET_ROLE, &[]).0,
        OcaStatus::BadONo
    );
    // Nothing above emitted a notification.
    assert!(sink.take().is_empty());
    let _ = store;
}

#[test]
fn malformed_parameters_never_panic() {
    device!(store, tree);
    let mut sink = RecordingSink::default();
    // SetPosition wants a u16 and gets one byte.
    assert_eq!(
        invoke(
            &mut tree,
            &mut sink,
            ONO_SWITCH,
            MethodId::new(4, 2),
            &[0x01]
        )
        .0,
        OcaStatus::ParameterError
    );
    // A string longer than the class's storage is out of range, not a crash.
    let mut long = vec![0x00, 0xff];
    long.extend(core::iter::repeat_n(b'x', 255));
    assert_eq!(
        invoke(&mut tree, &mut sink, ONO_SWITCH, MethodId::new(2, 9), &long).0,
        OcaStatus::ParameterOutOfRange
    );
    // Trailing bytes the signature did not consume.
    assert_eq!(
        invoke(
            &mut tree,
            &mut sink,
            ONO_SWITCH,
            MethodId::new(4, 2),
            &[0x00, 0x01, 0x99]
        )
        .0,
        OcaStatus::ParameterError
    );
    let _ = store;
}

// ---------------------------------------------------------------------------------
// The abstract intermediates, driven directly
// ---------------------------------------------------------------------------------

/// They never enter an `ObjectTree` — they are composition links, not device objects —
/// so their cascades are exercised through the inherent entry points.
#[test]
fn abstract_intermediates_dispatch_and_forward() {
    let mut sink = RecordingSink::default();
    let mut scratch = [0u8; 128];
    let mut buf = [0u8; 128];

    let root = || {
        OcaRoot::new(
            &oca_classes::OCA_AGENT,
            ONo::new(4096),
            Role::new("Agent"),
            ONO_ROOT_BLOCK,
            true,
        )
    };

    // OcaAgent introduces Label (2.1/2.2) and Owner (2.3).
    let mut agent = OcaAgent::from_root(root());
    {
        let mut w = SliceWriter::new(&mut buf);
        let mut cx = CallContext::new(SESSION, Topology::EMPTY, &mut sink, &mut scratch);
        let mut params = oca_codec::Reader::new(b"\x00\x03Cue");
        assert_eq!(
            agent
                .dispatch_chain(&mut cx, MethodId::new(2, 2), &mut params, &mut w)
                .unwrap(),
            Invoked::NONE
        );
    }
    assert_eq!(sink.take().len(), 1);
    {
        let mut w = SliceWriter::new(&mut buf);
        let mut cx = CallContext::new(SESSION, Topology::EMPTY, &mut sink, &mut scratch);
        let mut params = oca_codec::Reader::new(&[]);
        assert_eq!(
            agent
                .dispatch_chain(&mut cx, MethodId::new(2, 1), &mut params, &mut w)
                .unwrap(),
            Invoked::ok(1)
        );
        assert_eq!(w.written(), b"\x00\x03Cue");
    }
    // 2.4 GetPath is declared and unimplemented; 1.5 GetRole forwards to OcaRoot.
    {
        let mut w = SliceWriter::new(&mut buf);
        let mut cx = CallContext::new(SESSION, Topology::EMPTY, &mut sink, &mut scratch);
        let mut params = oca_codec::Reader::new(&[]);
        assert_eq!(
            agent
                .dispatch_chain(&mut cx, MethodId::new(2, 4), &mut params, &mut w)
                .unwrap(),
            Invoked::Unhandled
        );
    }
    {
        let mut w = SliceWriter::new(&mut buf);
        let mut cx = CallContext::new(SESSION, Topology::EMPTY, &mut sink, &mut scratch);
        let mut params = oca_codec::Reader::new(&[]);
        agent
            .dispatch_chain(&mut cx, M_GET_ROLE, &mut params, &mut w)
            .unwrap();
        assert_eq!(w.written(), b"\x00\x05Agent");
    }
    // The generic property reader reaches both levels.
    {
        let mut w = SliceWriter::new(&mut buf);
        agent.property_chain(PropertyId::new(2, 1), &mut w).unwrap();
        assert_eq!(w.written(), b"\x00\x03Cue");
    }
    {
        let mut w = SliceWriter::new(&mut buf);
        agent.property_chain(PropertyId::new(1, 3), &mut w).unwrap();
        assert_eq!(w.written(), &[0x00, 0x00, 0x10, 0x00]);
    }

    // OcaManager and OcaActuator introduce nothing, so they must forward
    // unconditionally rather than swallow their level.
    let mut manager = OcaManager::from_root(root());
    let mut actuator = OcaActuator::from_root(OcaWorker::from_root(root()).base);
    for (label, result) in [
        ("manager", {
            let mut w = SliceWriter::new(&mut buf);
            let mut cx = CallContext::new(SESSION, Topology::EMPTY, &mut sink, &mut scratch);
            let mut params = oca_codec::Reader::new(&[]);
            manager
                .dispatch_chain(&mut cx, M_GET_ROLE, &mut params, &mut w)
                .unwrap()
        }),
        ("actuator", {
            let mut w = SliceWriter::new(&mut buf);
            let mut cx = CallContext::new(SESSION, Topology::EMPTY, &mut sink, &mut scratch);
            let mut params = oca_codec::Reader::new(&[]);
            actuator
                .dispatch_chain(&mut cx, M_GET_ROLE, &mut params, &mut w)
                .unwrap()
        }),
    ] {
        assert_eq!(result, Invoked::ok(1), "{label}");
    }

    // OcaSensor's own level.
    let mut sensor = OcaSensor::from_root(root());
    sensor.reading_state = oca_types::OcaSensorReadingState::Overrange;
    let mut w = SliceWriter::new(&mut buf);
    let mut cx = CallContext::new(SESSION, Topology::EMPTY, &mut sink, &mut scratch);
    let mut params = oca_codec::Reader::new(&[]);
    sensor
        .dispatch_chain(&mut cx, MethodId::new(3, 1), &mut params, &mut w)
        .unwrap();
    assert_eq!(w.written(), &[0x03]);
}

#[test]
fn mute_round_trips_valid_states_and_emits_property_changed() {
    let ono = ONo::new(4096);
    let mut root = OcaBlock::root_block();
    let mut mute = OcaMute::new(ono, Role::new("Mute"), ONO_ROOT_BLOCK, true);
    build_tree!(tree, root, mute);
    let mut sink = RecordingSink::default();
    let get = MethodId::new(4, 1);
    let set = MethodId::new(4, 2);

    assert_eq!(ok(&mut tree, &mut sink, ono, get, &[]), [1]);
    for state in [2, 1] {
        assert!(ok(&mut tree, &mut sink, ono, set, &[state]).is_empty());
        assert_eq!(
            sink.take(),
            [(ono, EventId::new(1, 1), vec![0, 4, 0, 1, state, 1])]
        );
        assert_eq!(ok(&mut tree, &mut sink, ono, get, &[]), [state]);
    }

    let (status, _) = invoke(&mut tree, &mut sink, ono, set, &[3]);
    assert_eq!(status, OcaStatus::BadFormat);
    assert!(sink.take().is_empty());
    assert_eq!(ok(&mut tree, &mut sink, ono, get, &[]), [1]);
}

#[test]
fn gain_emits_property_changed_only_for_accepted_writes() {
    let ono = ONo::new(4096);
    let mut root = OcaBlock::root_block();
    let mut gain = OcaGain::new(ono, Role::new("Gain"), ONO_ROOT_BLOCK, true);
    gain.gain_min = -48.0;
    gain.gain_max = 12.0;
    build_tree!(tree, root, gain);
    let mut sink = RecordingSink::default();
    let set = MethodId::new(4, 2);

    let (status, _) = invoke(&mut tree, &mut sink, ono, set, &13.0_f32.to_be_bytes());
    assert_eq!(status, OcaStatus::ParameterOutOfRange);
    assert!(sink.take().is_empty());

    assert!(ok(&mut tree, &mut sink, ono, set, &(-6.0_f32).to_be_bytes()).is_empty());
    assert_eq!(
        sink.take(),
        [(
            ono,
            EventId::new(1, 1),
            b"\x00\x04\x00\x01\xc0\xc0\x00\x00\x01".to_vec()
        )]
    );
}

#[test]
fn building_a_tree_rejects_a_switch_range_that_disagrees_with_its_names() {
    let mut root = OcaBlock::root_block();
    let mut switch = OcaSwitch::new(ONO_SWITCH, Role::new("Switch"), ONO_ROOT_BLOCK, true);
    switch.position_max = 2;
    let mut objects: [&mut dyn OcaObject; 2] = [&mut root, &mut switch];
    let mut nodes = [Node::UNSET; 2];
    assert!(ObjectTree::build(&mut nodes, &mut objects).is_err());
}
