//! Spot checks at the independently sourced AES70-2:2024 model boundary.

use oca_classes::{
    OCA_BITSTRING_ACTUATOR, OCA_BLOCK, OCA_CODING_MANAGER, OCA_FILTER_ARBITRARY_CURVE,
    OCA_FILTER_PARAMETRIC, OCA_MEDIA_TRANSPORT_SESSION_AGENT, OCA_STRING_SENSOR, OCA_TASK_MANAGER,
};
use oca_types::{ClassId, MethodId};

#[test]
fn inout_parameters_occupy_one_slot_in_each_direction() {
    // AES70-2 Annex A defines Task at 3.8 and Session at 3.4 as UML inout.
    let task = &OCA_TASK_MANAGER.methods[7];
    assert_eq!((task.name, task.params, task.returns), ("AddTask", 1, 1));
    let session = &OCA_MEDIA_TRANSPORT_SESSION_AGENT.methods[3];
    assert_eq!(
        (session.name, session.params, session.returns),
        ("AddSession", 1, 1)
    );
}

#[test]
fn class_registry_uses_aes70_2024_identifiers() {
    assert_eq!(OCA_CODING_MANAGER.class_id, ClassId::new(&[1, 3, 12]));
    assert_eq!(
        OCA_BITSTRING_ACTUATOR.class_id,
        ClassId::new(&[1, 1, 1, 1, 13])
    );
}

#[test]
fn compatible_names_and_different_accessor_casing_keep_their_ids() {
    assert!(OCA_BLOCK.methods[5]
        .aliases
        .contains(&"GetMembersRecursive"));
    assert!(OCA_STRING_SENSOR.methods[0].aliases.contains(&"GetString"));
    assert!(OCA_FILTER_PARAMETRIC.methods[4].aliases.contains(&"GetQ"));
    assert!(OCA_FILTER_PARAMETRIC.methods[5].aliases.contains(&"SetQ"));

    // The Annex spells the property InBandGain and the methods GetInbandGain
    // and SetInbandGain at 4.7 and 4.8, respectively.
    let property = &OCA_FILTER_PARAMETRIC.properties[3];
    assert_eq!(property.name, "InBandGain");
    assert_eq!(property.getter, Some(MethodId::new(4, 7)));
    assert_eq!(property.setter, Some(MethodId::new(4, 8)));
}

#[test]
fn transfer_function_is_one_structured_input() {
    // The published AES70-2 class description lists SetTransferFunction
    // (4.2) with one OcaTransferFunction argument.
    let set = &OCA_FILTER_ARBITRARY_CURVE.methods[1];
    assert_eq!(
        (set.name, set.params, set.returns),
        ("SetTransferFunction", 1, 0)
    );
}
