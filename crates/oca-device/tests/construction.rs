//! Construction refuses a device that would fail a conformance run three hours in.
//!
//! `ObjectTree::build` already rejects every structural violation; `Device::build` adds
//! the conformance floor on top — `OcaDeviceManager` at 1, `OcaSubscriptionManager` at 4,
//! and an `OcaBlock` at 100 — and the buffer sizes. The point of each test here is that
//! the failure is a *named error at boot*, not a mystery in the field.

use oca_classes::manual::subscription::Subscriptions;
use oca_classes::{
    OcaBlock, OcaDeviceManager, OcaSubscriptionManager, OcaSwitch, OCA_DEVICE_MANAGER,
};
use oca_core::{Node, OcaObject, OcaRoot, Role, TreeError};
use oca_device::{
    Device, DeviceBuffers, DeviceError, SubscriptionRegistry, MIN_EVENT_BUFFER,
    RECOMMENDED_DEVICE_BUFFER,
};
use oca_types::ONo;

const ROOT_BLOCK: ONo = ONo::new(100);

/// Builds a device from `objects` and reports what construction said.
macro_rules! build {
    ($registry:expr, [$($object:expr),+ $(,)?]) => {{
        let mut objects: [&mut dyn OcaObject; count!($($object),+)] = [$($object),+];
        let mut nodes = [Node::UNSET; count!($($object),+)];
        let mut storage = [0u8; RECOMMENDED_DEVICE_BUFFER];
        let buffers = DeviceBuffers::split(&mut storage).unwrap();
        Device::build(&mut nodes, &mut objects, $registry, buffers).map(|_| ())
    }};
}

macro_rules! count {
    ($head:expr) => { 1 };
    ($head:expr, $($tail:expr),+) => { 1 + count!($($tail),+) };
}

#[test]
fn the_conformance_floor_builds() {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    assert_eq!(
        build!(&registry, [&mut manager, &mut subscriptions, &mut root]),
        Ok(())
    );
}

#[test]
fn a_duplicate_role_within_a_block_is_refused() {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    let mut a = OcaSwitch::new(ONo::new(4096), Role::new("Switch"), ROOT_BLOCK, true);
    let mut b = OcaSwitch::new(ONo::new(4097), Role::new("Switch"), ROOT_BLOCK, true);

    assert!(matches!(
        build!(
            &registry,
            [&mut manager, &mut subscriptions, &mut root, &mut a, &mut b,]
        ),
        Err(DeviceError::Tree(TreeError::DuplicateRole { .. }))
    ));
}

#[test]
fn an_application_object_inside_the_reserved_range_is_refused() {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    // AES70.js's CheckTree asserts `ObjectNumber >= 4096` on every object it reaches.
    let mut reserved = OcaSwitch::new(ONo::new(200), Role::new("Switch"), ROOT_BLOCK, true);

    assert_eq!(
        build!(
            &registry,
            [&mut manager, &mut subscriptions, &mut root, &mut reserved]
        ),
        Err(DeviceError::Tree(TreeError::ReservedObjectNumber(
            ONo::new(200)
        )))
    );
}

#[test]
fn a_non_empty_root_block_role_is_refused() {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    // AES70-1 §8.3.1 reserves the empty role for the root block, and the suite's
    // `CheckPath` treats anything else as a failure.
    let mut root = OcaBlock::new(ROOT_BLOCK, Role::new("Root"), ONo::NONE, true);

    assert_eq!(
        build!(&registry, [&mut manager, &mut subscriptions, &mut root]),
        Err(DeviceError::Tree(TreeError::RootBlockRoleNotEmpty))
    );
}

#[test]
fn a_missing_manager_is_named_at_boot() {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut root = OcaBlock::root_block();
    assert_eq!(
        build!(&registry, [&mut manager, &mut root]),
        Err(DeviceError::MissingObject {
            ono: ONo::new(4),
            class: "OcaSubscriptionManager",
        })
    );
    // Without ONo 4 no notification is possible at all, which is why this is an error and
    // not a warning.
}

#[test]
fn a_reserved_object_number_holding_the_wrong_class_is_refused() {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    // A second device manager, squatting on the subscription manager's number.
    let mut squatter = OcaDeviceManager::from_root(OcaRoot::manager(
        &OCA_DEVICE_MANAGER,
        ONo::new(4),
        Role::new("Squatter"),
    ));
    let mut root = OcaBlock::root_block();

    assert_eq!(
        build!(&registry, [&mut manager, &mut squatter, &mut root]),
        Err(DeviceError::WrongClass {
            ono: ONo::new(4),
            expected: "OcaSubscriptionManager",
            found: "OcaDeviceManager",
        })
    );
}

#[test]
fn an_unusable_scratch_buffer_is_reported_rather_than_silently_truncating_responses() {
    let mut tiny = [0u8; 64];
    assert_eq!(
        DeviceBuffers::split(&mut tiny).map(|_| ()),
        Err(DeviceError::BufferTooSmall {
            role: "events",
            needed: MIN_EVENT_BUFFER,
            actual: 8,
        })
    );

    // A hand-assembled set is validated the same way.
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    let mut objects: [&mut dyn OcaObject; 3] = [&mut manager, &mut subscriptions, &mut root];
    let mut nodes = [Node::UNSET; 3];
    let (mut parameters, mut events, mut outbound) = ([0u8; 256], [0u8; 8], [0u8; 256]);
    let buffers = DeviceBuffers {
        parameters: &mut parameters,
        events: &mut events,
        outbound: &mut outbound,
    };
    assert!(matches!(
        Device::build(&mut nodes, &mut objects, &registry, buffers),
        Err(DeviceError::BufferTooSmall { role: "events", .. })
    ));
}

#[test]
fn the_recommended_buffer_always_splits() {
    let mut storage = [0u8; RECOMMENDED_DEVICE_BUFFER];
    let buffers = DeviceBuffers::split(&mut storage).unwrap();
    assert_eq!(buffers.events.len(), 1_024);
    assert_eq!(buffers.parameters.len(), 3_072);
    assert_eq!(buffers.outbound.len(), 4_096);
}
