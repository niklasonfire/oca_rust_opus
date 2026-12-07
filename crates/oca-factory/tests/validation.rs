//! One test per validation rule in `docs/device-yaml.md`, plus a check that
//! `examples/invalid.yaml` — which breaks every one of them at once — is reported as a
//! single batch of errors rather than stopping at the first.

use oca_factory::{DeviceSpec, FactoryError, ValidationError};

/// Parses `yaml` and returns the accumulated validation errors, panicking if parsing
/// failed outright or unexpectedly succeeded.
fn errors(yaml: &str) -> Vec<ValidationError> {
    match DeviceSpec::from_yaml_str(yaml) {
        Ok(spec) => panic!("expected validation errors, got a valid spec: {spec:#?}"),
        Err(FactoryError::Validation(errors)) => errors,
        Err(other) => panic!("expected FactoryError::Validation, got: {other}"),
    }
}

fn assert_any_message(errors: &[ValidationError], needle: &str) {
    assert!(
        errors.iter().any(|e| e.message.contains(needle)),
        "expected an error containing {needle:?}, got: {errors:#?}"
    );
}

fn assert_any_help(errors: &[ValidationError], needle: &str) {
    assert!(
        errors
            .iter()
            .any(|e| e.help.as_deref().is_some_and(|h| h.contains(needle))),
        "expected an error with help containing {needle:?}, got: {errors:#?}"
    );
}

#[test]
fn duplicate_roles_among_siblings_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Mute
    class: OcaSwitch
  - role: Mute
    class: OcaSwitch
"#,
    );
    assert_any_message(&errors, "duplicate Role \"Mute\"");
}

#[test]
fn empty_role_on_non_root_object_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: ""
    class: OcaSwitch
"#,
    );
    assert_any_message(&errors, "empty Role");
}

#[test]
fn missing_role_is_rejected() {
    let errors = errors(
        r#"
objects:
  - class: OcaSwitch
"#,
    );
    assert_any_message(&errors, "missing required field `role`");
}

#[test]
fn non_empty_role_on_root_block_is_rejected() {
    let errors = errors(
        r#"
role: Root
objects:
  - role: Switch
    class: OcaSwitch
"#,
    );
    assert_any_message(&errors, "root block's Role must stay empty");
}

#[test]
fn explicit_ono_in_reserved_range_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Switch
    class: OcaSwitch
    ono: 10
"#,
    );
    assert_any_message(&errors, "reserved for standard managers");
}

#[test]
fn explicit_ono_zero_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Switch
    class: OcaSwitch
    ono: 0
"#,
    );
    assert_any_message(&errors, "ONo 0 is reserved");
}

#[test]
fn duplicate_explicit_ono_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: A
    class: OcaSwitch
    ono: 5000
  - role: B
    class: OcaSwitch
    ono: 5000
"#,
    );
    assert_any_message(&errors, "ONo 5000 is already used by");
}

#[test]
fn unknown_class_name_suggests_correction() {
    let errors = errors(
        r#"
objects:
  - role: Switch
    class: OcaSwich
"#,
    );
    assert_any_message(&errors, "unknown class `OcaSwich`");
    assert_any_help(&errors, "did you mean `OcaSwitch`?");
}

#[test]
fn missing_class_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Switch
"#,
    );
    assert_any_message(&errors, "missing required field `class`");
}

#[test]
fn unknown_property_for_class_suggests_correction() {
    let errors = errors(
        r#"
objects:
  - role: Sensor
    class: OcaTemperatureSensor
    reading_ma: 5.0
"#,
    );
    assert_any_message(&errors, "unknown field `reading_ma`");
    assert_any_help(&errors, "did you mean `reading_max`?");
}

#[test]
fn unknown_property_with_no_close_match_lists_the_valid_ones() {
    let errors = errors(
        r#"
objects:
  - role: Switch
    class: OcaSwitch
    completely_unrelated_field: 1
"#,
    );
    assert_any_message(&errors, "unknown field `completely_unrelated_field`");
    assert_any_help(&errors, "positions");
}

#[test]
fn property_of_the_wrong_type_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Switch
    class: OcaSwitch
    initial_position: "first"
"#,
    );
    assert_any_message(&errors, "`initial_position` has the wrong type");
}

#[test]
fn switch_initial_position_beyond_position_count_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Switch
    class: OcaSwitch
    positions: ["Off", "On"]
    initial_position: 5
"#,
    );
    assert_any_message(&errors, "`initial_position` 5 is out of range");
    assert_any_help(&errors, "use a value from 1 to 2");
}

#[test]
fn temperature_reading_outside_bounds_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Sensor
    class: OcaTemperatureSensor
    reading_min: 0
    reading_max: 40
    initial_reading: 100
"#,
    );
    assert_any_message(&errors, "`initial_reading` 100 is outside");
}

#[test]
fn nested_objects_on_a_non_block_class_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Switch
    class: OcaSwitch
    objects:
      - role: Nested
        class: OcaSwitch
"#,
    );
    assert_any_message(&errors, "only valid on OcaBlock");
}

#[test]
fn dynamics_unknown_function_is_rejected() {
    let errors = errors(
        r#"
objects:
  - role: Comp
    class: OcaDynamics
    function: squash
"#,
    );
    assert_any_message(&errors, "not a known dynamics function");
}

#[test]
fn network_port_out_of_range_is_rejected() {
    let errors = errors(
        r#"
network:
  port: 99999
objects:
  - role: Switch
    class: OcaSwitch
"#,
    );
    assert_any_message(&errors, "port 99999 is out of range");
}

#[test]
fn network_bind_address_must_be_an_ip() {
    let errors = errors(
        r#"
network:
  bind_address: not-an-ip
objects:
  - role: Switch
    class: OcaSwitch
"#,
    );
    assert_any_message(&errors, "not a valid IP address");
}

#[test]
fn malformed_yaml_is_a_parse_error_with_a_location() {
    match DeviceSpec::from_yaml_str("objects: [this is not: valid: yaml: at all") {
        Err(FactoryError::Parse(err)) => {
            assert!(
                err.location.is_some(),
                "expected a source location: {err:?}"
            );
        }
        other => panic!("expected FactoryError::Parse, got: {other:?}"),
    }
}

#[test]
fn a_negative_buffer_size_is_rejected() {
    let errors = errors(
        r#"
buffers:
  session: -1
objects:
  - role: Switch
    class: OcaSwitch
"#,
    );
    assert_any_message(&errors, "must be a positive byte count");
}

#[test]
fn a_misspelled_buffers_key_is_rejected() {
    let errors = errors(
        r#"
buffers:
  sesion: 4096
objects:
  - role: Switch
    class: OcaSwitch
"#,
    );
    assert_any_help(&errors, "did you mean `session`?");
}

/// Whether a stated size is *large enough* is `oca-codegen`'s question — the derivation it
/// would be compared against is a function of the object count and lives there (ADR-0007).
/// A tiny size therefore parses here, and fails the build there.
#[test]
fn a_tiny_buffer_size_parses_and_is_carried_for_the_generator() {
    let spec = DeviceSpec::from_yaml_str(
        r#"
buffers:
  session: 1
  accept_undersized: true
objects:
  - role: Switch
    class: OcaSwitch
"#,
    )
    .expect("a small buffer is not a description error");
    assert_eq!(
        (spec.buffers.session, spec.buffers.accept_undersized),
        (Some(1), true)
    );
}

/// The run-time factory sizes its own scratch from the tree it is about to build, and a
/// host has no RAM budget worth overriding — so a `buffers:` block changes nothing about a
/// device `oca-factory spawn` serves.
#[test]
fn a_buffers_block_does_not_change_the_device_the_factory_builds() {
    let without = DeviceSpec::from_yaml_str(
        r#"
objects:
  - role: Switch
    class: OcaSwitch
"#,
    )
    .expect("valid");
    let with = DeviceSpec::from_yaml_str(
        r#"
buffers:
  session: 1
  accept_undersized: true
objects:
  - role: Switch
    class: OcaSwitch
"#,
    )
    .expect("valid");
    assert_eq!(without.objects, with.objects);
}

#[test]
fn invalid_example_reports_every_error_together() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("invalid.yaml");
    let errors = match DeviceSpec::from_path(&path) {
        Err(FactoryError::Validation(errors)) => errors,
        other => panic!("expected FactoryError::Validation, got: {other:?}"),
    };

    // Every rule the fixture breaks must show up — not just the first one found.
    assert_any_message(&errors, "root block's Role must stay empty");
    assert_any_message(&errors, "can store at most");
    assert_any_message(&errors, "port 99999 is out of range");
    assert_any_message(&errors, "not a valid IP address");
    assert_any_message(&errors, "`initial_position` 5 is out of range");
    assert_any_message(&errors, "duplicate Role \"Mute\"");
    assert_any_message(&errors, "unknown class `OcaSwich`");
    assert_any_message(&errors, "reserved for standard managers");
    assert_any_message(&errors, "empty Role");
    assert_any_message(&errors, "`initial_reading` 500 is outside");
    assert_any_message(&errors, "unknown field `ratio`");
    assert_any_message(&errors, "missing required field `role`");
    assert_any_message(&errors, "ONo 0 is reserved");
    assert_any_message(&errors, "not a known dynamics function");
    assert_any_message(&errors, "ONo 5000 is already used by");

    assert!(
        errors.len() >= 15,
        "expected at least 15 accumulated errors, got {}: {errors:#?}",
        errors.len()
    );
}

#[test]
fn gain_rejects_reversed_nonfinite_and_out_of_range_configuration() {
    let errors = errors(
        r#"
objects:
  - role: Reversed
    class: OcaGain
    gain_min: 5.0
    gain_max: 2.0
  - role: Nonfinite
    class: OcaGain
    gain_min: -1e39
    gain_max: 1e39
  - role: Outside
    class: OcaGain
    gain_min: -30.0
    gain_max: -10.0
    initial_gain: 0.0
"#,
    );
    assert_any_message(&errors, "`gain_max` (2) is less than `gain_min` (5)");
    assert_any_message(&errors, "`gain_min` (-inf) must be a finite number");
    assert_any_message(&errors, "`gain_max` (inf) must be a finite number");
    assert_any_message(&errors, "`initial_gain` (0) is outside [-30, -10]");
}

#[test]
fn gain_clamps_the_default_initial_value_to_the_configured_range() {
    let spec = DeviceSpec::from_yaml_str(
        r#"
objects:
  - role: Attenuation
    class: OcaGain
    gain_max: -10.0
  - role: Boost
    class: OcaGain
    gain_min: 3.0
"#,
    )
    .unwrap();

    for (object, expected) in spec.objects.iter().zip([-10.0, 3.0]) {
        let oca_factory::ObjectClass::Gain(gain) = &object.class else {
            panic!("expected Gain");
        };
        assert_eq!(gain.initial_gain, expected);
    }
}

#[test]
fn mute_rejects_unknown_initial_state() {
    let errors = errors(
        r#"
objects:
  - role: Mute
    class: OcaMute
    initial_state: bypassed
"#,
    );
    assert_any_message(&errors, "`initial_state`");
    assert_any_message(&errors, "expected `muted` or `unmuted`");
}

#[test]
fn pan_balance_rejects_invalid_bounds_position_and_midpoint_gain() {
    let errors = errors(
        r#"
objects:
  - role: Too wide
    class: OcaPanBalance
    position_min: -1.25
    position_max: 1.25
  - role: Equal bounds
    class: OcaPanBalance
    position_min: 0.25
    position_max: 0.25
  - role: Reversed bounds
    class: OcaPanBalance
    position_min: 0.5
    position_max: -0.5
  - role: Below range
    class: OcaPanBalance
    position_min: -0.5
    initial_position: -0.75
  - role: Above range
    class: OcaPanBalance
    position_max: 0.5
    initial_position: 0.75
  - role: Nonfinite
    class: OcaPanBalance
    position_min: -1e39
    position_max: 1e39
    initial_position: -1e39
    midpoint_gain: 1e39
"#,
    );
    assert_any_message(&errors, "`position_min` (-1.25) is outside [-1, 1]");
    assert_any_message(&errors, "`position_max` (1.25) is outside [-1, 1]");
    assert_any_message(
        &errors,
        "`position_max` (0.25) must be greater than `position_min` (0.25)",
    );
    assert_any_message(
        &errors,
        "`position_max` (-0.5) must be greater than `position_min` (0.5)",
    );
    assert_any_message(&errors, "`initial_position` (-0.75) is outside [-0.5, 1]");
    assert_any_message(&errors, "`initial_position` (0.75) is outside [-1, 0.5]");
    assert_any_message(&errors, "`position_min` (-inf) must be a finite number");
    assert_any_message(&errors, "`position_max` (inf) must be a finite number");
    assert_any_message(&errors, "`initial_position` (-inf) must be a finite number");
    assert_any_message(&errors, "`midpoint_gain` (inf) must be a finite number");
}
