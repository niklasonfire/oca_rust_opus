//! What this factory knows about each supported class: its name, and the property keys
//! it accepts in a YAML object entry.
//!
//! This is the working set from `docs/adr/0001-crate-architecture.md` — the classes
//! `oca-classes` actually implements a concrete, instantiable struct for. Extending the
//! factory to a new class means adding one entry here and one builder in
//! [`crate::validate`].

/// Every class name this factory accepts in an object's `class:` field.
pub(crate) const KNOWN_CLASSES: &[&str] = &[
    "OcaBlock",
    "OcaSwitch",
    "OcaTemperatureSensor",
    "OcaDynamics",
    "OcaGain",
    "OcaMute",
    "OcaPanBalance",
    "OcaDelay",
    "OcaFrequencyActuator",
    "OcaFloat32Actuator",
    "OcaFloat32Sensor",
    "OcaBooleanSensor",
    "OcaStringSensor",
    "OcaJsonSensor",
    "OcaJsonActuator",
];

/// `OcaSwitch`'s accepted YAML property keys.
pub(crate) const SWITCH_PROPERTIES: &[&str] =
    &["positions", "initial_position", "position_enabled"];

/// `OcaTemperatureSensor`'s accepted YAML property keys.
pub(crate) const TEMPERATURE_SENSOR_PROPERTIES: &[&str] =
    &["initial_reading", "reading_min", "reading_max"];

/// `OcaGain`'s accepted YAML property keys.
pub(crate) const GAIN_PROPERTIES: &[&str] = &["initial_gain", "gain_min", "gain_max"];

/// `OcaMute`'s accepted YAML property keys.
pub(crate) const MUTE_PROPERTIES: &[&str] = &["initial_state"];

/// `OcaPanBalance`'s accepted YAML property keys.
pub(crate) const PAN_BALANCE_PROPERTIES: &[&str] = &[
    "initial_position",
    "position_min",
    "position_max",
    "midpoint_gain",
];

/// `OcaDynamics`'s accepted YAML property keys.
pub(crate) const DYNAMICS_PROPERTIES: &[&str] = &[
    "function",
    "ratio",
    "threshold",
    "attack_time",
    "release_time",
    "hold_time",
    "dynamic_gain_ceiling",
    "dynamic_gain_floor",
    "knee_parameter",
    "slope",
    "detector_law",
    "threshold_presentation_units",
];

/// `OcaBlock` has no configurable scalar properties in this factory — only `objects:`,
/// `role:` and `ono:`, which every object shares.
pub(crate) const BLOCK_PROPERTIES: &[&str] = &[];
