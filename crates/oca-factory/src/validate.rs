//! Turns a [`RawDocument`] into a [`DeviceSpec`], or into every reason it can't.
//!
//! # Why this never stops at the first error
//!
//! Every check below records a [`ValidationError`] and keeps going, using a placeholder or
//! a default so the rest of the tree can still be walked. [`build`] only decides `Ok` vs
//! `Err` once it has looked at everything — the placeholders themselves are never visible
//! to a caller, because a non-empty error list always wins.
//!
//! # Why ONo assignment needs two passes over the tree
//!
//! Auto-assigned object numbers must never collide with an explicit one written anywhere
//! in the file — including one declared *after* the object being auto-assigned. That is
//! only knowable once the whole tree has been seen, so [`collect_explicit_onos`] walks it
//! once, first, purely to build the reserved set; [`build_objects`] then walks it a second
//! time to do everything else, consulting that set as it hands out numbers.

use std::collections::HashMap;

use oca_classes::manual::value::{validate_text, DEFAULT_MAX_LEN, VALUE_TEXT_CAPACITY};
use oca_classes::{
    OcaDelay, OcaFloat32Actuator, OcaFloat32Sensor, OcaFrequencyActuator, OcaPanBalance,
};
use oca_net::server::DEFAULT_PORT;
use serde_json::{Map, Value};
use serde_saphyr::{Location, Spanned};

use crate::classes::{
    BLOCK_PROPERTIES, DYNAMICS_PROPERTIES, GAIN_PROPERTIES, KNOWN_CLASSES, MUTE_PROPERTIES,
    PAN_BALANCE_PROPERTIES, SWITCH_PROPERTIES, TEMPERATURE_SENSOR_PROPERTIES,
};
use crate::error::{SourcePosition, ValidationError};
use crate::raw::{RawBuffers, RawDevice, RawDocument, RawNetwork, RawObject};
use crate::spec::{
    BlockSpec, BufferOverrides, DetectorLaw, DeviceIdentity, DynamicsFunction, DynamicsSpec,
    Float32ValueSpec, GainSpec, NetworkConfig, ObjectClass, ObjectSpec, PanBalanceSpec,
    PresentationUnit, StringValueSpec, SwitchSpec, TemperatureSensorSpec,
};
use crate::suggest::did_you_mean;
use crate::DeviceSpec;

/// Lowest object number available to application objects (AES70 reserves 1..=4095).
const FIRST_APPLICATION_ONO: u32 = 4096;
/// Longest a `Role` can be, in UTF-8 bytes.
const MAX_ROLE_BYTES: usize = oca_core::MAX_ROLE_LEN;
/// Longest an identity string (`device:` block field) can be.
///
/// The manager's text properties and the identity fields behind `GetManufacturer` and
/// `GetProduct` share a limit, so validation reports the same capacity for each field.
const MAX_IDENTITY_TEXT_BYTES: usize = oca_classes::OcaDeviceManager::DEVICE_NAME_CAPACITY;
const _: () = assert!(
    MAX_IDENTITY_TEXT_BYTES == oca_classes::manual::device::IDENTITY_TEXT
        && MAX_IDENTITY_TEXT_BYTES == oca_classes::OcaDeviceManager::MESSAGE_CAPACITY,
    "OcaDeviceManager's text properties and DeviceIdentity's fields no longer share a capacity; \
     `device:` validation now needs one limit per destination"
);
/// Longest one switch position name can be.
const MAX_POSITION_NAME_BYTES: usize = oca_classes::OcaSwitch::POSITION_NAMES_ITEM_CAPACITY;
/// Most positions one switch can have.
const MAX_POSITIONS: usize = oca_classes::OcaSwitch::POSITION_NAMES_CAPACITY;
/// Longest a DNS-SD instance name may be: one DNS label, RFC 6763 §4.1.1.
const MAX_MDNS_NAME_BYTES: usize = 63;

/// Converts a parser [`Location`] into the plain `(line, column)` pair
/// [`ValidationError`] carries, or `None` when the parser could not attribute one — always
/// true for values inside a `#[serde(flatten)]` bag; see `raw`'s module docs.
fn loc(location: &Location) -> Option<SourcePosition> {
    if *location == Location::UNKNOWN {
        None
    } else {
        Some((location.line(), location.column()))
    }
}

/// A human label for an object, from whatever of its `role`/`class` fields parsed —
/// used so an error about a missing or invalid field can still say *which* object it is
/// about.
fn object_label(raw: &RawObject) -> String {
    let role = raw
        .role
        .as_ref()
        .map(|r| r.value.as_str())
        .filter(|s| !s.is_empty());
    let class = raw.class.as_ref().map(|c| c.value.as_str());
    match (role, class) {
        (Some(role), Some(class)) => format!("\"{role}\" ({class})"),
        (Some(role), None) => format!("\"{role}\""),
        (None, Some(class)) => format!("<no role> ({class})"),
        (None, None) => "<no role>".to_string(),
    }
}

/// Reports one [`ValidationError`] per key left in `extra` after a class's known
/// properties have been [`take`]n out of it — i.e. every key the file used that this
/// crate does not recognise here.
fn check_unknown_keys(
    extra: &Map<String, Value>,
    known: &[&str],
    path: &str,
    label: &str,
    context: &str,
    errors: &mut Vec<ValidationError>,
) {
    for key in extra.keys() {
        let mut err =
            ValidationError::new(path, label, format!("unknown field `{key}` in {context}"));
        err = match did_you_mean(key, known.iter().copied()) {
            Some(suggestion) => err.help(format!("did you mean `{suggestion}`?")),
            None if known.is_empty() => err.help(format!("{context} has no configurable fields")),
            None => err.help(format!("expected one of: {}", known.join(", "))),
        };
        errors.push(err);
    }
}

/// Removes `key` from `extra` and deserializes it as `T`, recording a [`ValidationError`]
/// and returning `None` if the value is the wrong shape. Used for every class-specific
/// property, which is why a wrong-typed property never aborts parsing the rest of the
/// object: this always returns a usable `Option`, never a hard error.
fn take<T: serde::de::DeserializeOwned>(
    extra: &mut Map<String, Value>,
    key: &str,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> Option<T> {
    let value = extra.remove(key)?;
    match serde_json::from_value::<T>(value) {
        Ok(parsed) => Some(parsed),
        Err(err) => {
            errors.push(ValidationError::new(
                path,
                label,
                format!("`{key}` has the wrong type: {err}"),
            ));
            None
        }
    }
}

/// Where an explicit ONo was first seen, for a duplicate's error message.
struct FirstUse {
    path: String,
    label: String,
    location: Option<SourcePosition>,
}

/// Checks one explicit `ono:` value's range, independent of whether it collides with
/// another one. `Ok` only for a value legal to assign — `>= 4096` and `<= u32::MAX`.
fn validate_ono_value(value: i64) -> Result<u32, String> {
    if value == 0 {
        Err(
            "ONo 0 is reserved (it means \"no object\") and can never be assigned to an object"
                .to_string(),
        )
    } else if value < 0 {
        Err(format!(
            "ONo {value} is negative; object numbers are unsigned"
        ))
    } else if value <= 4095 {
        Err(format!(
            "ONo {value} is in the range 1-4095, reserved for standard managers and future AES70 use"
        ))
    } else if value > i64::from(u32::MAX) {
        Err(format!(
            "ONo {value} exceeds the maximum object number {}",
            u32::MAX
        ))
    } else {
        // The branches above have already excluded everything outside 4096..=u32::MAX, so
        // this conversion cannot fail; `try_from` is how we say that to the type system
        // instead of asserting it with an `#[allow]` over a lossy cast.
        u32::try_from(value).map_err(|_| format!("ONo {value} is not a valid object number"))
    }
}

/// First pass: walks the whole tree purely to find every valid explicit `ono:`, so
/// auto-assignment can avoid all of them regardless of where in the file they appear.
/// Reports out-of-range and duplicate ONos as it goes; a duplicate's second occurrence is
/// reported, not inserted, so the first occurrence stays the one auto-assignment avoids.
fn collect_explicit_onos(
    objects: &[RawObject],
    path_prefix: &str,
    taken: &mut HashMap<u32, FirstUse>,
    errors: &mut Vec<ValidationError>,
) {
    for (index, raw) in objects.iter().enumerate() {
        let path = format!("{path_prefix}objects[{index}]");
        let label = object_label(raw);
        if let Some(spanned) = &raw.ono {
            match validate_ono_value(spanned.value) {
                Ok(value) => {
                    if let Some(first) = taken.get(&value) {
                        let mut message = format!(
                            "ONo {value} is already used by {} ({})",
                            first.label, first.path
                        );
                        if let Some((line, column)) = first.location {
                            message.push_str(&format!(" (line {line}, column {column})"));
                        }
                        errors.push(
                            ValidationError::new(path.clone(), label.clone(), message)
                                .at(loc(&spanned.referenced))
                                .help("choose a different ONo, or omit `ono:` to auto-assign one"),
                        );
                    } else {
                        taken.insert(
                            value,
                            FirstUse {
                                path: path.clone(),
                                label: label.clone(),
                                location: loc(&spanned.referenced),
                            },
                        );
                    }
                }
                Err(message) => {
                    errors.push(
                        ValidationError::new(path.clone(), label.clone(), message)
                            .at(loc(&spanned.referenced))
                            .help("omit `ono:` to auto-assign one, or use a value >= 4096"),
                    );
                }
            }
        }
        collect_explicit_onos(&raw.objects, &format!("{path}."), taken, errors);
    }
}

/// Hands out the next free object number `>= 4096`, marking it used so later calls (and
/// the explicit ONos [`collect_explicit_onos`] already reserved) never collide with it.
///
/// Running the 32-bit object-number space dry needs every number from 4096 to `u32::MAX`
/// to be spoken for, so it is unreachable in practice — but it is still reachable *from a
/// file*, and this module never stops at a problem it can report. Exhaustion therefore
/// records a [`ValidationError`] and yields a placeholder number like every other failed
/// check; the non-empty error list keeps that placeholder out of the caller's hands.
fn next_auto_ono(
    cursor: &mut u32,
    taken: &mut HashMap<u32, FirstUse>,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> u32 {
    while taken.contains_key(cursor) {
        let Some(next) = cursor.checked_add(1) else {
            errors.push(
                ValidationError::new(
                    path,
                    label,
                    format!(
                        "no object number left to auto-assign: every ONo from {FIRST_APPLICATION_ONO} to {} is already taken",
                        u32::MAX
                    ),
                )
                .help("this description has more objects than AES70 has object numbers"),
            );
            return u32::MAX;
        };
        *cursor = next;
    }
    let assigned = *cursor;
    taken.insert(
        assigned,
        FirstUse {
            path: path.to_string(),
            label: label.to_string(),
            location: None,
        },
    );
    *cursor = cursor.saturating_add(1);
    assigned
}

/// Second pass: builds the actual [`ObjectSpec`] tree, validating role, class and
/// class-specific properties, and resolving every object's final ONo (explicit or
/// auto-assigned) along the way.
fn build_objects(
    raws: Vec<RawObject>,
    path_prefix: &str,
    taken: &mut HashMap<u32, FirstUse>,
    cursor: &mut u32,
    errors: &mut Vec<ValidationError>,
) -> Vec<ObjectSpec> {
    let mut roles_seen: HashMap<String, (String, Option<SourcePosition>)> = HashMap::new();
    let mut out = Vec::with_capacity(raws.len());

    for (index, raw) in raws.into_iter().enumerate() {
        let path = format!("{path_prefix}objects[{index}]");
        let label = object_label(&raw);

        let role_value = match &raw.role {
            None => {
                errors.push(
                    ValidationError::new(
                        path.clone(),
                        label.clone(),
                        "missing required field `role`",
                    )
                    .help("every object needs a `role:` that is unique among its siblings"),
                );
                None
            }
            Some(spanned) => {
                if spanned.value.trim().is_empty() {
                    errors.push(
                        ValidationError::new(
                            path.clone(),
                            label.clone(),
                            "empty Role — AES70 reserves the empty role for the root block",
                        )
                        .at(loc(&spanned.referenced))
                        .help("give this object a non-empty role, unique among its siblings"),
                    );
                } else if spanned.value.len() > MAX_ROLE_BYTES {
                    errors.push(
                        ValidationError::new(
                            path.clone(),
                            label.clone(),
                            format!(
                                "role is {} bytes long; the longest a Role can be is {MAX_ROLE_BYTES}",
                                spanned.value.len()
                            ),
                        )
                        .at(loc(&spanned.referenced)),
                    );
                } else if let Some((first_path, first_location)) = roles_seen.get(&spanned.value) {
                    let mut message = format!(
                        "duplicate Role \"{}\" — already used by {first_path}",
                        spanned.value
                    );
                    if let Some((line, column)) = first_location {
                        message.push_str(&format!(" (line {line}, column {column})"));
                    }
                    errors.push(
                        ValidationError::new(path.clone(), label.clone(), message)
                            .at(loc(&spanned.referenced))
                            .help("give each object a role that is unique among its siblings"),
                    );
                } else {
                    roles_seen.insert(
                        spanned.value.clone(),
                        (path.clone(), loc(&spanned.referenced)),
                    );
                }
                Some(spanned.value.clone())
            }
        };

        let class_name = match &raw.class {
            None => {
                errors.push(
                    ValidationError::new(
                        path.clone(),
                        label.clone(),
                        "missing required field `class`",
                    )
                    .help(format!("known classes: {}", KNOWN_CLASSES.join(", "))),
                );
                None
            }
            Some(spanned) => {
                if KNOWN_CLASSES.contains(&spanned.value.as_str()) {
                    Some(spanned.value.clone())
                } else {
                    let mut err = ValidationError::new(
                        path.clone(),
                        label.clone(),
                        format!("unknown class `{}`", spanned.value),
                    )
                    .at(loc(&spanned.referenced));
                    err = match did_you_mean(&spanned.value, KNOWN_CLASSES.iter().copied()) {
                        Some(suggestion) => err.help(format!("did you mean `{suggestion}`?")),
                        None => err.help(format!("known classes: {}", KNOWN_CLASSES.join(", "))),
                    };
                    errors.push(err);
                    None
                }
            }
        };

        let ono = match &raw.ono {
            Some(spanned) => match validate_ono_value(spanned.value) {
                Ok(value) => value,
                Err(_) => next_auto_ono(cursor, taken, &path, &label, errors),
            },
            None => next_auto_ono(cursor, taken, &path, &label, errors),
        };

        if !raw.objects.is_empty() && class_name.as_deref() != Some("OcaBlock") {
            errors.push(ValidationError::new(
                path.clone(),
                label.clone(),
                format!(
                    "`objects:` is only valid on OcaBlock; {} cannot contain nested objects",
                    class_name.as_deref().unwrap_or("this class")
                ),
            ));
        }

        let class_spec = match class_name.as_deref() {
            Some("OcaBlock") => Some(build_block(
                raw.extra,
                raw.objects,
                &path,
                &label,
                taken,
                cursor,
                errors,
            )),
            Some("OcaSwitch") => Some(build_switch(raw.extra, &path, &label, errors)),
            Some("OcaTemperatureSensor") => {
                Some(build_temperature_sensor(raw.extra, &path, &label, errors))
            }
            Some("OcaDynamics") => Some(build_dynamics(raw.extra, &path, &label, errors)),
            Some("OcaGain") => Some(build_gain(raw.extra, &path, &label, errors)),
            Some("OcaMute") => Some(build_mute(raw.extra, &path, &label, errors)),
            Some("OcaPanBalance") => Some(build_pan_balance(raw.extra, &path, &label, errors)),
            Some("OcaDelay") => Some(ObjectClass::Delay(build_float_value(
                raw.extra,
                ["initial_delay_time", "delay_time_min", "delay_time_max"],
                [
                    OcaDelay::DEFAULT_DELAY_TIME_MIN,
                    OcaDelay::DEFAULT_DELAY_TIME_MAX,
                ],
                true,
                &path,
                &label,
                errors,
            ))),
            Some("OcaFrequencyActuator") => {
                Some(ObjectClass::FrequencyActuator(build_float_value(
                    raw.extra,
                    ["initial_frequency", "frequency_min", "frequency_max"],
                    [
                        OcaFrequencyActuator::DEFAULT_FREQUENCY_MIN,
                        OcaFrequencyActuator::DEFAULT_FREQUENCY_MAX,
                    ],
                    true,
                    &path,
                    &label,
                    errors,
                )))
            }
            Some("OcaFloat32Actuator") => Some(ObjectClass::Float32Actuator(build_float_value(
                raw.extra,
                ["initial_setting", "setting_min", "setting_max"],
                [
                    OcaFloat32Actuator::DEFAULT_SETTING_MIN,
                    OcaFloat32Actuator::DEFAULT_SETTING_MAX,
                ],
                false,
                &path,
                &label,
                errors,
            ))),
            Some("OcaFloat32Sensor") => Some(ObjectClass::Float32Sensor(build_float_value(
                raw.extra,
                ["initial_reading", "reading_min", "reading_max"],
                [
                    OcaFloat32Sensor::DEFAULT_READING_MIN,
                    OcaFloat32Sensor::DEFAULT_READING_MAX,
                ],
                false,
                &path,
                &label,
                errors,
            ))),
            Some("OcaBooleanSensor") => {
                Some(build_boolean_sensor(raw.extra, &path, &label, errors))
            }
            Some("OcaStringSensor") => Some(ObjectClass::StringSensor(build_string_value(
                raw.extra,
                "initial_reading",
                false,
                &path,
                &label,
                errors,
            ))),
            Some("OcaJsonSensor") => Some(ObjectClass::JsonSensor(build_string_value(
                raw.extra,
                "initial_value",
                true,
                &path,
                &label,
                errors,
            ))),
            Some("OcaJsonActuator") => Some(ObjectClass::JsonActuator(build_string_value(
                raw.extra,
                "initial_value",
                true,
                &path,
                &label,
                errors,
            ))),
            _ => None,
        };

        if let (Some(role_value), Some(class)) = (role_value, class_spec) {
            out.push(ObjectSpec {
                ono,
                role: role_value,
                class,
            });
        }
    }

    out
}

fn build_block(
    extra: Map<String, Value>,
    children: Vec<RawObject>,
    path: &str,
    label: &str,
    taken: &mut HashMap<u32, FirstUse>,
    cursor: &mut u32,
    errors: &mut Vec<ValidationError>,
) -> ObjectClass {
    check_unknown_keys(
        &extra,
        BLOCK_PROPERTIES,
        path,
        label,
        "class OcaBlock",
        errors,
    );
    let objects = build_objects(children, &format!("{path}."), taken, cursor, errors);
    ObjectClass::Block(BlockSpec { objects })
}

fn build_switch(
    mut extra: Map<String, Value>,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> ObjectClass {
    let positions: Vec<String> = take(&mut extra, "positions", path, label, errors)
        .unwrap_or_else(|| vec!["Off".to_string(), "On".to_string()]);

    if positions.is_empty() {
        errors.push(ValidationError::new(
            path,
            label,
            "`positions` must list at least one position",
        ));
    }
    if positions.len() > MAX_POSITIONS {
        errors.push(ValidationError::new(
            path,
            label,
            format!(
                "`positions` has {} entries; a switch can have at most {MAX_POSITIONS}",
                positions.len()
            ),
        ));
    }
    for (index, name) in positions.iter().enumerate() {
        if name.len() > MAX_POSITION_NAME_BYTES {
            errors.push(ValidationError::new(
                path,
                label,
                format!(
                    "`positions[{index}]` (\"{name}\") is {} bytes long; the longest a position name can be is {MAX_POSITION_NAME_BYTES}",
                    name.len()
                ),
            ));
        }
    }

    let initial_position: u16 =
        take(&mut extra, "initial_position", path, label, errors).unwrap_or(1);
    if !positions.is_empty()
        && (initial_position == 0 || usize::from(initial_position) > positions.len())
    {
        errors.push(
            ValidationError::new(
                path,
                label,
                format!(
                    "`initial_position` {initial_position} is out of range: `positions` has {} entr{}",
                    positions.len(),
                    if positions.len() == 1 { "y" } else { "ies" }
                ),
            )
            .help(format!("use a value from 1 to {}", positions.len())),
        );
    }

    let position_enabled: Vec<bool> = take(&mut extra, "position_enabled", path, label, errors)
        .unwrap_or_else(|| vec![true; positions.len()]);
    if !position_enabled.is_empty() && position_enabled.len() != positions.len() {
        errors.push(ValidationError::new(
            path,
            label,
            format!(
                "`position_enabled` has {} entries but `positions` has {}",
                position_enabled.len(),
                positions.len()
            ),
        ));
    }

    check_unknown_keys(
        &extra,
        SWITCH_PROPERTIES,
        path,
        label,
        "class OcaSwitch",
        errors,
    );

    ObjectClass::Switch(SwitchSpec {
        positions,
        initial_position,
        position_enabled,
    })
}

fn build_temperature_sensor(
    mut extra: Map<String, Value>,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> ObjectClass {
    let reading_min: f32 = take(&mut extra, "reading_min", path, label, errors).unwrap_or(-50.0);
    let reading_max: f32 = take(&mut extra, "reading_max", path, label, errors).unwrap_or(100.0);
    if reading_max < reading_min {
        errors.push(ValidationError::new(
            path,
            label,
            format!("`reading_max` ({reading_max}) is less than `reading_min` ({reading_min})"),
        ));
    }

    let initial_reading: f32 =
        take(&mut extra, "initial_reading", path, label, errors).unwrap_or(20.0);
    if !initial_reading.is_finite() {
        errors.push(ValidationError::new(
            path,
            label,
            "`initial_reading` must be a finite number",
        ));
    } else if reading_max >= reading_min
        && (initial_reading < reading_min || initial_reading > reading_max)
    {
        errors.push(
            ValidationError::new(
                path,
                label,
                format!(
                    "`initial_reading` {initial_reading} is outside [reading_min, reading_max] = [{reading_min}, {reading_max}]"
                ),
            )
            .help("widen reading_min/reading_max, or change initial_reading to fit"),
        );
    }

    check_unknown_keys(
        &extra,
        TEMPERATURE_SENSOR_PROPERTIES,
        path,
        label,
        "class OcaTemperatureSensor",
        errors,
    );

    ObjectClass::TemperatureSensor(TemperatureSensorSpec {
        initial_reading,
        reading_min,
        reading_max,
    })
}

fn take_finite_f32(
    extra: &mut Map<String, Value>,
    key: &str,
    default: f32,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> f32 {
    match take::<f32>(extra, key, path, label, errors) {
        None => default,
        Some(value) if value.is_finite() => value,
        Some(value) => {
            errors.push(ValidationError::new(
                path,
                label,
                format!("`{key}` ({value}) must be a finite number"),
            ));
            default
        }
    }
}

fn build_float_value(
    mut extra: Map<String, Value>,
    keys: [&str; 3],
    defaults: [f32; 2],
    nonnegative: bool,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> Float32ValueSpec {
    let [initial_key, min_key, max_key] = keys;
    let min = take_finite_f32(&mut extra, min_key, defaults[0], path, label, errors);
    let max = take_finite_f32(&mut extra, max_key, defaults[1], path, label, errors);
    if nonnegative && min < 0.0 {
        errors.push(ValidationError::new(
            path,
            label,
            format!("`{min_key}` must be nonnegative"),
        ));
    }
    let initial_default = if min <= max {
        0.0_f32.clamp(min, max)
    } else {
        0.0
    };
    let initial = take_finite_f32(
        &mut extra,
        initial_key,
        initial_default,
        path,
        label,
        errors,
    );
    if min > max {
        errors.push(ValidationError::new(
            path,
            label,
            format!("`{max_key}` must be at least `{min_key}`"),
        ));
    } else if !(min..=max).contains(&initial) {
        errors.push(ValidationError::new(
            path,
            label,
            format!("`{initial_key}` must be in [{min}, {max}]"),
        ));
    }
    check_unknown_keys(&extra, &keys, path, label, label, errors);
    Float32ValueSpec { initial, min, max }
}

fn build_boolean_sensor(
    mut extra: Map<String, Value>,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> ObjectClass {
    let initial = take(&mut extra, "initial_reading", path, label, errors).unwrap_or_default();
    check_unknown_keys(&extra, &["initial_reading"], path, label, label, errors);
    ObjectClass::BooleanSensor(initial)
}

fn build_string_value(
    mut extra: Map<String, Value>,
    key: &str,
    json: bool,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> StringValueSpec {
    let max_len = take(&mut extra, "max_len", path, label, errors).unwrap_or(DEFAULT_MAX_LEN);
    let initial = take(&mut extra, key, path, label, errors).unwrap_or_else(|| {
        if json {
            "null".to_owned()
        } else {
            String::new()
        }
    });
    if let Err(error) = validate_text(&initial, max_len, json) {
        let message = if error == oca_core::MethodError::BAD_FORMAT {
            format!("`{key}` must contain one valid JSON value")
        } else {
            format!("`{key}` is {} UTF-8 bytes and must fit in `max_len` ({max_len} bytes, at most {VALUE_TEXT_CAPACITY})", initial.len())
        };
        errors.push(ValidationError::new(path, label, message));
    }
    check_unknown_keys(&extra, &[key, "max_len"], path, label, label, errors);
    StringValueSpec { initial, max_len }
}

fn build_gain(
    mut extra: Map<String, Value>,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> ObjectClass {
    let gain_min = take_finite_f32(
        &mut extra,
        "gain_min",
        oca_classes::OcaGain::DEFAULT_GAIN_MIN,
        path,
        label,
        errors,
    );
    let gain_max = take_finite_f32(
        &mut extra,
        "gain_max",
        oca_classes::OcaGain::DEFAULT_GAIN_MAX,
        path,
        label,
        errors,
    );
    let default_gain = 0.0_f32.max(gain_min).min(gain_max);
    let initial_gain = take_finite_f32(
        &mut extra,
        "initial_gain",
        default_gain,
        path,
        label,
        errors,
    );
    if gain_max < gain_min {
        errors.push(ValidationError::new(
            path,
            label,
            format!("`gain_max` ({gain_max}) is less than `gain_min` ({gain_min})"),
        ));
    } else if !(gain_min..=gain_max).contains(&initial_gain) {
        errors.push(ValidationError::new(
            path,
            label,
            format!("`initial_gain` ({initial_gain}) is outside [{gain_min}, {gain_max}]"),
        ));
    }

    check_unknown_keys(
        &extra,
        GAIN_PROPERTIES,
        path,
        label,
        "class OcaGain",
        errors,
    );
    ObjectClass::Gain(GainSpec {
        initial_gain,
        gain_min,
        gain_max,
    })
}

fn build_pan_balance(
    mut extra: Map<String, Value>,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> ObjectClass {
    let min = OcaPanBalance::DEFAULT_POSITION_MIN;
    let max = OcaPanBalance::DEFAULT_POSITION_MAX;
    let position_min = take_finite_f32(&mut extra, "position_min", min, path, label, errors);
    let position_max = take_finite_f32(&mut extra, "position_max", max, path, label, errors);
    let default_position = 0.0_f32.max(position_min).min(position_max);
    let initial_position = take_finite_f32(
        &mut extra,
        "initial_position",
        default_position,
        path,
        label,
        errors,
    );
    let midpoint_gain = take_finite_f32(
        &mut extra,
        "midpoint_gain",
        OcaPanBalance::DEFAULT_MIDPOINT_GAIN,
        path,
        label,
        errors,
    );
    for (key, value) in [
        ("position_min", position_min),
        ("position_max", position_max),
    ] {
        if !(min..=max).contains(&value) {
            errors.push(ValidationError::new(
                path,
                label,
                format!("`{key}` ({value}) is outside [{min}, {max}]"),
            ));
        }
    }
    if position_min >= position_max {
        errors.push(ValidationError::new(
            path,
            label,
            format!("`position_max` ({position_max}) must be greater than `position_min` ({position_min})"),
        ));
    } else if !(position_min..=position_max).contains(&initial_position) {
        errors.push(ValidationError::new(
            path,
            label,
            format!("`initial_position` ({initial_position}) is outside [{position_min}, {position_max}]"),
        ));
    }
    check_unknown_keys(
        &extra,
        PAN_BALANCE_PROPERTIES,
        path,
        label,
        "class OcaPanBalance",
        errors,
    );
    ObjectClass::PanBalance(PanBalanceSpec {
        initial_position,
        position_min,
        position_max,
        midpoint_gain,
    })
}

fn build_mute(
    mut extra: Map<String, Value>,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> ObjectClass {
    let initial_state = take(&mut extra, "initial_state", path, label, errors).unwrap_or_default();
    check_unknown_keys(
        &extra,
        MUTE_PROPERTIES,
        path,
        label,
        "class OcaMute",
        errors,
    );
    ObjectClass::Mute(initial_state)
}

fn build_dynamics(
    mut extra: Map<String, Value>,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> ObjectClass {
    let function = take::<String>(&mut extra, "function", path, label, errors)
        .and_then(|raw| parse_dynamics_function(&raw, path, label, errors))
        .unwrap_or_default();
    let detector_law = take::<String>(&mut extra, "detector_law", path, label, errors)
        .and_then(|raw| parse_detector_law(&raw, path, label, errors))
        .unwrap_or_default();
    let threshold_presentation_units = take::<String>(
        &mut extra,
        "threshold_presentation_units",
        path,
        label,
        errors,
    )
    .and_then(|raw| parse_presentation_unit(&raw, path, label, errors))
    .unwrap_or_default();

    // 1.0, not 0.0, because `OcaDynamics` reports `Ratio` as `1.0..=100.0` and the
    // conformance suite reads that range: a device answering `GetRatio` with
    // `(0.0, 1.0, 100.0)` names a ratio its own reply says cannot exist. 1.0 is also the
    // only meaningful neutral — a compression ratio of zero is not a ratio.
    let ratio = take_finite_f32(&mut extra, "ratio", 1.0, path, label, errors);
    let threshold = take_finite_f32(&mut extra, "threshold", 0.0, path, label, errors);
    let attack_time = take_finite_f32(&mut extra, "attack_time", 0.0, path, label, errors);
    let release_time = take_finite_f32(&mut extra, "release_time", 0.0, path, label, errors);
    let hold_time = take_finite_f32(&mut extra, "hold_time", 0.0, path, label, errors);
    let dynamic_gain_ceiling =
        take_finite_f32(&mut extra, "dynamic_gain_ceiling", 0.0, path, label, errors);
    let dynamic_gain_floor =
        take_finite_f32(&mut extra, "dynamic_gain_floor", 0.0, path, label, errors);
    let knee_parameter = take_finite_f32(&mut extra, "knee_parameter", 0.0, path, label, errors);
    let slope = take_finite_f32(&mut extra, "slope", 0.0, path, label, errors);

    check_unknown_keys(
        &extra,
        DYNAMICS_PROPERTIES,
        path,
        label,
        "class OcaDynamics",
        errors,
    );

    ObjectClass::Dynamics(DynamicsSpec {
        function,
        ratio,
        threshold,
        attack_time,
        release_time,
        hold_time,
        dynamic_gain_ceiling,
        dynamic_gain_floor,
        knee_parameter,
        slope,
        detector_law,
        threshold_presentation_units,
    })
}

fn parse_dynamics_function(
    raw: &str,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> Option<DynamicsFunction> {
    const NAMES: &[&str] = &["none", "compress", "limit", "expand", "gate"];
    match raw.to_lowercase().as_str() {
        "none" => Some(DynamicsFunction::None),
        "compress" | "compressor" => Some(DynamicsFunction::Compress),
        "limit" | "limiter" => Some(DynamicsFunction::Limit),
        "expand" | "expander" => Some(DynamicsFunction::Expand),
        "gate" => Some(DynamicsFunction::Gate),
        _ => {
            let mut err = ValidationError::new(
                path,
                label,
                format!("`function` \"{raw}\" is not a known dynamics function"),
            );
            err = match did_you_mean(raw, NAMES.iter().copied()) {
                Some(suggestion) => err.help(format!("did you mean `{suggestion}`?")),
                None => err.help(format!("expected one of: {}", NAMES.join(", "))),
            };
            errors.push(err);
            None
        }
    }
}

fn parse_detector_law(
    raw: &str,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> Option<DetectorLaw> {
    const NAMES: &[&str] = &["none", "rms", "peak"];
    match raw.to_lowercase().as_str() {
        "none" => Some(DetectorLaw::None),
        "rms" => Some(DetectorLaw::Rms),
        "peak" => Some(DetectorLaw::Peak),
        _ => {
            let mut err = ValidationError::new(
                path,
                label,
                format!("`detector_law` \"{raw}\" is not a known detector law"),
            );
            err = match did_you_mean(raw, NAMES.iter().copied()) {
                Some(suggestion) => err.help(format!("did you mean `{suggestion}`?")),
                None => err.help(format!("expected one of: {}", NAMES.join(", "))),
            };
            errors.push(err);
            None
        }
    }
}

fn parse_presentation_unit(
    raw: &str,
    path: &str,
    label: &str,
    errors: &mut Vec<ValidationError>,
) -> Option<PresentationUnit> {
    const NAMES: &[&str] = &["dBu", "dBv", "V"];
    match raw.to_lowercase().as_str() {
        "dbu" => Some(PresentationUnit::DBu),
        "dbv" => Some(PresentationUnit::DBv),
        "v" | "volts" => Some(PresentationUnit::V),
        _ => {
            let mut err = ValidationError::new(
                path,
                label,
                format!(
                    "`threshold_presentation_units` \"{raw}\" is not a known presentation unit"
                ),
            );
            err = match did_you_mean(raw, NAMES.iter().copied()) {
                Some(suggestion) => err.help(format!("did you mean `{suggestion}`?")),
                None => err.help(format!("expected one of: {}", NAMES.join(", "))),
            };
            errors.push(err);
            None
        }
    }
}

fn build_identity(device: Option<RawDevice>, errors: &mut Vec<ValidationError>) -> DeviceIdentity {
    let Some(device) = device else {
        return DeviceIdentity::default();
    };
    check_unknown_keys(
        &device.extra,
        &[
            "name",
            "manufacturer",
            "model",
            "version",
            "serial_number",
            "message",
        ],
        "device",
        "device",
        "the `device:` block",
        errors,
    );
    DeviceIdentity {
        name: identity_field(device.name, "name", errors),
        manufacturer: identity_field(device.manufacturer, "manufacturer", errors),
        model: identity_field(device.model, "model", errors),
        version: identity_field(device.version, "version", errors),
        serial_number: identity_field(device.serial_number, "serial_number", errors),
        message: identity_field(device.message, "message", errors),
    }
}

fn identity_field(
    field: Option<Spanned<String>>,
    name: &str,
    errors: &mut Vec<ValidationError>,
) -> String {
    let Some(spanned) = field else {
        return String::new();
    };
    if spanned.value.len() > MAX_IDENTITY_TEXT_BYTES {
        errors.push(
            ValidationError::new(
                "device",
                "device",
                format!(
                    "`{name}` is {} bytes long; the device manager can store at most {MAX_IDENTITY_TEXT_BYTES}",
                    spanned.value.len()
                ),
            )
            .at(loc(&spanned.referenced)),
        );
    }
    spanned.value
}

fn build_network(
    network: Option<RawNetwork>,
    identity: &DeviceIdentity,
    errors: &mut Vec<ValidationError>,
) -> NetworkConfig {
    let Some(network) = network else {
        return NetworkConfig {
            mdns_name: default_mdns_name(identity),
            ..NetworkConfig::default()
        };
    };
    check_unknown_keys(
        &network.extra,
        &["port", "bind_address", "mdns", "mdns_name"],
        "network",
        "network",
        "the `network:` block",
        errors,
    );

    let port = match network.port {
        None => DEFAULT_PORT,
        // `try_from` is both the range check and the conversion, so the in-range case
        // cannot be a lossy cast asserted by an `#[allow]`.
        Some(spanned) => match u16::try_from(spanned.value) {
            Ok(port) if port != 0 => port,
            _ => {
                errors.push(
                    ValidationError::new(
                        "network",
                        "network",
                        format!("port {} is out of range 1-65535", spanned.value),
                    )
                    .at(loc(&spanned.referenced)),
                );
                DEFAULT_PORT
            }
        },
    };

    let bind_address = network.bind_address.map(|spanned| {
        if spanned.value.parse::<std::net::IpAddr>().is_err() {
            errors.push(
                ValidationError::new(
                    "network",
                    "network",
                    format!(
                        "`bind_address` \"{}\" is not a valid IP address",
                        spanned.value
                    ),
                )
                .at(loc(&spanned.referenced))
                .help("use an IPv4 address like \"0.0.0.0\" or an IPv6 address like \"::\""),
            );
        }
        spanned.value
    });

    let advertise_mdns = network.mdns.is_none_or(|spanned| spanned.value);

    let mdns_name = match network.mdns_name {
        None => default_mdns_name(identity),
        Some(spanned) => {
            if spanned.value.len() > MAX_MDNS_NAME_BYTES {
                errors.push(
                    ValidationError::new(
                        "network",
                        "network",
                        format!(
                            "`mdns_name` is {} bytes long; a DNS-SD instance name can be at most {MAX_MDNS_NAME_BYTES}",
                            spanned.value.len()
                        ),
                    )
                    .at(loc(&spanned.referenced)),
                );
            }
            spanned.value
        }
    };

    NetworkConfig {
        port,
        bind_address,
        advertise_mdns,
        mdns_name,
        mdns_txt_records: Vec::new(),
    }
}

/// Reads the `buffers:` block, checking only that each stated size is a byte count that
/// exists.
///
/// Whether a stated size is *large enough* is the generator's question, not this one's: the
/// derivation it would be compared against is a function of the object count and lives in
/// `oca-codegen` (ADR-0007). Deciding it here would put half the rule in each crate.
fn build_buffers(
    buffers: Option<RawBuffers>,
    errors: &mut Vec<ValidationError>,
) -> BufferOverrides {
    let Some(buffers) = buffers else {
        return BufferOverrides::default();
    };
    check_unknown_keys(
        &buffers.extra,
        &["session", "device", "accept_undersized"],
        "buffers",
        "buffers",
        "the `buffers:` block",
        errors,
    );

    BufferOverrides {
        session: buffer_size(buffers.session, "session", errors),
        device: buffer_size(buffers.device, "device", errors),
        accept_undersized: buffers
            .accept_undersized
            .is_some_and(|spanned| spanned.value),
    }
}

/// One `buffers:` size: a positive byte count, or `None` if it was absent or unusable.
fn buffer_size(
    field: Option<Spanned<i64>>,
    name: &str,
    errors: &mut Vec<ValidationError>,
) -> Option<usize> {
    let spanned = field?;
    match usize::try_from(spanned.value) {
        Ok(bytes) if bytes > 0 => Some(bytes),
        _ => {
            errors.push(
                ValidationError::new(
                    "buffers",
                    "buffers",
                    format!(
                        "`{name}` is {} bytes; a buffer size must be a positive byte count",
                        spanned.value
                    ),
                )
                .at(loc(&spanned.referenced))
                .help("remove the key to let the generator derive the size from the object count"),
            );
            None
        }
    }
}

fn default_mdns_name(identity: &DeviceIdentity) -> String {
    if identity.name.is_empty() {
        oca_net::discovery::DEFAULT_INSTANCE_NAME.into()
    } else {
        identity.name.clone()
    }
}

/// Builds a [`DeviceSpec`] from a parsed document, or every reason it is invalid.
pub(crate) fn build(doc: RawDocument) -> Result<DeviceSpec, Vec<ValidationError>> {
    let mut errors = Vec::new();

    if let Some(role) = &doc.role {
        if !role.value.trim().is_empty() {
            errors.push(
                ValidationError::new(
                    "",
                    "root block",
                    "the root block's Role must stay empty — AES70 reserves it for the device's single root object",
                )
                .at(loc(&role.referenced))
                .help("remove the top-level `role:` field"),
            );
        }
    }
    check_unknown_keys(
        &doc.extra,
        &["device", "network", "buffers", "role", "objects"],
        "",
        "document",
        "the top level",
        &mut errors,
    );

    let identity = build_identity(doc.device, &mut errors);
    let network = build_network(doc.network, &identity, &mut errors);
    let buffers = build_buffers(doc.buffers, &mut errors);

    let mut taken = HashMap::new();
    collect_explicit_onos(&doc.objects, "", &mut taken, &mut errors);
    let mut cursor = FIRST_APPLICATION_ONO;
    let objects = build_objects(doc.objects, "", &mut taken, &mut cursor, &mut errors);

    if errors.is_empty() {
        Ok(DeviceSpec {
            identity,
            network,
            buffers,
            objects,
        })
    } else {
        Err(errors)
    }
}
