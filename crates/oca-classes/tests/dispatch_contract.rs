//! Exercise the numbered interfaces declared by the Stack on a device with
//! one instance of each concrete control class.

mod support;

use oca_classes::manual::subscription::{SubscriptionGeneration, Subscriptions};
use oca_classes::{
    OcaBlock, OcaBooleanSensor, OcaDelay, OcaDeviceManager, OcaDynamics, OcaFloat32Actuator,
    OcaFloat32Sensor, OcaFrequencyActuator, OcaGain, OcaJsonActuator, OcaJsonSensor, OcaMute,
    OcaPanBalance, OcaStringSensor, OcaSubscriptionManager, OcaSwitch, OcaTemperatureSensor,
};
use oca_codec::generated::OcaEvent;
use oca_codec::{Encode, OcaBlob, Ocp1Command, Ocp1Parameters, SliceWriter};
use oca_core::{ClassDef, Node, ObjectTree, OcaObject, Outcome, Role};
use oca_types::{
    EventId, Handle, MethodId, ONo, OcaNotificationDeliveryMode, OcaStatus, ONO_ROOT_BLOCK,
    ONO_SUBSCRIPTION_MANAGER,
};
use support::{RecordingSink, RecordingStore, StoreCall, SESSION};

fn with_device(test: impl FnOnce(&mut ObjectTree<'_>, &RecordingStore)) {
    let store = RecordingStore::default();
    let mut device = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&store));
    let mut root = OcaBlock::root_block();

    macro_rules! worker {
        ($ty:ident, $number:literal, $role:literal) => {
            &mut $ty::new(ONo::new($number), Role::new($role), ONO_ROOT_BLOCK, true)
        };
    }

    let mut nodes = [Node::UNSET; 18];
    let mut objects: [&mut dyn OcaObject; 18] = [
        &mut device,
        &mut subscriptions,
        &mut root,
        worker!(OcaBlock, 4101, "Group"),
        worker!(OcaBooleanSensor, 4102, "Ready"),
        worker!(OcaDelay, 4103, "Alignment"),
        worker!(OcaDynamics, 4104, "Limiter"),
        worker!(OcaFloat32Actuator, 4105, "Adjust"),
        worker!(OcaFloat32Sensor, 4106, "Meter"),
        worker!(OcaFrequencyActuator, 4107, "Frequency"),
        worker!(OcaGain, 4108, "Trim"),
        worker!(OcaJsonActuator, 4109, "Config"),
        worker!(OcaJsonSensor, 4110, "Telemetry"),
        worker!(OcaMute, 4111, "Mute"),
        worker!(OcaPanBalance, 4112, "Pan"),
        worker!(OcaStringSensor, 4113, "Status"),
        worker!(OcaSwitch, 4114, "Source"),
        worker!(OcaTemperatureSensor, 4115, "Temperature"),
    ];
    let mut tree = ObjectTree::build(&mut nodes, &mut objects).expect("valid device");
    test(&mut tree, &store);
}

fn targets(tree: &ObjectTree<'_>) -> Vec<(ONo, &'static ClassDef)> {
    tree.iter()
        .map(|object| (object.root().object_number(), object.class()))
        .collect()
}

fn lineage(class: &'static ClassDef) -> impl Iterator<Item = &'static ClassDef> {
    std::iter::successors(Some(class), |current| current.parent)
}

fn dispatch(
    tree: &mut ObjectTree<'_>,
    target: ONo,
    method: MethodId,
    parameters: Ocp1Parameters<'_>,
) -> Outcome {
    let command = Ocp1Command::new(true, Handle::new(37), target, method, parameters);
    let mut events = RecordingSink::default();
    let mut scratch = [0; 1024];
    let mut response = [0; 4096];
    tree.dispatch(
        SESSION,
        &command,
        &mut events,
        &mut scratch,
        &mut SliceWriter::new(&mut response),
    )
    .completed()
    .expect("the fixture has no deferred property backings")
}

#[test]
fn declared_methods_are_addressable_through_the_entire_class_chain() {
    with_device(|tree, _| {
        for (target, class) in targets(tree) {
            for defining in lineage(class) {
                for (offset, method) in defining.methods.iter().enumerate() {
                    let id = MethodId::new(defining.def_level, (offset + 1).try_into().unwrap());
                    let result = dispatch(tree, target, id, Ocp1Parameters::EMPTY);
                    assert!(
                        !matches!(result.status, OcaStatus::BadMethod | OcaStatus::BadONo),
                        "{} cannot reach {} ({id}): {:?}",
                        class.name,
                        method.name,
                        result.status
                    );
                    if result.status == OcaStatus::Ok {
                        assert_eq!(result.param_count, method.returns, "{} {id}", class.name);
                    }
                }
            }

            // Index zero is unassigned at every definition level. It is not
            // an optional method and should receive a distinct status.
            let unassigned = dispatch(
                tree,
                target,
                MethodId::new(class.def_level, 0),
                Ocp1Parameters::EMPTY,
            );
            assert_eq!(unassigned.status, OcaStatus::BadMethod, "{}", class.name);
        }
    });
}

#[test]
fn registered_backing_properties_have_live_getters() {
    with_device(|tree, _| {
        for (target, class) in targets(tree) {
            for defining in lineage(class) {
                for property in defining.properties.iter().filter(|p| p.supports_backing) {
                    let getter = property.getter.expect("backed property has a getter");
                    let result = dispatch(tree, target, getter, Ocp1Parameters::EMPTY);
                    assert_eq!(
                        result.status,
                        OcaStatus::Ok,
                        "{} {}",
                        class.name,
                        property.name
                    );
                }
            }
        }
    });
}

#[test]
fn declared_events_reach_the_subscription_store_with_the_original_identity() {
    with_device(|tree, store| {
        for (emitter, class) in targets(tree) {
            for defining in lineage(class) {
                for (offset, event) in defining.events.iter().enumerate() {
                    let id = EventId::new(defining.def_level, (offset + 1).try_into().unwrap());
                    let mut bytes = [0; 16];
                    let mut params = SliceWriter::new(&mut bytes);
                    OcaEvent {
                        emitter_o_no: emitter.get(),
                        event_id: id,
                    }
                    .encode(&mut params)
                    .unwrap();
                    OcaNotificationDeliveryMode::Normal
                        .encode(&mut params)
                        .unwrap();
                    OcaBlob(&[]).encode(&mut params).unwrap();
                    let result = dispatch(
                        tree,
                        ONO_SUBSCRIPTION_MANAGER,
                        MethodId::new(3, 8),
                        Ocp1Parameters::new(3, params.written()).unwrap(),
                    );
                    assert_eq!(
                        result.status,
                        OcaStatus::Ok,
                        "{} {}",
                        class.name,
                        event.name
                    );
                    assert_eq!(
                        store.take(),
                        [StoreCall::AddEvent {
                            session: SESSION,
                            generation: SubscriptionGeneration::Ev2,
                            emitter,
                            event: id,
                            has_subscriber: false,
                        }]
                    );
                }
            }
        }
    });
}
