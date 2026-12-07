//! Turning a validated [`DeviceSpec`] into a live [`Device`].
//!
//! # Why this is a closure and not a constructor
//!
//! [`Device::build`] takes `&'a mut [Node]`, `&'a mut [&'a mut dyn OcaObject]` and
//! [`DeviceBuffers<'a>`]. The runtime borrows the objects and marshalling buffers from
//! storage the caller placed somewhere with a stable address. That lets the same runtime
//! run out of `static`s on a Cortex-M (ADR-0001). Owning a `Device` alongside that storage
//! in one value would be self-referential.
//!
//! A YAML spec is dynamic, so the storage cannot be a stack array the way `oca-device`'s
//! own tests write it. It does not need to be: on `std` a `Vec<Box<dyn OcaObject>>` gives
//! every object a stable heap address that the `Vec` owns, and
//! `objects.iter_mut().map(|o| &mut **o).collect()` materialises the
//! `Vec<&mut dyn OcaObject>` the tree wants — in the same stack frame that then calls
//! [`Server::serve`](https://docs.rs/oca-net). Both `Vec`s, the `Node` scratch, the
//! marshalling buffer and the subscription registry live in [`with_device`]'s frame and are
//! dropped together when it returns. No `unsafe`, no leak, and nothing is boxed per
//! connection.
//!
//! [`OcaObject`] is object-safe — four `&self`/`&mut self` methods, no generics, no `Self`
//! return, no associated types — which is why `Box<dyn OcaObject>` works at all;
//! `oca-core`'s own `ObjectTree` already stores `&mut dyn OcaObject`, so this adds no new
//! requirement.
//!
//! # What gets built
//!
//! The AES70 conformance floor first — `OcaDeviceManager` at ONo 1 populated from the
//! spec's `device:` identity, `OcaSubscriptionManager` at ONo 4, and the root `OcaBlock` at
//! ONo 100 with the reserved empty Role — then every spec'd object at its assigned ONo, in
//! declaration order, depth-first, with its owner set to the block that contains it.

use oca_classes::manual::subscription::Subscriptions;
use oca_classes::storage::{List, Text};
use oca_classes::{
    OcaBlock, OcaBooleanSensor, OcaDelay, OcaDeviceManager, OcaDynamics, OcaFloat32Actuator,
    OcaFloat32Sensor, OcaFrequencyActuator, OcaGain, OcaJsonActuator, OcaJsonSensor, OcaMute,
    OcaPanBalance, OcaStringSensor, OcaSubscriptionManager, OcaSwitch, OcaTemperatureSensor,
};
use oca_core::{
    BackingValueCache, Node, ObjectTree, OcaObject, PropertyBacking, Role, MAX_PENDING_COMMANDS,
};
use oca_device::{CommandObserver, Device, DeviceBuffers, DeviceError, SubscriptionRegistry};
use oca_types::{ONo, ONO_ROOT_BLOCK};

use crate::spec::{
    DetectorLaw, DeviceIdentity, DeviceSpec, DynamicsFunction, DynamicsSpec, ObjectClass,
    ObjectSpec, PresentationUnit, SwitchSpec, TemperatureSensorSpec,
};

/// Why a validated spec could still not be turned into a live device.
///
/// A [`DeviceSpec`] has already passed every rule in `docs/device-yaml.md`, and those rules
/// are expressed in terms of the same constants that size the storage here — [`MAX_ROLE_LEN`]
/// and `oca-classes`' `*_CAPACITY` — so in practice only [`BuildError::Runtime`] is
/// reachable. The other variants are what keeps that an observation rather than an
/// assumption: `try_from_str` and `List::push` are fallible by signature, and this enum is
/// where those `Result`s go instead of an `unwrap` that would panic a running device.
///
/// [`MAX_ROLE_LEN`]: oca_core::MAX_ROLE_LEN
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BuildError {
    /// A Role did not fit `oca-core`'s fixed-capacity [`Role`] storage.
    Role {
        /// The offending Role.
        role: String,
    },
    /// A `device:` identity string did not fit its `Text<64>` storage.
    Identity {
        /// Which field.
        field: &'static str,
    },
    /// A switch's position names did not fit their fixed-capacity list.
    Positions {
        /// The switch's Role.
        role: String,
    },
    /// A configured text or JSON value exceeded its class's storage.
    Value {
        /// The object's Role.
        role: String,
    },
    /// The device runtime refused the assembled tree.
    Runtime(DeviceError),
}

impl From<DeviceError> for BuildError {
    fn from(error: DeviceError) -> BuildError {
        BuildError::Runtime(error)
    }
}

impl core::fmt::Display for BuildError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BuildError::Role { role } => {
                write!(
                    f,
                    "the role {role:?} does not fit this device's Role storage"
                )
            }
            BuildError::Identity { field } => write!(
                f,
                "the device:{field} string does not fit OcaDeviceManager's text storage"
            ),
            BuildError::Positions { role } => write!(
                f,
                "the switch {role:?} has more positions than OcaSwitch can store"
            ),
            BuildError::Value { role } => {
                write!(f, "the value for {role:?} exceeds its class storage")
            }
            BuildError::Runtime(error) => write!(f, "the device runtime refused the tree: {error}"),
        }
    }
}

impl core::error::Error for BuildError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            BuildError::Runtime(error) => Some(error),
            _ => None,
        }
    }
}

/// Builds the device `spec` describes, runs `body` against it, and tears it down.
///
/// Everything the device borrows lives in this function's frame; `body` is where a caller
/// puts whatever needs the device alive — `Server::serve(device)` for the `spawn` command,
/// a tree walk for `validate`, or a scripted exchange in a test.
///
/// # Errors
///
/// [`BuildError`] if a spec value does not fit the class storage backing it, or if the
/// runtime refuses the assembled tree (a duplicate Role, a missing manager, …).
pub fn with_device<R>(
    spec: &DeviceSpec,
    body: impl FnOnce(&mut Device<'_>) -> R,
) -> Result<R, BuildError> {
    with_observed_device(spec, None, body)
}

/// As [`with_device`], with a [`CommandObserver`] installed for the device's whole life.
///
/// The observer has to be supplied here rather than from inside `body`, because
/// [`Device::observe`] wants a reference that outlives the device — and every reference
/// created inside `body` is younger than it, by construction.
///
/// # Errors
///
/// As [`with_device`].
pub fn with_observed_device<R>(
    spec: &DeviceSpec,
    observer: Option<&dyn CommandObserver>,
    body: impl FnOnce(&mut Device<'_>) -> R,
) -> Result<R, BuildError> {
    let registry = SubscriptionRegistry::for_tree(spec.object_count());
    assemble(
        spec,
        &registry,
        observer,
        &mut [],
        MAX_PENDING_COMMANDS,
        body,
    )
}

pub(crate) fn with_backed_device<R>(
    spec: &DeviceSpec,
    backings: &mut [(ONo, Box<dyn PropertyBacking + Send>)],
    pending_capacity: usize,
    body: impl FnOnce(&mut Device<'_>) -> R,
) -> Result<R, BuildError> {
    let registry = SubscriptionRegistry::for_tree(spec.object_count());
    assemble(spec, &registry, None, backings, pending_capacity, body)
}

/// The half of [`with_device`] that runs with the registry's lifetime named.
///
/// `'r` has to be a *parameter* rather than an inferred region. `Device::build` wants
/// `&'a mut [&'a mut dyn OcaObject]`, whose elaborated element type is
/// `&'a mut (dyn OcaObject + 'a)` — and `&mut T` is invariant in `T`, so the trait object's
/// own lifetime bound is forced to be `'a`, the borrow of the `Vec`. If the objects' bound
/// were inferred it would unify with that borrow, and the `Vec` would then be a value whose
/// type names a loan of itself: dropping it would require the loan to still be live. Naming
/// `'r` here breaks the cycle — it strictly outlives every local, so the trait objects
/// simply *shorten* to the borrow region, which is a plain unsizing coercion.
fn assemble<'r, R>(
    spec: &DeviceSpec,
    registry: &'r SubscriptionRegistry,
    observer: Option<&'r dyn CommandObserver>,
    backings: &mut [(ONo, Box<dyn PropertyBacking + Send>)],
    pending_capacity: usize,
    body: impl FnOnce(&mut Device<'_>) -> R,
) -> Result<R, BuildError> {
    // Declaration order is drop order reversed, and everything below borrows from something
    // above it: the objects borrow the registry, the tree borrows the objects and the node
    // scratch, and the runtime borrows the marshalling buffer. Moving any of these lines
    // past another is a borrow-check error, not a subtle bug.
    let count = spec.object_count();
    let text_capacity = spec.text_value_capacity();
    let mut storage = vec![0u8; buffer_bytes(count, text_capacity)];
    let mut nodes = vec![Node::UNSET; count];

    // The three mandatory objects come first so that a device is conformant before a single
    // line of YAML has been consulted.
    let mut objects: Vec<Box<dyn OcaObject + 'r>> = Vec::with_capacity(count);
    objects.push(Box::new(device_manager(&spec.identity)?));
    objects.push(Box::new(OcaSubscriptionManager::new(Subscriptions::new(
        registry,
    ))));
    objects.push(Box::new(OcaBlock::root_block()));
    push_members(&spec.objects, ONO_ROOT_BLOCK, &mut objects)?;
    debug_assert_eq!(objects.len(), count);

    // The `Vec<Box<..>>` owns the objects; this is the borrowed view of it the tree wants,
    // and it lives exactly as long as the `Device` built from it.
    let mut borrowed: Vec<&mut dyn OcaObject> = objects
        .iter_mut()
        .map(|object| -> &mut dyn OcaObject { &mut **object })
        .collect();
    let mut baseline_cache = (!backings.is_empty()).then(|| {
        // Leave room for several large values alongside scalar baselines.
        let capacity = if text_capacity == 0 {
            0
        } else {
            4 * (text_capacity + 2)
        };
        Box::new(BackingValueCache::with_byte_capacity(
            u16::try_from(capacity).unwrap_or(u16::MAX),
        ))
    });
    let mut borrowed_backings: Vec<(ONo, &mut dyn PropertyBacking)> = backings
        .iter_mut()
        .map(|(ono, backing)| (*ono, &mut **backing as &mut dyn PropertyBacking))
        .collect();
    let buffers = DeviceBuffers::split(&mut storage)?;
    let tree = if pending_capacity == MAX_PENDING_COMMANDS {
        ObjectTree::build(&mut nodes, &mut borrowed)
    } else {
        ObjectTree::build_with_pending_capacity(&mut nodes, &mut borrowed, pending_capacity)
    }
    .map_err(DeviceError::from)?;
    let mut device = Device::from_tree(tree, registry, buffers)?;
    if let Some(cache) = baseline_cache.as_deref_mut() {
        device
            .tree_mut()
            .set_backings_with_cache(&mut borrowed_backings, cache);
    }
    if let Some(observer) = observer {
        device.observe(observer);
    }
    Ok(body(&mut device))
}

/// How much marshalling scratch a device of `count` objects needs.
///
/// [`DeviceBuffers::split`] gives 3/8 of this to response parameters, and the largest
/// response an AES70 device produces is `GetActionObjectsRecursive` on the root block: one
/// `OcaBlockMember` per object, which is 4 + 2 + (2 × ClassID depth) + 2 + 4 bytes — under
/// 32 for every class in this factory's working set. Rounding that to 128 bytes of total
/// buffer per object leaves the parameter region roughly 48 bytes per object, and the floor
/// keeps a small device comfortable.
fn buffer_bytes(count: usize, text_bytes: usize) -> usize {
    // OcaString's prefix, PropertyID, and PropertyChangeType must all fit the 1/8 event region.
    oca_device::RECOMMENDED_DEVICE_BUFFER
        .max(count.saturating_mul(128))
        .max(8 * (text_bytes + 7))
}

/// The `OcaDeviceManager` at ONo 1, carrying the spec's `device:` identity.
fn device_manager(identity: &DeviceIdentity) -> Result<OcaDeviceManager, BuildError> {
    let mut manager = OcaDeviceManager::new();
    manager.device_name = text(&identity.name, "name")?;
    manager.serial_number = text(&identity.serial_number, "serial_number")?;
    manager.message = text(&identity.message, "message")?;
    manager.device_revision_id = text(&identity.version, "version")?;
    // `GetManufacturer` and `GetProduct` answer out of `identity`, not out of the scalar
    // properties above — see `oca_classes::manual::device`.
    manager.identity.manufacturer_name = text(&identity.manufacturer, "manufacturer")?;
    manager.identity.brand_name = text(&identity.manufacturer, "manufacturer")?;
    manager.identity.product_name = text(&identity.model, "model")?;
    manager.identity.model_id = text(&identity.model, "model")?;
    manager.identity.revision_level = text(&identity.version, "version")?;
    // AES70-2024 on the wire, matching what the advertisement publishes as `protovers`.
    manager.oca_version = 4;
    manager.control_enabled = true;
    Ok(manager)
}

fn text<const N: usize>(value: &str, field: &'static str) -> Result<Text<N>, BuildError> {
    Text::try_from_str(value).map_err(|_| BuildError::Identity { field })
}

fn role(value: &str) -> Result<Role, BuildError> {
    Role::try_new(value).map_err(|_| BuildError::Role {
        role: value.to_owned(),
    })
}

/// Appends `members` (and, for blocks, everything beneath them) owned by `owner`.
fn push_members<'r>(
    members: &[ObjectSpec],
    owner: ONo,
    out: &mut Vec<Box<dyn OcaObject + 'r>>,
) -> Result<(), BuildError> {
    for member in members {
        let ono = ONo::new(member.ono);
        let role = role(&member.role)?;
        let text_value = |value: &str| {
            Text::<{ oca_classes::manual::value::VALUE_TEXT_CAPACITY }>::try_from_str(value)
                .map_err(|_| BuildError::Value {
                    role: member.role.clone(),
                })
        };
        match &member.class {
            ObjectClass::Block(block) => {
                out.push(Box::new(OcaBlock::new(ono, role, owner, true)));
                push_members(&block.objects, ono, out)?;
            }
            ObjectClass::Switch(switch) => {
                out.push(Box::new(build_switch(
                    ono,
                    role,
                    owner,
                    switch,
                    &member.role,
                )?));
            }
            ObjectClass::TemperatureSensor(sensor) => {
                out.push(Box::new(build_sensor(ono, role, owner, sensor)));
            }
            ObjectClass::Dynamics(dynamics) => {
                out.push(Box::new(build_dynamics(ono, role, owner, dynamics)));
            }
            ObjectClass::Gain(spec) => {
                let mut gain = OcaGain::new(ono, role, owner, true);
                gain.gain = spec.initial_gain;
                gain.gain_min = spec.gain_min;
                gain.gain_max = spec.gain_max;
                gain.base.base.enabled = true;
                out.push(Box::new(gain));
            }
            ObjectClass::Mute(state) => {
                let mut mute = OcaMute::new(ono, role, owner, true);
                mute.state = match state {
                    crate::MuteState::Muted => oca_types::OcaMuteState::Muted,
                    crate::MuteState::Unmuted => oca_types::OcaMuteState::Unmuted,
                };
                mute.base.base.enabled = true;
                out.push(Box::new(mute));
            }
            ObjectClass::PanBalance(spec) => {
                let mut pan = OcaPanBalance::new(ono, role, owner, true)
                    .with_midpoint_gain(spec.midpoint_gain);
                pan.position = spec.initial_position;
                pan.position_min = spec.position_min;
                pan.position_max = spec.position_max;
                pan.base.base.enabled = true;
                out.push(Box::new(pan));
            }
            ObjectClass::Delay(spec) => {
                let mut object = OcaDelay::new(ono, role, owner, true);
                object.delay_time = spec.initial;
                object.delay_time_min = spec.min;
                object.delay_time_max = spec.max;
                object.base.base.enabled = true;
                out.push(Box::new(object));
            }
            ObjectClass::FrequencyActuator(spec) => {
                let mut object = OcaFrequencyActuator::new(ono, role, owner, true);
                object.frequency = spec.initial;
                object.frequency_min = spec.min;
                object.frequency_max = spec.max;
                object.base.base.enabled = true;
                out.push(Box::new(object));
            }
            ObjectClass::Float32Actuator(spec) => {
                let mut object = OcaFloat32Actuator::new(ono, role, owner, true);
                object.setting = spec.initial;
                object.setting_min = spec.min;
                object.setting_max = spec.max;
                object.base.base.base.enabled = true;
                out.push(Box::new(object));
            }
            ObjectClass::Float32Sensor(spec) => {
                let mut object = OcaFloat32Sensor::new(ono, role, owner, true);
                object.reading = spec.initial;
                object.reading_min = spec.min;
                object.reading_max = spec.max;
                enable_basic_sensor(&mut object.base);
                out.push(Box::new(object));
            }
            ObjectClass::BooleanSensor(reading) => {
                let mut object = OcaBooleanSensor::new(ono, role, owner, true);
                object.reading = *reading;
                enable_basic_sensor(&mut object.base);
                out.push(Box::new(object));
            }
            ObjectClass::StringSensor(spec) => {
                let mut object = OcaStringSensor::new(ono, role, owner, true);
                object.reading = text_value(&spec.initial)?;
                object.max_len = spec.max_len;
                enable_basic_sensor(&mut object.base);
                out.push(Box::new(object));
            }
            ObjectClass::JsonSensor(spec) => {
                let mut object = OcaJsonSensor::new(ono, role, owner, true);
                object.value = text_value(&spec.initial)?;
                object.max_len = spec.max_len;
                enable_basic_sensor(&mut object.base);
                out.push(Box::new(object));
            }
            ObjectClass::JsonActuator(spec) => {
                let mut object =
                    OcaJsonActuator::new(ono, role, owner, true).with_max_len(spec.max_len);
                object.value = text_value(&spec.initial)?;
                object.base.base.base.enabled = true;
                out.push(Box::new(object));
            }
        }
    }
    Ok(())
}

fn enable_basic_sensor(sensor: &mut oca_classes::OcaBasicSensor) {
    sensor.base.reading_state = oca_types::OcaSensorReadingState::Valid;
    sensor.base.base.enabled = true;
}

/// An `OcaSwitch` with its positions applied.
///
/// `PositionMax` is the one bound [`OcaSwitch::new`] cannot get right: how many positions
/// this switch has is a fact about the YAML, so the class can only seed a range of one
/// position and leave the real count to the builder. Leaving the seed in place would not be
/// cosmetic — AES70.js's `PropertyChanges` test writes `GetPosition`'s reported maximum back
/// to `Position`, so an under-reported maximum makes every position above the first
/// untestable.
fn build_switch(
    ono: ONo,
    role: Role,
    owner: ONo,
    spec: &SwitchSpec,
    label: &str,
) -> Result<OcaSwitch, BuildError> {
    let mut switch = OcaSwitch::new(ono, role, owner, true);
    let mut names: List<Text<32>, 16> = List::new();
    for name in &spec.positions {
        names
            .push(Text::try_from_str(name).map_err(|_| BuildError::Positions {
                role: label.to_owned(),
            })?)
            .map_err(|_| BuildError::Positions {
                role: label.to_owned(),
            })?;
    }
    let mut flags: List<bool, 16> = List::new();
    for enabled in &spec.position_enabled {
        flags.push(*enabled).map_err(|_| BuildError::Positions {
            role: label.to_owned(),
        })?;
    }
    switch.position = spec.initial_position;
    switch.position_max = u16::try_from(spec.positions.len()).unwrap_or(u16::MAX);
    switch.position_names = names;
    switch.position_enable_flags = flags;
    switch.base.base.enabled = true;
    Ok(switch)
}

/// An `OcaTemperatureSensor` reporting a valid reading within the spec'd range.
fn build_sensor(
    ono: ONo,
    role: Role,
    owner: ONo,
    spec: &TemperatureSensorSpec,
) -> OcaTemperatureSensor {
    let mut sensor = OcaTemperatureSensor::new(ono, role, owner, true);
    sensor.reading = spec.initial_reading;
    sensor.reading_min = spec.reading_min;
    sensor.reading_max = spec.reading_max;
    sensor.base.reading_state = oca_types::OcaSensorReadingState::Valid;
    sensor.base.base.enabled = true;
    sensor
}

/// An `OcaDynamics` with its processing parameters applied.
///
/// Only what the YAML carries: [`OcaDynamics::new`] already seeds every `*_min`/`*_max` with
/// the parameter's physically sensible operating range, and the conformance suite
/// round-trips a three-valued property through the bounds the object itself reports — so a
/// second copy of those numbers here could only ever drift from the class that answers with
/// them.
fn build_dynamics(ono: ONo, role: Role, owner: ONo, spec: &DynamicsSpec) -> OcaDynamics {
    let mut dynamics = OcaDynamics::new(ono, role, owner, true);
    dynamics.function = match spec.function {
        DynamicsFunction::None => oca_types::OcaDynamicsFunction::None,
        DynamicsFunction::Compress => oca_types::OcaDynamicsFunction::Compress,
        DynamicsFunction::Limit => oca_types::OcaDynamicsFunction::Limit,
        DynamicsFunction::Expand => oca_types::OcaDynamicsFunction::Expand,
        DynamicsFunction::Gate => oca_types::OcaDynamicsFunction::Gate,
    };
    dynamics.detector_law = match spec.detector_law {
        DetectorLaw::None => oca_types::OcaLevelDetectionLaw::None,
        DetectorLaw::Rms => oca_types::OcaLevelDetectionLaw::Rms,
        DetectorLaw::Peak => oca_types::OcaLevelDetectionLaw::Peak,
    };
    dynamics.threshold_presentation_units = match spec.threshold_presentation_units {
        PresentationUnit::DBu => oca_types::OcaPresentationUnit::DBu,
        PresentationUnit::DBv => oca_types::OcaPresentationUnit::DBv,
        PresentationUnit::V => oca_types::OcaPresentationUnit::V,
    };

    dynamics.ratio = spec.ratio;
    dynamics.threshold = oca_codec::OcaDBr {
        value: spec.threshold,
        r#ref: 0.0,
    };
    dynamics.attack_time = spec.attack_time;
    dynamics.release_time = spec.release_time;
    dynamics.hold_time = spec.hold_time;
    dynamics.dynamic_gain_ceiling = spec.dynamic_gain_ceiling;
    dynamics.dynamic_gain_floor = spec.dynamic_gain_floor;
    dynamics.knee_parameter = spec.knee_parameter;
    dynamics.slope = spec.slope;
    dynamics.base.base.enabled = true;
    dynamics
}
