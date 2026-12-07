//! Object-tree construction rules and block enumeration.

mod support;

use oca_core::{
    Node, ObjectTree, OcaObject, Role, SessionId, TreeError, METHOD_GET_ACTION_OBJECTS,
    METHOD_GET_ACTION_OBJECTS_RECURSIVE,
};
use oca_types::{ONo, OcaStatus, ONO_ROOT_BLOCK};
use support::*;

const SESSION: SessionId = SessionId::new(1);

/// Builds a tree from a set of objects and returns the construction result.
macro_rules! try_build {
    ($($object:expr),+ $(,)?) => {{
        let mut objects: [&mut dyn OcaObject; count!($($object),+)] = [$($object),+];
        let mut nodes = [Node::UNSET; count!($($object),+)];
        ObjectTree::build(&mut nodes, &mut objects).map(|_| ())
    }};
}

macro_rules! count {
    ($head:expr) => { 1 };
    ($head:expr, $($tail:expr),+) => { 1 + count!($($tail),+) };
}

// ---------------------------------------------------------------------------------
// Construction-time validation
// ---------------------------------------------------------------------------------

#[test]
fn accepts_a_well_formed_device() {
    let mut manager = TestManager::new(ONo::new(4), "SubscriptionManager");
    let mut block = TestBlock::root_block();
    let mut sub = TestBlock::new(ONo::new(4096), "SubBlock", ONO_ROOT_BLOCK);
    let mut switch = TestSwitch::new(ONo::new(4097), "Gain", ONo::new(4096), true);
    assert_eq!(
        try_build!(&mut manager, &mut block, &mut sub, &mut switch),
        Ok(())
    );
}

#[test]
fn rejects_a_device_with_no_root_block() {
    let mut switch = TestSwitch::new(ONo::new(4096), "Gain", ONO_ROOT_BLOCK, true);
    assert_eq!(try_build!(&mut switch), Err(TreeError::MissingRootBlock));
}

#[test]
fn rejects_a_reserved_object_number_on_an_application_object() {
    let mut block = TestBlock::root_block();
    // 4095 is the last reserved number; AES70.js's CheckTree asserts >= 4096.
    let mut switch = TestSwitch::new(ONo::new(4095), "Gain", ONO_ROOT_BLOCK, true);
    assert_eq!(
        try_build!(&mut block, &mut switch),
        Err(TreeError::ReservedObjectNumber(ONo::new(4095)))
    );

    let mut block = TestBlock::root_block();
    let mut ok = TestSwitch::new(ONo::new(4096), "Gain", ONO_ROOT_BLOCK, true);
    assert_eq!(try_build!(&mut block, &mut ok), Ok(()));
}

#[test]
fn rejects_object_number_zero_and_duplicates() {
    let mut block = TestBlock::root_block();
    let mut zero = TestSwitch::new(ONo::NONE, "Gain", ONO_ROOT_BLOCK, true);
    assert_eq!(
        try_build!(&mut block, &mut zero),
        Err(TreeError::ZeroObjectNumber { index: 1 })
    );

    let mut block = TestBlock::root_block();
    let mut a = TestSwitch::new(ONo::new(4096), "Gain", ONO_ROOT_BLOCK, true);
    let mut b = TestSwitch::new(ONo::new(4096), "Mute", ONO_ROOT_BLOCK, true);
    assert_eq!(
        try_build!(&mut block, &mut a, &mut b),
        Err(TreeError::DuplicateObjectNumber(ONo::new(4096)))
    );
}

#[test]
fn rejects_duplicate_roles_among_siblings() {
    let mut block = TestBlock::root_block();
    let mut a = TestSwitch::new(ONo::new(4096), "Gain", ONO_ROOT_BLOCK, true);
    let mut b = TestSwitch::new(ONo::new(4097), "Gain", ONO_ROOT_BLOCK, true);
    assert_eq!(
        try_build!(&mut block, &mut a, &mut b),
        Err(TreeError::DuplicateRole {
            owner: ONO_ROOT_BLOCK,
            ono: ONo::new(4097),
            role: Role::new("Gain"),
        })
    );
}

#[test]
fn accepts_the_same_role_in_different_blocks() {
    let mut block = TestBlock::root_block();
    let mut sub = TestBlock::new(ONo::new(4096), "SubBlock", ONO_ROOT_BLOCK);
    let mut a = TestSwitch::new(ONo::new(4097), "Gain", ONO_ROOT_BLOCK, true);
    let mut b = TestSwitch::new(ONo::new(4098), "Gain", ONo::new(4096), true);
    assert_eq!(
        try_build!(&mut block, &mut sub, &mut a, &mut b),
        Ok(()),
        "roles need only be unique within one block"
    );
}

#[test]
fn rejects_a_non_empty_root_block_role() {
    let mut block = TestBlock::new(ONO_ROOT_BLOCK, "Root", ONo::NONE);
    assert_eq!(
        try_build!(&mut block),
        Err(TreeError::RootBlockRoleNotEmpty)
    );
}

#[test]
fn rejects_an_empty_role_on_anything_else() {
    let mut block = TestBlock::root_block();
    let mut switch = TestSwitch::new(ONo::new(4096), "", ONO_ROOT_BLOCK, true);
    assert_eq!(
        try_build!(&mut block, &mut switch),
        Err(TreeError::EmptyRole(ONo::new(4096)))
    );
}

#[test]
fn rejects_a_root_block_with_a_container() {
    let mut block = TestBlock::new(ONO_ROOT_BLOCK, "", ONo::new(4096));
    let mut other = TestBlock::new(ONo::new(4096), "Other", ONO_ROOT_BLOCK);
    assert_eq!(
        try_build!(&mut block, &mut other),
        Err(TreeError::RootBlockHasOwner(ONo::new(4096)))
    );
}

#[test]
fn enforces_the_manager_rules() {
    // A manager must sit in the reserved range.
    let mut block = TestBlock::root_block();
    let mut bad = TestManager::new(ONo::new(4096), "Manager");
    assert_eq!(
        try_build!(&mut block, &mut bad),
        Err(TreeError::ManagerObjectNumber(ONo::new(4096)))
    );

    // ...and belong to no block (AES70-1 §10.1).
    let mut block = TestBlock::root_block();
    let mut owned = TestManager::new(ONo::new(4), "Manager");
    owned.base = oca_core::OcaRoot::new(
        owned.root().class(),
        ONo::new(4),
        Role::new("Manager"),
        ONO_ROOT_BLOCK,
        true,
    );
    assert_eq!(
        try_build!(&mut block, &mut owned),
        Err(TreeError::ManagerHasOwner(ONo::new(4)))
    );
}

#[test]
fn rejects_a_dangling_or_cyclic_container() {
    let mut block = TestBlock::root_block();
    let mut orphan = TestSwitch::new(ONo::new(4096), "Gain", ONo::new(9999), true);
    assert_eq!(
        try_build!(&mut block, &mut orphan),
        Err(TreeError::UnknownOwner {
            ono: ONo::new(4096),
            owner: ONo::new(9999),
        })
    );

    // Two blocks containing each other never reach ONo 100.
    let mut block = TestBlock::root_block();
    let mut a = TestBlock::new(ONo::new(4096), "A", ONo::new(4097));
    let mut b = TestBlock::new(ONo::new(4097), "B", ONo::new(4096));
    assert_eq!(
        try_build!(&mut block, &mut a, &mut b),
        Err(TreeError::Unrooted(ONo::new(4096)))
    );
}

#[test]
fn rejects_a_mismatched_node_array() {
    let mut block = TestBlock::root_block();
    let mut objects: [&mut dyn OcaObject; 1] = [&mut block];
    let mut nodes = [Node::UNSET; 2];
    assert_eq!(
        ObjectTree::build(&mut nodes, &mut objects).map(|_| ()),
        Err(TreeError::LengthMismatch {
            nodes: 2,
            objects: 1
        })
    );
}

// ---------------------------------------------------------------------------------
// Block enumeration
// ---------------------------------------------------------------------------------

const SUB: ONo = ONo::new(4096);
const GAIN: ONo = ONo::new(4097);
const MUTE: ONo = ONo::new(4098);
const DEEP: ONo = ONo::new(4099);

/// ```text
/// 100 root block
/// +- 4096 SubBlock
/// |  +- 4098 Mute
/// |  +- 4099 DeepBlock
/// +- 4097 Gain
/// ```
macro_rules! with_nested_device {
    (|$tree:ident, $sink:ident| $body:block) => {{
        let mut root = TestBlock::root_block();
        let mut sub = TestBlock::new(SUB, "SubBlock", ONO_ROOT_BLOCK);
        let mut gain = TestSwitch::new(GAIN, "Gain", ONO_ROOT_BLOCK, true);
        let mut mute = TestSwitch::new(MUTE, "Mute", SUB, true);
        let mut deep = TestBlock::new(DEEP, "DeepBlock", SUB);
        let mut objects: [&mut dyn OcaObject; 5] =
            [&mut root, &mut sub, &mut gain, &mut mute, &mut deep];
        let mut nodes = [Node::UNSET; 5];
        #[allow(unused_mut)]
        let mut $tree = ObjectTree::build(&mut nodes, &mut objects).expect("valid device");
        #[allow(unused_mut)]
        let mut $sink = RecordingSink::default();
        $body
    }};
}

/// Pulls the object numbers out of an `OcaList<OcaObjectIdentification>`.
fn member_onos(bytes: &[u8]) -> Vec<u32> {
    let count = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
    let mut out = Vec::with_capacity(count);
    let mut pos = 2;
    for _ in 0..count {
        out.push(u32::from_be_bytes([
            bytes[pos],
            bytes[pos + 1],
            bytes[pos + 2],
            bytes[pos + 3],
        ]));
        pos += 4;
        // String16 ClassID: u16 count, then that many u16 levels.
        let levels = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        pos += 2 + 2 * levels;
        // ClassVersion.
        pos += 2;
    }
    assert_eq!(pos, bytes.len(), "list did not consume its own bytes");
    out
}

/// Pulls `(member ONo, container ONo)` out of an `OcaList<OcaBlockMember>`.
fn recursive_members(bytes: &[u8]) -> Vec<(u32, u32)> {
    let count = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
    let mut out = Vec::with_capacity(count);
    let mut pos = 2;
    for _ in 0..count {
        let ono = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        pos += 4;
        let levels = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        pos += 2 + 2 * levels + 2;
        let container =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        pos += 4;
        out.push((ono, container));
    }
    assert_eq!(pos, bytes.len(), "list did not consume its own bytes");
    out
}

#[test]
fn get_members_returns_direct_members_only() {
    with_nested_device!(|tree, sink| {
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            ONO_ROOT_BLOCK,
            METHOD_GET_ACTION_OBJECTS,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(member_onos(&out), vec![SUB.get(), GAIN.get()]);

        // The nested block reports its own two members, not the root's.
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SUB,
            METHOD_GET_ACTION_OBJECTS,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(member_onos(&out), vec![MUTE.get(), DEEP.get()]);

        // An empty block is a bare `0x0000`, never an omitted list.
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            DEEP,
            METHOD_GET_ACTION_OBJECTS,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, vec![0x00, 0x00]);
    });
}

#[test]
fn get_members_recursive_descends_and_names_each_container() {
    with_nested_device!(|tree, sink| {
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            ONO_ROOT_BLOCK,
            METHOD_GET_ACTION_OBJECTS_RECURSIVE,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(
            recursive_members(&out),
            vec![
                (SUB.get(), ONO_ROOT_BLOCK.get()),
                (GAIN.get(), ONO_ROOT_BLOCK.get()),
                (MUTE.get(), SUB.get()),
                (DEEP.get(), SUB.get()),
            ]
        );

        // From the nested block, only its own subtree.
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SUB,
            METHOD_GET_ACTION_OBJECTS_RECURSIVE,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(
            recursive_members(&out),
            vec![(MUTE.get(), SUB.get()), (DEEP.get(), SUB.get())]
        );

        // The root block itself is never a member of anything.
        let (_, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            DEEP,
            METHOD_GET_ACTION_OBJECTS_RECURSIVE,
            &[],
        );
        assert_eq!(out, vec![0x00, 0x00]);
    });
}

#[test]
fn topology_answers_containment_questions_directly() {
    with_nested_device!(|tree, sink| {
        let _ = &mut sink;
        let topology = tree.topology();
        assert_eq!(topology.len(), 5);
        assert!(topology.contains(MUTE));
        assert!(!topology.contains(ONo::new(1)));
        assert_eq!(
            topology.root_block().unwrap().object_number(),
            ONO_ROOT_BLOCK
        );
        assert_eq!(topology.get(GAIN).unwrap().role(), Role::new("Gain"));
        assert_eq!(topology.get(GAIN).unwrap().class().name, "TestSwitch");

        assert!(topology.is_descendant_of(MUTE, ONO_ROOT_BLOCK));
        assert!(topology.is_descendant_of(MUTE, SUB));
        assert!(!topology.is_descendant_of(GAIN, SUB));
        assert!(!topology.is_descendant_of(ONO_ROOT_BLOCK, ONO_ROOT_BLOCK));
        assert!(!topology.is_descendant_of(ONo::new(1), ONO_ROOT_BLOCK));

        assert_eq!(topology.members(ONO_ROOT_BLOCK).count(), 2);
        assert_eq!(topology.members_recursive(ONO_ROOT_BLOCK).count(), 4);
    });
}

#[test]
fn managers_are_outside_the_block_tree() {
    let mut manager = TestManager::new(ONo::new(4), "SubscriptionManager");
    let mut root = TestBlock::root_block();
    let mut gain = TestSwitch::new(GAIN, "Gain", ONO_ROOT_BLOCK, true);
    let mut objects: [&mut dyn OcaObject; 3] = [&mut manager, &mut root, &mut gain];
    let mut nodes = [Node::UNSET; 3];
    let mut tree = ObjectTree::build(&mut nodes, &mut objects).expect("valid device");
    let mut sink = RecordingSink::default();

    // The manager is addressable...
    let (status, out) = invoke(
        &mut tree,
        &mut sink,
        SESSION,
        ONo::new(4),
        oca_types::MethodId::new(3, 1),
        &[],
    );
    assert_eq!(status, OcaStatus::Ok);
    assert_eq!(out, vec![0x00, 0x2a]);

    // ...but never appears in the block tree, at any depth.
    let (_, out) = invoke(
        &mut tree,
        &mut sink,
        SESSION,
        ONO_ROOT_BLOCK,
        METHOD_GET_ACTION_OBJECTS_RECURSIVE,
        &[],
    );
    assert_eq!(
        recursive_members(&out),
        vec![(GAIN.get(), ONO_ROOT_BLOCK.get())]
    );
    assert!(!tree
        .topology()
        .is_descendant_of(ONo::new(4), ONO_ROOT_BLOCK));
}

#[test]
fn explicit_object_numbers_keep_construction_order_and_resolve_forward_owners() {
    let mut root = TestBlock::root_block();
    let mut sub = TestBlock::new(DEEP, "Sub", ONO_ROOT_BLOCK);
    let mut nested = TestSwitch::new(SUB, "Nested", DEEP, true);
    let mut sibling = TestSwitch::new(MUTE, "Sibling", ONO_ROOT_BLOCK, true);
    let mut objects: [&mut dyn OcaObject; 4] = [&mut nested, &mut sub, &mut root, &mut sibling];
    let mut nodes = [Node::UNSET; 4];
    let tree = ObjectTree::build(&mut nodes, &mut objects).unwrap();
    let topology = tree.topology();
    assert_eq!(
        topology
            .members_recursive(ONO_ROOT_BLOCK)
            .map(Node::object_number)
            .collect::<Vec<_>>(),
        [SUB, DEEP, MUTE]
    );
    assert_eq!(tree.get(SUB).unwrap().root().role(), Role::new("Nested"));
    assert!(topology.is_descendant_of(SUB, DEEP));
}

#[test]
fn nested_member_wire_order_follows_construction_with_shuffled_onos() {
    const COUNT: usize = 360;
    let numbers: Vec<_> = (0..COUNT)
        .map(|index| ONo::new(4096 + (index * 37 % COUNT) as u32))
        .collect();
    let mut objects: Vec<Box<dyn OcaObject>> = vec![Box::new(TestBlock::root_block())];
    // Reverse the application objects so most owners follow their members.
    for index in (0..COUNT).rev() {
        let owner = index
            .checked_sub(1)
            .map_or(ONO_ROOT_BLOCK, |index| numbers[index / 3]);
        let role = format!("Member {index}");
        if index <= (COUNT - 2) / 3 {
            objects.push(Box::new(TestBlock::new(numbers[index], &role, owner)));
        } else {
            objects.push(Box::new(TestSwitch::new(
                numbers[index],
                &role,
                owner,
                true,
            )));
        }
    }

    let expected_list = |block, recursive| {
        let mut bytes = vec![0, 0];
        let mut count = 0u16;
        for object in &objects {
            let owner = object.owner();
            let mut parent = owner;
            while recursive && parent != block && parent != ONo::NONE {
                parent = objects
                    .iter()
                    .find(|candidate| candidate.object_number() == parent)
                    .unwrap()
                    .owner();
            }
            if parent != block {
                continue;
            }
            let class = object.class();
            bytes.extend_from_slice(&object.object_number().get().to_be_bytes());
            let levels = class.class_id.levels();
            bytes.extend_from_slice(&(levels.len() as u16).to_be_bytes());
            for level in levels {
                bytes.extend_from_slice(&level.to_be_bytes());
            }
            bytes.extend_from_slice(&class.class_version.get().to_be_bytes());
            if recursive {
                bytes.extend_from_slice(&owner.get().to_be_bytes());
            }
            count += 1;
        }
        bytes[..2].copy_from_slice(&count.to_be_bytes());
        bytes
    };

    let expected: Vec<_> = [ONO_ROOT_BLOCK, numbers[0], numbers[17]]
        .into_iter()
        .flat_map(|block| {
            [
                (
                    block,
                    METHOD_GET_ACTION_OBJECTS,
                    expected_list(block, false),
                ),
                // GetMembersRecursive and GetActionObjectsRecursive share method 3.6.
                (
                    block,
                    METHOD_GET_ACTION_OBJECTS_RECURSIVE,
                    expected_list(block, true),
                ),
            ]
        })
        .collect();

    fn borrow_object(object: &mut Box<dyn OcaObject>) -> &mut dyn OcaObject {
        &mut **object
    }
    let mut borrowed: Vec<_> = objects.iter_mut().map(borrow_object).collect();
    let mut slots = vec![Node::UNSET; borrowed.len()];
    let mut tree = ObjectTree::build(&mut slots, &mut borrowed).unwrap();
    let mut sink = RecordingSink::default();
    for (block, method, bytes) in expected {
        let command = oca_codec::Ocp1Command::new(
            true,
            oca_types::Handle::new(1),
            block,
            method,
            oca_codec::Ocp1Parameters::EMPTY,
        );
        let mut response = vec![0; bytes.len()];
        let mut writer = oca_codec::SliceWriter::new(&mut response);
        let outcome = tree
            .dispatch(SESSION, &command, &mut sink, &mut [0; 1024], &mut writer)
            .completed()
            .unwrap();
        assert_eq!(outcome.status, OcaStatus::Ok);
        assert_eq!(writer.written(), bytes, "block {block} method {method:?}");
    }
}
