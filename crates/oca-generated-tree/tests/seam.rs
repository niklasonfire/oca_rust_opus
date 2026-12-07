//! Seam 2: the factory-built tree and the generated tree are the same device.
//!
//! ADR-0007 puts a generator and a run-time factory in front of one YAML file, which buys
//! an embedded build a tree without a filesystem and costs a second way for the same device
//! to be wrong. This file is the payment: one description, built once through `oca-factory`
//! at run time and once from the code `oca-codegen` emitted, compared object by object.
//!
//! It needs no container, no Node and no socket, and it runs in about a second — which is
//! why ADR-0007 chose *this* seam as the proof rather than waiting for ADR-0008's golden
//! trace. A drift between the two builders shows up here, in a diff of two object lists,
//! long before it shows up as a conformance failure.
//!
//! # What "the same" means
//!
//! The ticket asks for **ONo**, **Role**, **ClassID** and owner. Those four are the tree's
//! shape, and they are what a controller enumerates. They are not enough on their own: the
//! two builders write the objects' *contents* in two different spellings — a `Vec<Box<dyn
//! OcaObject>>` on one side, a source file on the other — and a switch that came out of the
//! generator with the wrong `PositionMax` would pass a shape comparison and fail the
//! oracle. So every property of every object is read back through
//! [`ObjectTree::read_property`] and compared byte for byte as well.

mod common;

use common::with_generated_device;
use oca_codec::{
    Decode, OcaBlockMember, OcaObjectIdentification, Ocp1Command, Ocp1Parameters, Reader,
};
use oca_core::{DiscardEvents, ObjectTree, SessionId};
use oca_factory::DeviceSpec;
use oca_generated_tree::realistic;
use oca_types::{ClassId, Handle, MethodId, ONo, OcaStatus, PropertyId, ONO_ROOT_BLOCK};

/// The description both builds are made from: the same file
/// `scripts/run-conformance.sh` spawns the host device from.
const DESCRIPTION: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../oca-factory/examples/realistic.yaml"
);

/// One object, reduced to everything two builds of it have to agree on.
#[derive(Debug, PartialEq, Eq)]
struct Object {
    ono: u32,
    role: String,
    class_id: String,
    class_version: u16,
    owner: u32,
    /// Every property the object's class declares, at any level of its lineage, in wire
    /// form — or the status that says why it has no value.
    properties: Vec<(PropertyId, Result<Vec<u8>, OcaStatus>)>,
}

/// Reduces a whole device to a comparable list, in tree order.
fn objects(tree: &ObjectTree<'_>) -> Vec<Object> {
    tree.topology()
        .nodes()
        .iter()
        .map(|node| Object {
            ono: node.object_number().get(),
            role: node.role().as_str().to_owned(),
            class_id: node.class().class_id.to_string(),
            class_version: node.class().class_version.get(),
            owner: node.owner().get(),
            properties: properties(tree, node),
        })
        .collect()
}

/// Reads back every property `node`'s class declares, most-derived level first.
fn properties(
    tree: &ObjectTree<'_>,
    node: &oca_core::Node,
) -> Vec<(PropertyId, Result<Vec<u8>, OcaStatus>)> {
    let mut read = Vec::new();
    for class in node.class().lineage() {
        for index in 1..=class.properties.len() {
            // A property's index is its position in the defining class's table, one-based;
            // `u16::try_from` cannot fail, because `ClassDef::validate` rejects a class with
            // more members than the wire's `u16` index can address.
            let Ok(index) = u16::try_from(index) else {
                continue;
            };
            let id = PropertyId::new(class.def_level, index);
            let mut value = Vec::new();
            let outcome = tree
                .read_property(node.object_number(), id, &mut value)
                .map(|()| value);
            read.push((id, outcome));
        }
    }
    read
}

/// The tree `oca-factory` builds at run time, the way `oca-factory spawn` builds it.
fn factory_built() -> Vec<Object> {
    let spec = DeviceSpec::from_path(DESCRIPTION).expect("realistic.yaml is a valid description");
    oca_factory::with_device(&spec, |device| objects(device.tree()))
        .expect("the factory can build the device it validated")
}

#[test]
fn the_generated_tree_is_the_factory_tree() {
    let generated = with_generated_device(|device| objects(device.tree()));
    assert_eq!(generated, factory_built());
}

/// Guards the comparison above against passing vacuously: if `read_property` ever answered
/// `NotImplemented` for everything, two empty answers would still be equal.
#[test]
fn the_comparison_covers_properties_that_actually_have_values() {
    let read = with_generated_device(|device| objects(device.tree()));
    let values = read
        .iter()
        .flat_map(|object| &object.properties)
        .filter(|(_, value)| value.as_ref().is_ok_and(|bytes| !bytes.is_empty()))
        .count();
    assert!(values > 50, "only {values} properties read back a value");
}

#[test]
fn object_count_is_the_tree_the_factory_builds() {
    let expected = factory_built().len();
    assert_eq!(realistic::OBJECT_COUNT, expected);
}

#[test]
fn the_buffer_constants_are_the_ones_that_object_count_derives() {
    let derived = oca_codegen::derive(factory_built().len());
    assert_eq!(
        (realistic::SESSION_BUFFER, realistic::DEVICE_BUFFER),
        (derived.session, derived.device)
    );
}

/// A `const` assertion, not a run-time one: nothing here is a fact discovered while the
/// test ran, and a compile error is the earliest place to learn that a description grew a
/// `buffers:` block nobody meant to add.
#[test]
fn a_description_that_states_no_sizes_forces_neither_constant() {
    const { assert!(!realistic::SESSION_BUFFER_FORCED && !realistic::DEVICE_BUFFER_FORCED) }
}

/// The generated `SESSION_BUFFER` is far below `RECOMMENDED_SESSION_BUFFER`, and that is
/// the point of deriving it — see ADR-0007 on why 64 KiB is AES70.js's batching cap rather
/// than a measurement.
#[test]
fn the_derived_session_buffer_is_smaller_than_the_host_default() {
    const { assert!(realistic::SESSION_BUFFER < oca_device::RECOMMENDED_SESSION_BUFFER) }
}

/// The number the conformance harness compares a run's largest observed `PduSize` against.
/// It is emitted rather than recomputed in a shell script, so the gate and the derivation
/// cannot drift apart (issue #13).
#[test]
fn the_pdu_budget_is_half_the_session_buffer() {
    assert_eq!(
        realistic::SESSION_PDU_BUDGET,
        oca_codegen::pdu_budget(realistic::SESSION_BUFFER)
    );
    const { assert!(realistic::SESSION_PDU_BUDGET * 2 == realistic::SESSION_BUFFER) }
}

fn query(tree: &mut ObjectTree<'_>, target: ONo, method: MethodId, count: u8) -> Vec<u8> {
    let command = Ocp1Command::new(true, Handle::new(1), target, method, Ocp1Parameters::EMPTY);
    let mut parameters = Vec::new();
    let outcome = tree
        .dispatch(
            SessionId::new(1),
            &command,
            &mut DiscardEvents,
            &mut [0; 128],
            &mut parameters,
        )
        .completed()
        .unwrap();
    assert_eq!(
        (outcome.status, outcome.param_count),
        (OcaStatus::Ok, count)
    );
    parameters
}

fn assert_channel_controls(tree: &mut ObjectTree<'_>) {
    let recursive = query(tree, ONO_ROOT_BLOCK, MethodId::new(3, 6), 1);
    let mut reader = Reader::new(&recursive);
    let recursive: Vec<_> = (0..reader.read_u16().unwrap())
        .map(|_| OcaBlockMember::decode(&mut reader).unwrap())
        .collect();
    reader.expect_exhausted().unwrap();

    assert_eq!(recursive.len(), 18);
    for (ono, owner, role) in [
        (5007, 4096, b"\0\x05Sends".as_slice()),
        (5008, 5007, b"\0\x05Aux 1"),
        (5009, 5008, b"\0\x05Level"),
        (5010, 5008, b"\0\x06Assign"),
    ] {
        let member = recursive
            .iter()
            .find(|member| member.member_object_identification.o_no == ono)
            .unwrap();
        assert_eq!(member.container_object_number, owner);
        assert_eq!(query(tree, ONo::new(ono), MethodId::new(1, 5), 1), role);
    }
    assert_eq!(
        query(tree, ONo::new(5010), MethodId::new(4, 1), 3),
        [0, 1, 0, 1, 0, 2]
    );

    for (owner, gain, mute, pan, gain_range, state, pan_range, midpoint_gain) in [
        (
            4096,
            5001,
            5002,
            5005,
            [-6.0_f32, -72.0, 9.0],
            2,
            [-0.25_f32, -0.75, 0.5],
            -4.5_f32,
        ),
        (
            4100,
            5003,
            5004,
            5006,
            [0.0, -99.0, 15.0],
            1,
            [0.0, -1.0, 1.0],
            -3.0,
        ),
    ] {
        let direct = query(tree, ONo::new(owner), MethodId::new(3, 5), 1);
        let mut reader = Reader::new(&direct);
        let direct: Vec<_> = (0..reader.read_u16().unwrap())
            .map(|_| OcaObjectIdentification::decode(&mut reader).unwrap())
            .collect();
        reader.expect_exhausted().unwrap();

        for (ono, leaf, role) in [
            (gain, 5, &b"\x00\x04Gain"[..]),
            (mute, 2, &b"\x00\x0bSignal Mute"[..]),
            (pan, 6, &b"\x00\x0bPan Balance"[..]),
        ] {
            let member = direct.iter().find(|member| member.o_no == ono).unwrap();
            assert_eq!(
                member.class_identification.class_id,
                ClassId::new(&[1, 1, 1, leaf])
            );
            assert!(recursive.contains(&OcaBlockMember {
                member_object_identification: *member,
                container_object_number: owner,
            }));
            assert_eq!(query(tree, ONo::new(ono), MethodId::new(1, 5), 1), role);
        }
        assert_eq!(
            query(tree, ONo::new(gain), MethodId::new(4, 1), 3),
            gain_range.map(f32::to_be_bytes).concat()
        );
        assert_eq!(query(tree, ONo::new(mute), MethodId::new(4, 1), 1), [state]);
        assert_eq!(
            query(tree, ONo::new(pan), MethodId::new(4, 1), 3),
            pan_range.map(f32::to_be_bytes).concat()
        );
        assert_eq!(
            query(tree, ONo::new(pan), MethodId::new(4, 3), 3),
            midpoint_gain.to_be_bytes().repeat(3)
        );
    }
}

#[test]
fn controllers_discover_each_channel_control_in_both_trees() {
    let spec = DeviceSpec::from_path(DESCRIPTION).unwrap();
    oca_factory::with_device(&spec, |device| assert_channel_controls(device.tree_mut())).unwrap();
    with_generated_device(|device| assert_channel_controls(device.tree_mut()));
}

#[test]
fn the_generated_value_classes_match_the_factory_and_fit_the_wire_buffers() {
    use oca_device::{Device, DeviceBuffers, SubscriptionRegistry};
    use oca_generated_tree::backed_values;

    let spec = DeviceSpec::from_yaml_str(include_str!(
        "../../oca-factory/examples/backed-values.yaml"
    ))
    .unwrap();
    let expected = oca_factory::with_device(&spec, |device| objects(device.tree())).unwrap();

    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut owned = backed_values::DeviceObjects::new(&registry);
    let mut borrowed = owned.as_mut_array();
    let mut nodes = backed_values::NODES;
    let mut storage = backed_values::STORAGE;
    let buffers = DeviceBuffers::split(&mut storage).unwrap();
    let wire_string_bytes = spec.text_value_capacity() + 2;
    assert!(buffers.events.len() >= wire_string_bytes + 5);
    assert!(buffers.outbound.len() >= wire_string_bytes + 26);
    assert!(oca_codegen::pdu_budget(backed_values::SESSION_BUFFER) >= wire_string_bytes + 27);
    let device = Device::build(&mut nodes, &mut borrowed, &registry, buffers).unwrap();
    assert_eq!(objects(device.tree()), expected);
}

#[test]
fn generated_sensors_reject_a_byte_limit_below_the_current_reading() {
    use oca_device::{Device, DeviceBuffers, SubscriptionRegistry};
    use oca_generated_tree::backed_values;

    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut owned = backed_values::DeviceObjects::new(&registry);
    let mut borrowed = owned.as_mut_array();
    let mut nodes = backed_values::NODES;
    let mut storage = backed_values::STORAGE;
    let buffers = DeviceBuffers::split(&mut storage).unwrap();
    let mut device = Device::build(&mut nodes, &mut borrowed, &registry, buffers).unwrap();
    let tree = device.tree_mut();

    for (ono, bytes) in [(4101, 10_u16), (4102, 35)] {
        let target = ONo::new(ono);
        for (limit, expected) in [
            (bytes - 1, OcaStatus::ParameterOutOfRange),
            (bytes, OcaStatus::Ok),
        ] {
            let input = limit.to_be_bytes();
            let command = Ocp1Command::new(
                true,
                Handle::new(1),
                target,
                MethodId::new(5, 3),
                Ocp1Parameters::new(1, &input).unwrap(),
            );
            let outcome = tree
                .dispatch(
                    SessionId::new(1),
                    &command,
                    &mut DiscardEvents,
                    &mut [0; 128],
                    &mut Vec::new(),
                )
                .completed()
                .unwrap();
            assert_eq!(outcome.status, expected);
        }
        assert_eq!(
            query(tree, target, MethodId::new(5, 2), 1),
            bytes.to_be_bytes()
        );
    }
}
