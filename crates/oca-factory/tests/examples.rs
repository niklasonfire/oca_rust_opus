//! Round-trips `examples/minimal.yaml` and `examples/realistic.yaml` through
//! [`DeviceSpec::from_path`] and asserts the exact structure that comes out — including
//! every default that fires when the YAML says nothing, and the deterministic ONo
//! auto-assignment order.

use oca_factory::DeviceSpec;
use oca_factory::{
    BlockSpec, DetectorLaw, DeviceIdentity, DynamicsFunction, DynamicsSpec, GainSpec, MuteState,
    NetworkConfig, ObjectClass, ObjectSpec, PanBalanceSpec, PresentationUnit, SwitchSpec,
    TemperatureSensorSpec,
};

fn example_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

#[test]
fn minimal_example_defaults_everything_but_the_one_switch() {
    let spec = DeviceSpec::from_path(example_path("minimal.yaml")).expect("minimal.yaml is valid");

    assert_eq!(spec.identity, DeviceIdentity::default());
    assert_eq!(
        spec.network,
        NetworkConfig {
            port: 65000,
            bind_address: None,
            advertise_mdns: true,
            mdns_name: "OCA Device".to_string(),
            mdns_txt_records: Vec::new(),
        }
    );

    assert_eq!(spec.objects.len(), 1);
    let switch = &spec.objects[0];
    assert_eq!(switch.role, "Switch");
    assert_eq!(switch.ono, 4096, "first free application ONo");
    assert_eq!(
        switch.class,
        ObjectClass::Switch(SwitchSpec {
            positions: vec!["Off".to_string(), "On".to_string()],
            initial_position: 1,
            position_enabled: vec![true, true],
        })
    );
}

#[test]
fn realistic_example_parses_into_the_expected_tree() {
    let spec =
        DeviceSpec::from_path(example_path("realistic.yaml")).expect("realistic.yaml is valid");

    assert_eq!(
        spec.identity,
        DeviceIdentity {
            name: "Rack Unit 3000".to_string(),
            manufacturer: "Acme Audio".to_string(),
            model: "RU-3000".to_string(),
            version: "1.4.2".to_string(),
            serial_number: "RU3000-00042".to_string(),
            message: String::new(),
        }
    );
    assert_eq!(
        spec.network,
        NetworkConfig {
            port: 65000,
            bind_address: None,
            advertise_mdns: true,
            mdns_name: "Rack Unit 3000".to_string(),
            mdns_txt_records: Vec::new(),
        }
    );

    assert_eq!(spec.objects.len(), 4);

    // Depth-first, declaration-order auto-assignment starting at 4096.
    let channel_1 = &spec.objects[0];
    assert_eq!(channel_1.role, "Input Channel 1");
    assert_eq!(channel_1.ono, 4096);
    let ObjectClass::Block(BlockSpec {
        objects: channel_1_members,
    }) = &channel_1.class
    else {
        panic!("expected Input Channel 1 to be an OcaBlock");
    };
    assert_eq!(channel_1_members.len(), 7);
    assert_eq!(channel_1_members[0].role, "Mute");
    assert_eq!(channel_1_members[0].ono, 4097);
    assert_eq!(
        channel_1_members[0].class,
        ObjectClass::Switch(SwitchSpec {
            positions: vec!["Off".to_string(), "On".to_string()],
            initial_position: 1,
            position_enabled: vec![true, true],
        })
    );
    assert_eq!(channel_1_members[1].role, "Phantom Power");
    assert_eq!(channel_1_members[1].ono, 4098);
    assert_eq!(channel_1_members[2].role, "Compressor");
    assert_eq!(channel_1_members[2].ono, 4099);
    assert_eq!(
        channel_1_members[2].class,
        ObjectClass::Dynamics(DynamicsSpec {
            function: DynamicsFunction::Compress,
            ratio: 3.0,
            threshold: -18.0,
            attack_time: 0.01,
            release_time: 0.25,
            hold_time: 0.0,
            dynamic_gain_ceiling: 0.0,
            dynamic_gain_floor: 0.0,
            knee_parameter: 0.0,
            slope: 0.0,
            detector_law: DetectorLaw::Rms,
            threshold_presentation_units: PresentationUnit::DBu,
        })
    );

    assert_eq!(channel_1_members[3].ono, 5001);
    assert_eq!(
        channel_1_members[3].class,
        ObjectClass::Gain(GainSpec {
            initial_gain: -6.0,
            gain_min: -72.0,
            gain_max: 9.0,
        })
    );
    assert_eq!(channel_1_members[4].ono, 5002);
    assert_eq!(
        channel_1_members[4].class,
        ObjectClass::Mute(MuteState::Unmuted)
    );
    assert_eq!(channel_1_members[5].ono, 5005);
    assert_eq!(
        channel_1_members[5].class,
        ObjectClass::PanBalance(PanBalanceSpec {
            initial_position: -0.25,
            position_min: -0.75,
            position_max: 0.5,
            midpoint_gain: -4.5,
        })
    );

    let channel_2 = &spec.objects[1];
    assert_eq!(channel_2.role, "Input Channel 2");
    assert_eq!(channel_2.ono, 4100);
    let ObjectClass::Block(BlockSpec {
        objects: channel_2_members,
    }) = &channel_2.class
    else {
        panic!("expected Input Channel 2 to be an OcaBlock");
    };
    assert_eq!(channel_2_members.len(), 4);
    assert_eq!(channel_2_members[0].ono, 4101);
    assert_eq!(channel_2_members[1].ono, 5003);
    assert_eq!(
        channel_2_members[1].class,
        ObjectClass::Gain(GainSpec {
            initial_gain: 0.0,
            gain_min: -99.0,
            gain_max: 15.0,
        })
    );
    assert_eq!(channel_2_members[2].ono, 5004);
    assert_eq!(
        channel_2_members[2].class,
        ObjectClass::Mute(MuteState::Muted)
    );
    assert_eq!(channel_2_members[3].ono, 5006);
    assert_eq!(
        channel_2_members[3].class,
        ObjectClass::PanBalance(PanBalanceSpec {
            initial_position: 0.0,
            position_min: -1.0,
            position_max: 1.0,
            midpoint_gain: -3.0,
        })
    );

    let room_sensor = &spec.objects[2];
    assert_eq!(room_sensor.role, "Room Temperature");
    assert_eq!(room_sensor.ono, 4102);
    assert_eq!(
        room_sensor.class,
        ObjectClass::TemperatureSensor(TemperatureSensorSpec {
            initial_reading: 21.5,
            reading_min: -10.0,
            reading_max: 60.0,
        })
    );

    let fixed_sensor = &spec.objects[3];
    assert_eq!(fixed_sensor.role, "Fixed Room Sensor");
    assert_eq!(fixed_sensor.ono, 5000, "explicit ONo must be honoured");
    let ObjectClass::TemperatureSensor(fixed_reading) = &fixed_sensor.class else {
        panic!("expected Fixed Room Sensor to be an OcaTemperatureSensor");
    };
    assert_eq!(fixed_reading.initial_reading, 19.0);

    // No two objects, anywhere in the tree, share an ONo.
    let mut onos: Vec<u32> = all_onos(&spec.objects);
    onos.sort_unstable();
    assert_eq!(
        onos,
        [
            4096, 4097, 4098, 4099, 4100, 4101, 4102, 5000, 5001, 5002, 5003, 5004, 5005, 5006,
            5007, 5008, 5009, 5010,
        ]
    );
}

fn all_onos(objects: &[ObjectSpec]) -> Vec<u32> {
    let mut out = Vec::new();
    for object in objects {
        out.push(object.ono);
        if let ObjectClass::Block(block) = &object.class {
            out.extend(all_onos(&block.objects));
        }
    }
    out
}
