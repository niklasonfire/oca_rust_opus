# The device-description YAML format

`oca-factory` spawns an AES70 device from a YAML file. This document is the format's
reference: every key, what it defaults to when you leave it out, and exactly what the
parser rejects and why. It assumes no prior AES70 knowledge — the two terms you can't
avoid, **Role** and **ONo**, are explained below before they're used.

The format is parsed and validated by the `oca-factory` crate
(`crates/oca-factory/src/`), via `DeviceSpec::from_yaml_str` / `DeviceSpec::from_path`,
which turns your YAML into a `DeviceSpec` or into a precise list of what's wrong with it.
Turning that `DeviceSpec` into a live object tree is a separate step — `oca_factory::build`
— and nothing in the parsing half names an `oca-classes` type, so the two can evolve
independently. To see what a file resolves to without starting a device:

```bash
oca-factory validate your-device.yaml    # prints the object tree; opens no socket
oca-factory spawn    your-device.yaml    # builds the same tree and serves it
```

## Two words you need before you write any of this

AES70 (the protocol this whole project implements) models a device as a tree of
**objects** — a switch, a temperature sensor, a group of related controls. Every object
has:

- **A Role.** A human-readable name for the object *within its immediate container* — a
  Role is what a controller shows a person: `"Mute"`, `"Input Channel 1"`. It only needs
  to be unique among its own siblings, not across the whole device — two different blocks
  can each have a `"Mute"` inside them.
- **An ONo (Object Number).** A plain integer, unique across the *entire* device, that
  identifies the object on the wire. Controllers address objects by ONo, not by Role.
  AES70 reserves object numbers **1 through 4095** for its own standard objects (the
  device manager, the subscription manager, and so on) — every object your device
  describes gets an ONo of **4096 or higher**. You almost never need to pick one yourself;
  see [ONo assignment](#ono-assignment) below.

Every object also belongs to a **class** — what kind of object it is (`OcaSwitch`,
`OcaTemperatureSensor`, …), which determines what properties it has.

## A minimal file

```yaml
objects:
  - role: Switch
    class: OcaSwitch
```

This is a complete, valid device description. It defaults to: no manufacturer/model/serial
information, listening on port 65000 with mDNS advertisement on, and one `OcaSwitch` — a
two-position "Off"/"On" toggle, starting Off — at ONo 4096. See
`crates/oca-factory/examples/minimal.yaml`.

## Full schema

```yaml
# --- device: OcaDeviceManager's identity properties. Every field is optional and ------
# --- defaults to an empty string, which is a legitimate answer — AES70.js doesn't -----
# --- require a device to identify itself. --------------------------------------------
device:
  name: Rack Unit 3000              # OcaDeviceManager.DeviceName
  manufacturer: Acme Audio          # reported by GetManufacturer
  model: RU-3000                    # reported by GetProduct
  version: 1.4.2                    # OcaDeviceManager.DeviceRevisionID (a free-form
                                     # string — not the AES70 protocol/class version,
                                     # which this stack fixes and you cannot change here)
  serial_number: RU3000-00042       # OcaDeviceManager.SerialNumber
  message: Ready                     # OcaDeviceManager.Message (property 3.12)

# --- network: transport and discovery. Every field is optional. ----------------------
network:
  port: 65000            # TCP port OCP.1 listens on. Default: 65000.
  bind_address: 0.0.0.0   # Interface to bind to. Default: every interface.
  mdns: true              # Advertise over mDNS/DNS-SD? Default: true.
  mdns_name: Rack Unit 3000  # The mDNS instance name. Default: device.name, or
                             # "OCA Device" if that's also blank.

# --- buffers: buffer sizes for the *build-time generator* only. Every field is -------
# --- optional, and omitting the block entirely — as every example does — is the -------
# --- normal case: both sizes are derived from the object count. ----------------------
# The values below are derived for this 14-object example, including the three mandatory objects.
buffers:
  session: 6144           # bytes for one session's framing buffer
  device: 2560            # bytes for the device's shared marshalling storage
  accept_undersized: false  # acknowledge a size below the derived one. Default: false.

# --- objects: the tree. A list of objects contained in the device's (implicit, ------
# --- unnamed) root block. Each entry recurses the same shape for OcaBlock's own -------
# --- `objects:`. -----------------------------------------------------------------------
objects:
  - role: Input Channel 1   # required, unique among siblings, non-empty
    class: OcaBlock         # required
    # ono: 4200              # optional — see "ONo assignment" below
    objects:                # OcaBlock's members; only OcaBlock may have this key
      - role: Mute
        class: OcaSwitch
        positions: ["Off", "On"]   # quote words YAML would otherwise read as booleans —
                                    # see the warning below
        initial_position: 1        # 1-based index into `positions`; default 1
        position_enabled: [true, true]  # default: all true

      - role: Compressor
        class: OcaDynamics
        function: compress            # none | compress | limit | expand | gate
        ratio: 3.0
        threshold: -18.0              # dB, relative to threshold_presentation_units
        threshold_presentation_units: dBu   # dBu | dBv | v
        detector_law: rms             # none | rms | peak
        attack_time: 0.01             # seconds
        release_time: 0.25            # seconds
        hold_time: 0.0                # seconds
        dynamic_gain_ceiling: 0.0     # dB
        dynamic_gain_floor: 0.0       # dB
        knee_parameter: 0.0
        slope: 0.0

      - role: Gain
        class: OcaGain
        initial_gain: -6.0
        gain_min: -72.0
        gain_max: 9.0

      - role: Signal Mute
        class: OcaMute
        initial_state: unmuted

      - role: Pan Balance
        class: OcaPanBalance
        initial_position: -0.25
        position_min: -0.75
        position_max: 0.5
        midpoint_gain: -4.5  # dB

      - role: Sends
        class: OcaBlock
        ono: 5007
        objects:
          - role: Aux 1
            class: OcaBlock
            ono: 5008
            objects:
              - role: Level
                class: OcaGain
                ono: 5009
              - role: Assign
                class: OcaSwitch
                ono: 5010
                positions: ["Off", "On"]

  - role: Room Temperature
    class: OcaTemperatureSensor
    initial_reading: 21.5   # degrees Celsius; default 20.0
    reading_min: -10        # default -50.0
    reading_max: 60         # default 100.0
```

See `crates/oca-factory/examples/realistic.yaml` for this in a complete, valid file.
Each nested block uses the same `objects:` key. A Controller can look up
`Level` from the Root Block with the Role path
`["Input Channel 1", "Sends", "Aux 1", "Level"]`, or from `Sends` with
`["Aux 1", "Level"]`, using `FindActionObjectsByRolePath` (3.20).

### ⚠ Quote anything that looks like a YAML boolean

YAML reads the bare words `on`, `off`, `yes`, `no`, `true` and `false` (in any case) as
booleans, not strings. A switch position named `On` must be written `"On"` — otherwise the
parser sees `positions: [false, true]` and rejects it with a wrong-type error. This is a
YAML quirk, not an `oca-factory` one; every example file already quotes its position names
for this reason.

## Classes this factory supports

The factory accepts these classes in `objects:`.

| `class:` | What it is | Properties |
| --- | --- | --- |
| `OcaBlock` | A container of further objects | none — only `objects:` |
| `OcaSwitch` | An n-position selector | `positions`, `initial_position`, `position_enabled` |
| `OcaGain` | Gain or attenuation in dB | `initial_gain`, `gain_min`, `gain_max` |
| `OcaMute` | Signal mute | `initial_state` (`muted` or `unmuted`) |
| `OcaPanBalance` | Pan or balance control | `initial_position`, `position_min`, `position_max`, `midpoint_gain` |
| `OcaTemperatureSensor` | A single Celsius reading | `initial_reading`, `reading_min`, `reading_max` |
| `OcaDynamics` | Compressor/limiter/expander/gate | `function`, `ratio`, `threshold`, `threshold_presentation_units`, `detector_law`, `attack_time`, `release_time`, `hold_time`, `dynamic_gain_ceiling`, `dynamic_gain_floor`, `knee_parameter`, `slope` |
| `OcaDelay` | Delay time in seconds | `initial_delay_time`, `delay_time_min`, `delay_time_max` |
| `OcaFrequencyActuator` | Frequency in hertz | `initial_frequency`, `frequency_min`, `frequency_max` |
| `OcaFloat32Actuator` | Application-defined numeric setting | `initial_setting`, `setting_min`, `setting_max` |
| `OcaFloat32Sensor` | Application-defined numeric reading | `initial_reading`, `reading_min`, `reading_max` |
| `OcaBooleanSensor` | Boolean reading | `initial_reading` (YAML `true` or `false`) |
| `OcaStringSensor` | UTF-8 text reading | `initial_reading`, `max_len` |
| `OcaJsonSensor` | Structured reading | `initial_value`, `max_len` |
| `OcaJsonActuator` | Structured setting | `initial_value`, `max_len` |

`OcaDeviceManager` (ONo 1) and `OcaSubscriptionManager` (ONo 4) are singletons the device
runtime creates itself — you configure the device manager through the top-level `device:`
block, and neither ever appears under `objects:`. The root `OcaBlock` (ONo 100) is
likewise implicit: `objects:` at the top level of the file *is* its member list, and it
has no `class:` or `ono:` of its own to set. (You can't accidentally shadow it by using
`OcaBlock` for a top-level object — that just declares a *nested* block inside the real
root.)

## Backed controls and telemetry

[The backed values example](../crates/oca-factory/examples/backed-values.yaml) can
be spawned by the CLI with its YAML defaults or used by a Rust host that calls
`DeviceRuntime::start_with_backings`. Use stable `ono` values when binding a
`PropertyBacking`. Select the property in `PropertyBacking::backs` using the
ONo and the PropertyID below. The class definition is also available from
`ObjectClass::class_def()` for code that needs to inspect method and property
metadata.

| Class | Backed property | Get | Set | Bare value |
| --- | --- | --- | --- | --- |
| `OcaDelay` | DelayTime `4.1` | `4.1` | `4.2` | Float32 seconds |
| `OcaFrequencyActuator` | Frequency `4.1` | `4.1` | `4.2` | Float32 hertz |
| `OcaFloat32Actuator` | Setting `5.1` | `5.1` | `5.2` | Float32 |
| `OcaFloat32Sensor` | Reading `5.1` | `5.1` | — | Float32 |
| `OcaBooleanSensor` | Reading `5.1` | `5.1` | — | Boolean |
| `OcaStringSensor` | Reading `5.1` | `5.1` | — | OcaString |
| `OcaJsonSensor` | Value `5.1` | `5.1` | — | JSON in an OcaString |
| `OcaJsonActuator` | Value `5.1` | `5.1` | `5.2` | JSON in an OcaString |

The Float32 getters return value, minimum and maximum. The backing supplies one
big-endian Float32, and the object supplies the inclusive range. Defaults are
0 to 1 second for delay, 0 to 20,000 hertz for frequency, and −1 to 1 for the
generic Float32 classes. An omitted initial value uses zero clamped into the range.
Bounds and values must be finite. Delay and frequency must be nonnegative.

The text and JSON classes default to `max_len: 2048` UTF-8 bytes and support up to
4096 bytes. The limit covers the UTF-8 text, including JSON syntax, and excludes the
OcaString prefix. The prefix is a big-endian `u16` count of Unicode scalar values.
For example, the JSON value `"é"` uses four bytes of `MaxLen` and has a prefix count of
three. The sensor units follow the AES70.js v2.0.19 method descriptions. AES70-2
also defines the actuator's `MaxLen` in bytes. [OcaJsonActuator class description](https://www.vanamb.com/AES70-OCC/Control%20Classes/OcaJsonActuator.html)

JSON initial values are YAML strings containing one complete JSON value. The defaults
are an empty string for `OcaStringSensor`, `false` for `OcaBooleanSensor` and the JSON
literal `null` for the JSON classes. JSON allows up
to 64 nested objects and arrays. The host can associate one Serde type with each
Role and use `oca_factory::decode_json_value` and `encode_json_value` to validate
and marshal that schema. Schema rules belong to the host integration.

`MaxLen` (property `5.2`) is local configuration. The string and JSON sensors
read it at method `5.2` and change it at `5.3`. A new limit must accommodate the
current reading. The JSON actuator reads it at method `5.3` and configures it at
construction. Setup and backing installation can read a restored value to seed
the notification baseline. Controller Gets and subscription setup also perform
no backing writes. Every explicit valid actuator Set reaches the backing, including
consecutive requests with identical bytes.

For deferred operations, return `BackingResult::Pending` and start work in
`PropertyBacking::deferred`. Complete a Get with `Completion::Value` carrying the
bare value bytes. Complete a Set after confirmation with `Completion::Status`.
For a deadline reached by the integration, complete the ticket with
`OcaStatus::Timeout` to release the pending slot and answer the Controller.
After a successful Set the device reads the effective value for
`PropertyChanged` (event `1.1`). For an external update, make the new value available
to the backing first, then submit those same bytes with the runtime's
`InjectionHandle`. Sensors publish external updates through this path.

The host and build-time generator reserve space for full text values on trees
using these classes. The host also expands the shared backed notification
baseline pool to 16,392 encoded bytes for those trees. A value that cannot be
retained in the pool still publishes. Hand-built devices should provide event
scratch for the encoded value plus five bytes and outbound space for the PDU
envelope. `OcaFrequencyActuator` advertises ClassID `1.1.1.8` and
`OcaStringSensor` advertises `1.1.2.1.12`. These IDs match AES70-2 and the
stock AES70.js 2.0.23 registry. [ADR-0002](adr/0002-classid-source-of-truth.md)

## `buffers:` — sizes for the generated build

Ignore this block unless you are generating a device tree for an embedded target. It
changes nothing about a device `oca-factory spawn` serves: the run-time factory sizes its
own scratch from the tree it is about to build, and a host has no RAM budget worth
overriding.

`oca-codegen` reads the same file at build time and emits `OBJECT_COUNT`, `SESSION_BUFFER`
and `DEVICE_BUFFER`. Both sizes are **derived from the object count**. Session sizing
caps the estimated inbound batch at AES70.js's 64 KiB default before doubling it
for margin. Device sizing follows the largest recursive member list. A `buffers:`
block lets an author state a size explicitly. [ADR-0007](adr/0007-generated-device-tree-and-buffers.md).

- A stated size **at or above** the derived one is used as written.
- A stated size **below** the derived one **fails the build**, naming the derived value.
- Adding `accept_undersized: true` lets it through, and the generated constant is marked
  forced (`SESSION_BUFFER_FORCED`/`DEVICE_BUFFER_FORCED`) so the conformance gate reports
  its margin loudly.

Forcing is not free, and the failure mode is the quiet one: a hostile peer that sends an
over-long PDU just loses its socket, but an *honest* controller whose legal batch does not
fit loses its session with nothing on its side to explain why.

## Defaulting rules

- **`device:` and `network:` are both optional.** Omit either (or both) and every field
  under it takes its default.
- **A switch's `positions:` defaults to `["Off", "On"]`, `initial_position:` to `1`, and
  `position_enabled:` to all `true`.** This is what makes the minimal example above valid
  with no switch-specific fields at all.
- **A temperature sensor defaults to `initial_reading: 20.0`, `reading_min: -50.0`,
  `reading_max: 100.0`.**
- **`OcaGain` defaults to an inclusive range of `-99.0` to `15.0` dB.**
  Either bound may be overridden. When omitted, `initial_gain` is the value in
  the configured range closest to 0 dB. `GetGain` reports the current value and
  both configured bounds. `SetGain` rejects values outside the range with
  `ParameterOutOfRange` (7).
- **`OcaMute` starts `muted` by default.** The wire values are 1 for muted and
  2 for unmuted.
- **`OcaPanBalance` defaults to an inclusive position range of `-1.0` (left) to
  `1.0` (right).** When omitted, `initial_position` is the value in the
  configured range closest to `0.0`. `midpoint_gain` defaults to `-3.0` dB.
  `GetPosition` reports the current position and both configured bounds.
  `SetPosition` returns `ParameterOutOfRange` (7) for a position outside them.
  `GetMidpointGain` reports the fixed gain as the value and both bounds.
  `SetMidpointGain` returns `NotImplemented` (8).
- **`OcaDynamics`'s numeric fields default to `0.0`, except `ratio`, which defaults to
  `1.0`** — `OcaDynamics` reports `Ratio` as `1.0..=100.0`, so `0.0` would be a value
  outside the range the same getter advertises (and no ratio at all). `function` and
  `detector_law` default to `none`, `threshold_presentation_units` defaults to `dBu`.
- **`network.port` defaults to `65000`**, AES70's conventional OCP.1 port.
- **`network.bind_address` defaults to every interface** (unset — the runtime chooses
  `0.0.0.0`/`::`).
- **`network.mdns` defaults to `true`.**
- **`network.mdns_name` defaults to `device.name`**, or the literal string `"OCA Device"`
  if that's blank too.
- **ONo assignment defaults to auto-assign.** See the next section.
- **`buffers:` is optional, and both sizes default to being derived** from the object
  count. `accept_undersized` defaults to `false`.

## ONo assignment

Give an object an `ono:` only when something outside this file needs to address it at a
fixed number — most devices never need to. Leave it out and one is assigned for you:

- Auto-assigned ONos start at **4096**, the lowest number AES70 does not reserve.
- Assignment walks the tree depth-first, in the order objects are declared in the file,
  and hands out the next unused number to each object that has no explicit `ono:`.
- **An explicit `ono:` is honoured no matter where in the file it appears.** The parser
  scans the whole document for explicit ONos *before* assigning any automatic ones, so an
  object declared later in the file with `ono: 4096` still reserves 4096 — an object
  declared earlier and left to auto-assign will skip it and take 4097 instead. Assignment
  is otherwise deterministic: parsing the same file twice always produces the same ONos.
- Every object in the tree, explicit or auto-assigned, ends up with a unique ONo `>=
  4096`.

## Validation guarantees

Every problem [`DeviceSpec::from_yaml_str`] finds is reported together, in one pass — not
just the first one. Fix the whole list at once instead of playing whack-a-mole with one
error per run. (The one exception: a YAML file that doesn't parse at all — a syntax error,
or something so fundamentally the wrong shape the parser can't build a document from it —
is necessarily a single error, since there's no document left to check the rest of. See
"A note on source lines" below.)

The rules the parser enforces:

- **Role.** Every object except the implicit root block needs a non-empty `role:`, and it
  must be unique among its immediate siblings (nested blocks each start a fresh
  "namespace" — reusing a Role in a different block is fine). The root block's Role is
  reserved by AES70 to stay empty; if you put a top-level `role:` key in your file at all,
  it must be empty, or the parser rejects it.
- **ONo.** An explicit `ono:` must be `>= 4096`. `0` is rejected on its own (it's AES70's
  reserved "no object" value, never a real ONo), as is any value in `1..=4095` (reserved
  for standard managers and future AES70 use) and any duplicate — two objects anywhere in
  the tree claiming the same number.
- **Class.** `class:` is required, and must be one of the classes in the table above. An
  unrecognised name that's a close typo of a known one comes with a suggestion —
  `OcaSwich` is rejected with "did you mean `OcaSwitch`?" — and a name from a different
  part of AES70's spec (something real, just not in this factory's working set) is
  rejected the same way any other unknown name is, listing what *is* supported.
- **Properties.** A key this factory doesn't recognise for the object's class is rejected,
  again with a typo suggestion when one is close (`reading_ma` → "did you mean
  `reading_max`?"), or the full list of valid keys otherwise. A recognised key with the
  wrong shape (a string where a number was expected, and so on) is rejected with the
  underlying type error. Class-specific range checks are enforced where the value only
  makes sense within one: an `OcaSwitch`'s `initial_position` must fall within
  `1..=positions.len()`, an `OcaTemperatureSensor`'s `initial_reading` must fall within
  `[reading_min, reading_max]`. `OcaGain` requires finite gains and ordered bounds,
  with any explicit `initial_gain` inside the inclusive range.
  `OcaPanBalance` requires `-1.0 ≤ position_min < position_max ≤ 1.0`, any
  explicit `initial_position` inside those inclusive bounds, and a finite
  `midpoint_gain`.
- **Structure.** Only `OcaBlock` may have an `objects:` key; giving one to a leaf class
  (a switch, a sensor, …) is rejected.
- **Buffer sizes.** A `buffers:` size must be a positive byte count. Whether it is *large
  enough* is deliberately not checked here: the derivation it would be compared against is
  a function of the object count and belongs to the generator, so a too-small size parses
  cleanly and fails the build instead. See "`buffers:` — sizes for the generated build"
  above.
- **Text length.** `device:` fields, Roles and switch position names all have a maximum
  length, matching the fixed-capacity storage `oca-classes` uses for them (64, 47 and 32
  bytes respectively) — going over is rejected rather than silently truncated or left to
  fail later when the device is actually built.
- **Network.** `port` must fall in `1..=65535`. `bind_address`, when given, must parse as
  an IPv4 or IPv6 address.

### A note on source lines

Every error names the object it's about — by Role, class and its position in the tree
(e.g. `objects[0].objects[1]`) — so you can always find it without guessing. Most errors
also cite an exact source line. The exception is a wrong value for a *class-specific*
property (`positions`, `threshold`, `initial_reading`, …): those are parsed generically so
that one class's typo can't be confused with another's field of the same name, and that
approach cannot see through to the original line, only to the object that contains it —
the error still tells you the object and the property name, just not the line. Structural
problems (Role, ONo, class, the `device:`/`network:` blocks) always get an exact line
because those fields are parsed directly rather than generically.

## Why `serde-saphyr`

`oca-factory` parses YAML with [`serde-saphyr`](https://crates.io/crates/serde-saphyr),
not the more commonly-referenced `serde_yaml`. `serde_yaml` was archived by its author in
2024 with no plan to take further fixes, which rules it out for anything meant to keep
working. `serde-saphyr` is an actively maintained, independent implementation (not a fork
of the abandoned crate) built on `saphyr-parser`, and two things about it matter directly
here: it deserializes straight into typed Rust values with no intermediate dynamic tree,
and its `Spanned<T>` wrapper reports the exact source line/column a value came from —
which is what makes most of this format's validation errors able to cite a line number at
all (see the note above on the one place that can't).
