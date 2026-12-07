//! The device description shared by Rust callers and the YAML parser.
//!
//! Nothing here names an `oca-classes` type. That is deliberate: this crate's job ends at
//! "here is a well-formed, internally-consistent description of a device", and the next
//! stage (spawning an actual `oca-core`/`oca-classes` object tree from it) is somebody
//! else's wiring. Keeping the boundary here means the YAML format can evolve, or even
//! grow a second front-end, without either side depending on the other's types.

/// A device description for the factory.
///
/// Construct this value directly in Rust, or load a validated description with
/// [`DeviceSpec::from_yaml_str`](crate::DeviceSpec::from_yaml_str) or
/// [`DeviceSpec::from_path`](crate::DeviceSpec::from_path). Rust callers supply their own
/// object numbers and class-specific values within the documented ranges.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceSpec {
    /// `OcaDeviceManager`'s identity properties.
    pub identity: DeviceIdentity,
    /// Transport and discovery settings.
    pub network: NetworkConfig,
    /// Buffer sizes the description states rather than leaving to be derived.
    pub buffers: BufferOverrides,
    /// The root block's direct and nested members, in the order they were declared.
    pub objects: Vec<ObjectSpec>,
}

/// How many objects a device has before its description contributes any: the AES70
/// conformance floor of `OcaDeviceManager`, `OcaSubscriptionManager` and the root
/// `OcaBlock` (`CONTEXT.md`, "Conformance floor").
pub const CONFORMANCE_FLOOR_OBJECTS: usize = 3;

impl DeviceSpec {
    /// Maximum UTF-8 bytes for a string or JSON value in this tree, or zero if absent.
    #[must_use]
    pub fn text_value_capacity(&self) -> usize {
        fn has_text(objects: &[ObjectSpec]) -> bool {
            objects.iter().any(|object| match &object.class {
                ObjectClass::Block(block) => has_text(&block.objects),
                ObjectClass::StringSensor(_)
                | ObjectClass::JsonSensor(_)
                | ObjectClass::JsonActuator(_) => true,
                _ => false,
            })
        }
        if has_text(&self.objects) {
            oca_classes::manual::value::VALUE_TEXT_CAPACITY
        } else {
            0
        }
    }

    /// How many objects this device has in total, the conformance floor included.
    ///
    /// This is the number every derived buffer size is a function of (ADR-0007), and the
    /// length of the `Node` array and the object array a
    /// [`Device`](oca_device::Device) built from this spec needs.
    #[must_use]
    pub fn object_count(&self) -> usize {
        CONFORMANCE_FLOOR_OBJECTS + count_members(&self.objects)
    }
}

/// How many objects `members` contributes, nested blocks included.
fn count_members(members: &[ObjectSpec]) -> usize {
    members
        .iter()
        .map(|member| match &member.class {
            ObjectClass::Block(block) => 1 + count_members(&block.objects),
            _ => 1,
        })
        .sum()
}

/// Buffer sizes stated by a `buffers:` block.
///
/// These exist for the build-time generator (ADR-0007), which derives both sizes from the
/// object count and lets an author with a hard RAM budget state a smaller one. **Nothing
/// here changes a device built at run time**: [`with_device`](crate::with_device) sizes its
/// scratch from the tree it is about to build, as it always has, and a host device has no
/// RAM budget worth overriding.
///
/// A stated size below the derived one fails the *build*, not the parse — the derivation
/// belongs to the generator, so the rule that compares against it does too. All this type
/// records is what the file said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BufferOverrides {
    /// `buffers.session`: bytes for one session's framing buffer.
    pub session: Option<usize>,
    /// `buffers.device`: bytes for the device's shared marshalling storage.
    pub device: Option<usize>,
    /// `buffers.accept_undersized`: the acknowledgement key that lets a stated size below
    /// the derived one through, at the price of the generated constant being marked
    /// forced.
    pub accept_undersized: bool,
}

/// Text `OcaDeviceManager` reports about the device itself.
///
/// Every field defaults to an empty string, which is a legitimate, fully-conformant
/// answer — AES70.js does not require a device to identify itself, it just renders more
/// usefully when one does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceIdentity {
    /// `OcaDeviceManager.DeviceName` (property `3.4`).
    pub name: String,
    /// `OcaManufacturer.Name`, reported by `GetManufacturer` (method `3.21`).
    pub manufacturer: String,
    /// `OcaProduct.Name`, reported by `GetProduct` (method `3.22`).
    pub model: String,
    /// `OcaDeviceManager.DeviceRevisionID` (property `3.14`) — a free-form version string;
    /// distinct from the AES70 protocol/class version, which this stack fixes.
    pub version: String,
    /// `OcaDeviceManager.SerialNumber` (property `3.2`).
    pub serial_number: String,
    /// `OcaDeviceManager.Message` (property `3.12`).
    pub message: String,
}

/// How the device listens, and whether it announces itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkConfig {
    /// TCP port OCP.1 listens on. Defaults to `65000`. Set to `0` in Rust to request
    /// an ephemeral port.
    pub port: u16,
    /// IPv4 or IPv6 address to bind to. `None` binds to `0.0.0.0`.
    pub bind_address: Option<String>,
    /// Whether to advertise the device over mDNS/DNS-SD so controllers can discover it
    /// without being told an address.
    pub advertise_mdns: bool,
    /// The mDNS/DNS-SD instance name. The YAML parser defaults to [`DeviceIdentity::name`]
    /// when set. The generic default is `"OCA Device"`.
    pub mdns_name: String,
    /// Extra DNS-SD TXT records supplied by Rust callers. The runtime generates
    /// `txtvers` and `protovers`, which are reserved.
    pub mdns_txt_records: Vec<(String, String)>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            port: oca_net::server::DEFAULT_PORT,
            bind_address: None,
            advertise_mdns: true,
            mdns_name: oca_net::discovery::DEFAULT_INSTANCE_NAME.into(),
            mdns_txt_records: Vec::new(),
        }
    }
}

/// One object in the tree: its identity plus its class-specific configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectSpec {
    /// Object number. Either given explicitly in the YAML or auto-assigned — see
    /// `docs/device-yaml.md`'s defaulting rules. Always `>= 4096`.
    pub ono: u32,
    /// The object's `Role` among its siblings. Always non-empty (empty is reserved for
    /// the implicit root block, which never appears as an [`ObjectSpec`]).
    pub role: String,
    /// The object's class and class-specific configuration.
    pub class: ObjectClass,
}

impl ObjectSpec {
    /// The AES70 class name, e.g. `"OcaSwitch"`.
    #[must_use]
    pub fn class_name(&self) -> &'static str {
        self.class.class_name()
    }
}

/// The class-specific part of an [`ObjectSpec`].
///
/// One variant per application class the factory can describe.
/// The runtime creates `OcaDeviceManager` and `OcaSubscriptionManager` at their
/// reserved object numbers.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectClass {
    /// A container of further objects. `OcaBlock` (`1.1.3`).
    Block(BlockSpec),
    /// An n-position selector. `OcaSwitch` (`1.1.1.4`).
    Switch(SwitchSpec),
    /// A single-reading Celsius sensor. `OcaTemperatureSensor` (`1.1.2.5`).
    TemperatureSensor(TemperatureSensorSpec),
    /// A compressor/limiter/expander/gate. `OcaDynamics` (`1.1.1.14`).
    Dynamics(DynamicsSpec),
    /// A gain or attenuation element. `OcaGain` (`1.1.1.5`).
    Gain(GainSpec),
    /// A signal mute and its initial state. `OcaMute` (`1.1.1.2`).
    Mute(MuteState),
    /// A pan or balance control. `OcaPanBalance` (`1.1.1.6`).
    PanBalance(PanBalanceSpec),
    /// A configured `OcaDelay`.
    Delay(Float32ValueSpec),
    /// A configured `OcaFrequencyActuator`.
    FrequencyActuator(Float32ValueSpec),
    /// A configured `OcaFloat32Actuator`.
    Float32Actuator(Float32ValueSpec),
    /// A configured `OcaFloat32Sensor`.
    Float32Sensor(Float32ValueSpec),
    /// A configured `OcaBooleanSensor`.
    BooleanSensor(bool),
    /// A configured `OcaStringSensor`.
    StringSensor(StringValueSpec),
    /// A configured `OcaJsonSensor`.
    JsonSensor(StringValueSpec),
    /// A configured `OcaJsonActuator`.
    JsonActuator(StringValueSpec),
}

impl ObjectClass {
    /// The AES70 class name this variant configures.
    #[must_use]
    pub fn class_name(&self) -> &'static str {
        self.class_def().name
    }

    /// The generated class metadata, including the method and property IDs.
    #[must_use]
    pub fn class_def(&self) -> &'static oca_core::ClassDef {
        use oca_classes::generated::classes::*;

        match self {
            Self::Block(_) => &OCA_BLOCK,
            Self::Switch(_) => &OCA_SWITCH,
            Self::TemperatureSensor(_) => &OCA_TEMPERATURE_SENSOR,
            Self::Dynamics(_) => &OCA_DYNAMICS,
            Self::Gain(_) => &OCA_GAIN,
            Self::Mute(_) => &OCA_MUTE,
            Self::PanBalance(_) => &OCA_PAN_BALANCE,
            Self::Delay(_) => &OCA_DELAY,
            Self::FrequencyActuator(_) => &OCA_FREQUENCY_ACTUATOR,
            Self::Float32Actuator(_) => &OCA_FLOAT32_ACTUATOR,
            Self::Float32Sensor(_) => &OCA_FLOAT32_SENSOR,
            Self::BooleanSensor(_) => &OCA_BOOLEAN_SENSOR,
            Self::StringSensor(_) => &OCA_STRING_SENSOR,
            Self::JsonSensor(_) => &OCA_JSON_SENSOR,
            Self::JsonActuator(_) => &OCA_JSON_ACTUATOR,
        }
    }
}

/// Configuration for a class with a ranged Float32 value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Float32ValueSpec {
    /// Initial setting or reading, in the class's wire units.
    pub initial: f32,
    /// Inclusive lower bound.
    pub min: f32,
    /// Inclusive upper bound.
    pub max: f32,
}

/// Configuration for a string or JSON value class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StringValueSpec {
    /// Initial UTF-8 text. JSON classes require one complete JSON value.
    pub initial: String,
    /// Advertised maximum length in UTF-8 bytes, excluding the OcaString prefix.
    pub max_len: u16,
}

/// Configuration for an `OcaBlock`: its members. `OcaBlock` has no configurable scalar
/// properties in this factory's working set.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockSpec {
    /// Direct members, in declaration order.
    pub objects: Vec<ObjectSpec>,
}

/// Configuration for an `OcaSwitch`.
#[derive(Clone, Debug, PartialEq)]
pub struct SwitchSpec {
    /// `PositionNames` (property `4.2`). The number of entries *is* the switch's position
    /// count — there is no separate count to keep in sync.
    pub positions: Vec<String>,
    /// `Position` (property `4.1`): the 1-based index into `positions` the switch starts
    /// at. Always in `1..=positions.len()`.
    pub initial_position: u16,
    /// `PositionEnableFlags` (property `4.3`), one per entry in `positions`.
    pub position_enabled: Vec<bool>,
}

/// Configuration for an `OcaTemperatureSensor`.
#[derive(Clone, Debug, PartialEq)]
pub struct TemperatureSensorSpec {
    /// `Reading` (property `4.1`) at startup, in degrees Celsius.
    pub initial_reading: f32,
    /// Lower bound `GetReading` reports alongside `Reading`.
    pub reading_min: f32,
    /// Upper bound `GetReading` reports alongside `Reading`.
    pub reading_max: f32,
}

/// Configuration for an `OcaGain`.
#[derive(Clone, Debug, PartialEq)]
pub struct GainSpec {
    /// Startup gain in dB.
    pub initial_gain: f32,
    /// Inclusive lower bound in dB.
    pub gain_min: f32,
    /// Inclusive upper bound in dB.
    pub gain_max: f32,
}

/// Configuration for an `OcaPanBalance`.
#[derive(Clone, Debug, PartialEq)]
pub struct PanBalanceSpec {
    /// Startup pan or balance position.
    pub initial_position: f32,
    /// Inclusive lower position bound.
    pub position_min: f32,
    /// Inclusive upper position bound.
    pub position_max: f32,
    /// Fixed gain at the midpoint in dB.
    pub midpoint_gain: f32,
}

/// Startup state for an `OcaMute`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MuteState {
    /// Signal is muted.
    #[default]
    Muted,
    /// Signal is unmuted.
    Unmuted,
}

/// Configuration for an `OcaDynamics`.
#[derive(Clone, Debug, PartialEq)]
pub struct DynamicsSpec {
    /// `Function` (property `4.3`): what the processor does.
    pub function: DynamicsFunction,
    /// `Ratio` (property `4.4`).
    pub ratio: f32,
    /// `Threshold` (property `4.5`), in dB relative to `threshold_presentation_units`.
    pub threshold: f32,
    /// `AttackTime` (property `4.8`), in seconds.
    pub attack_time: f32,
    /// `ReleaseTime` (property `4.9`), in seconds.
    pub release_time: f32,
    /// `HoldTime` (property `4.10`), in seconds.
    pub hold_time: f32,
    /// `DynamicGainCeiling` (property `4.11`), in dB.
    pub dynamic_gain_ceiling: f32,
    /// `DynamicGainFloor` (property `4.12`), in dB.
    pub dynamic_gain_floor: f32,
    /// `KneeParameter` (property `4.13`).
    pub knee_parameter: f32,
    /// `Slope` (property `4.14`).
    pub slope: f32,
    /// `DetectorLaw` (property `4.7`): how the input level is measured.
    pub detector_law: DetectorLaw,
    /// `ThresholdPresentationUnits` (property `4.6`).
    pub threshold_presentation_units: PresentationUnit,
}

/// `OcaDynamicsFunction` (`docs/spec/datatypes.json`), reproduced here without a
/// dependency on `oca-types` — see the module doc.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DynamicsFunction {
    /// No processing.
    #[default]
    None,
    /// Compressor.
    Compress,
    /// Limiter.
    Limit,
    /// Expander.
    Expand,
    /// Gate.
    Gate,
}

/// `OcaLevelDetectionLaw`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetectorLaw {
    /// No detection.
    #[default]
    None,
    /// RMS level detection.
    Rms,
    /// Peak level detection.
    Peak,
}

/// `OcaPresentationUnit`, restricted to the values relevant to a dB-based threshold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresentationUnit {
    /// dB relative to 0.775 V.
    #[default]
    DBu,
    /// dB relative to 1 V.
    DBv,
    /// Volts.
    V,
}
