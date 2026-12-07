# Conformance status

The 3,003-object Device measurements and pinned-image checks are documented in
[Large Device trees](large-trees.md).

## OcaSwitch and nested OcaBlock discovery (issue #27)

The 21-object `examples/realistic.yaml` adds `Input Channel 1 / Sends / Aux 1`.
`Sends` (5007) and `Aux 1` (5008) are nested blocks. `Level` is an
`OcaGain` (5009), and `Assign` is an `OcaSwitch` (5010) with positions
`Off` and `On`. The previous objects retain their ONos.

| Surface | Verified locally |
|---|---|
| `OcaSwitch.Position` (4.1) | Positions are 1-based. `SetPosition` rejects values outside the advertised range with `ParameterOutOfRange` (7) before dispatch to a backing. Injection applies the same bounds. |
| `OcaSwitch.PositionNames` (4.2) | Local Sets, backed Sets, injections and explicit notifications update `PositionMax` to the name count. A switch starts with one unnamed position. Tree construction checks that the configured upper bound matches the local list and that the configured Position is valid. |
| `OcaBlock.FindActionObjectsByRolePath` (3.20, alias `FindObjectsByPath`) | A Role path is relative to the queried block, with one segment per level. A miss returns an empty list. Invalid UTF-8 or empty paths or segments return `BadFormat` (4). Wrong parameter counts, truncated arguments and trailing bytes return `ParameterError` (6). Unknown result flag bits are ignored. Unselected fields use zero or empty values in the fixed OCP.1 struct layout. |

When Position is backed, the list check reads the current Position from that
backing. The Device rejects empty lists and lists that exclude the current
Position with status 7 before forwarding a Set. Injection and explicit
notification apply the same check before publishing. Across all sessions,
`SetPosition` returns 7 before forwarding while a `SetPositionNames` is
pending. A name-list shrink via Set, injection, or explicit notification
returns 7 while a `SetPosition` is pending. The Device keeps the pending
ticket and its published bounds. A caller that already changed a backing
can restore the previous list or retry the report once the Set is resolved.

After an accepted synchronous or deferred backed Set, `PositionMax` follows
the effective list count from the same readback used for `PropertyChanged`.
If that list excludes the current Position or is empty, the Device still
adopts the count and publishes the effective value when it fits the event
buffer. The Set response is `DeviceError` (2) and the injection baseline is
cleared so a subsequent valid injection can publish. If the Device owns
Position and the new range is nonempty, it clamps Position and emits a
separate `PropertyChanged` for the clamped value. A backed Position stays
under its backing's control. An empty range has no valid clamp target.

An unreadable list or a readback shorter than its two-byte count makes
the Set return `DeviceError` (2), suppresses the names event, and clears
the injection baseline. New `GetPositionNames` calls return `DeviceError` until a
valid injection, explicit notification, or Set readback reconciles the
count. `GetPosition` keeps the last reconciled bounds during that interval.

Installation uses the backing's name count when its initial read succeeds
and the count passes validation. A failed initialization leaves the local
names and their bounds visible until a backed write readback, accepted injection,
or explicit notification reconciles the effective names. Detaching restores
the local names and clamps the local Position into their range. A failed
replacement can make the same clamp. Backing installation and removal are
configuration calls on `ObjectTree` with no event sink, so these clamps
emit no notification and queue no event. A caller with a running Device
can publish the clamped Position explicitly with `notify_property_changed`.
`PositionEnableFlags` is a parallel list indexed by position. Its length
and contents remain independently configurable.

The ContainerPath convention is not verified by the AES70.js oracle because
the suite does not call 3.20. The spec describes an ONo path as absolute
when it starts at the Root Block. This implementation takes the Root Block
as the origin and omits its ONo from the encoding. The first encoded ONo is
one level below the Root Block, following the first-element rule for Role
paths. The last encoded ONo is the match's owner. A direct Root Block member
has an empty ContainerPath. Local wire tests pin this interpretation.
[AES70-1 §8.3](https://ocaalliance.com/resources/standards__specifications/).

A Label selected by the flags uses the target's backing when present. A
read lock held by another session yields an empty Label. When the read is
permitted and the backing fails, the search returns the backing's error status.

Sans-I/O and factory TCP tests cover nested discovery, deferred completions
and injection. `GetMembersRecursive` reports each member with its immediate
owner, and notifications carry the changed object's ONo at every depth.
Methods 3.17–3.19 still report `NotImplemented`. The expanded tree's live
conformance run and golden trace regeneration await the CI oracle.

## OcaPanBalance (issue #26)

Issue #26 grew `examples/realistic.yaml` to 17 objects. The two input channels expose
`Pan Balance` (`1.1.1.6`) at ONos 5005 and 5006. Channel 1 starts at `-0.25`
with bounds `-0.75..=0.5` and midpoint gain `-4.5` dB. Channel 2 uses the
class defaults of `0.0`, `-1.0..=1.0` and `-3.0` dB.

| Property | Verified locally |
|---|---|
| `Position` (4.1) | `GetPosition` reports the current value and object bounds. Both endpoints round-trip. Out-of-range writes and injections return `ParameterOutOfRange` (7). Local and backed writes, successful deferred completions and changed injected values emit `PropertyChanged` with `CurrentChanged`. |
| `MidpointGain` (4.2) | `GetMidpointGain` repeats the fixed value three times. The declared setter returns `NotImplemented` (8). Injection returns `InvalidRequest`. |

The factory-built and generated trees agree in the sans-I/O seam test, which
discovers both objects through `GetMembers`, `GetMembersRecursive` and
`GetRole`. The real AES70.js conformance run and golden trace regeneration
await the CI oracle run.

## OcaGain and OcaMute (issue #21)

Issue #21 grew `examples/realistic.yaml` to 15 objects by adding a `Gain` and
`Signal Mute` control to each input channel. All original object numbers
were preserved.

| Class | ClassID | ONo on channel 1 / 2 | Verified locally |
|---|---|---|---|
| `OcaGain` | `1.1.1.5` | 5001 / 5003 | Getter reports the value and object bounds. Both bounds round-trip. Out-of-range requests return `ParameterOutOfRange` (7) before any backing callback. Successful writes emit `PropertyChanged`. |
| `OcaMute` | `1.1.1.2` | 5002 / 5004 | Muted (1) and unmuted (2) round-trip and changes emit `PropertyChanged`. Invalid enum values return `BadFormat` (4). |

The factory and generated trees agree in the sans-I/O seam test, which also
discovers both controls by ClassID and role through `GetMembers`,
`GetMembersRecursive` and `GetRole`. Channel 1 uses a custom `-72.0..=9.0` dB
range and starts at `-6.0` dB, and channel 2 uses the generated
`-99.0..=15.0` dB default range. A backed Gain reports the backing's value
alongside the object's bounds.

The live AES70.js and Explorer checks for this tree are pending. CI will run
the oracle against the expanded tree and regenerate the golden trace. The
recorded 12-pass result below is for the preceding 11-object device.

## Recorded AES70.js run for the 11-object device

**Result: 12 of 12 test runs pass (6 tests × 2 transport passes), with zero `check()`
diagnostics.** No failures, so nothing below is excused as "theirs".

## How this was run

```bash
cargo build -p oca-factory
./target/debug/oca-factory spawn crates/oca-factory/examples/realistic.yaml \
    --bind 127.0.0.1 --no-mdns -v
./scripts/run-conformance.sh                 # → tcp:127.0.0.1:65000
```

At the time of this run, `examples/realistic.yaml` contained all three MVP action
classes — `OcaSwitch`, `OcaTemperatureSensor`, `OcaDynamics` — plus two channel blocks
directly under the Root Block and one object at an explicitly pinned ONo. The device had
eleven objects:

```
       1  OcaDeviceManager        DeviceManager
       4  OcaSubscriptionManager  SubscriptionManager
     100  OcaBlock                (root block)
    4096  OcaBlock                  Input Channel 1
    4097  OcaSwitch                   Mute
    4098  OcaSwitch                   Phantom Power
    4099  OcaDynamics                 Compressor
    4100  OcaBlock                  Input Channel 2
    4101  OcaSwitch                   Mute
    4102  OcaTemperatureSensor      Room Temperature
    5000  OcaTemperatureSensor      Fixed Room Sensor
```

## Reading the result

The wrapper reported six passing cases per transport mode, with no
additional diagnostics. The underlying runner can exit with status zero
when device tests fail. It can also emit assertion diagnostics for a case
whose final verdict is successful. Use the wrapper's exit status and
summary to judge the result.
[Acceptance-testing guide](acceptance-testing.md).

## Test by test

| Test | Verdict | What it actually exercised here |
|---|---|---|
| `CheckTree` | **pass** (both passes) | Walked all 8 application objects from the root block. `GetOwner` (`2.10`) answered the containing block's ONo for every one; every ONo is ≥ 4096 (4096–4102 and 5000); `GetClassIdentification` (`1.1`) returned a `ClassID` prefix-consistent with the one carried in the `OcaObjectIdentification` the block reported. |
| `CheckPath` | **pass** | `GetRole` (`1.5`) on all 8 objects: every Role non-empty and unique among its siblings. Note `Mute` appears twice — once in each input-channel block — which is exactly the sibling-scoped-uniqueness case, and it passes. |
| `CheckRoleMap` | **pass** | Re-walked the tree into a role map and found every object exactly once, with the path's last segment matching its `GetRole`. |
| `Locking` | **pass** | Opened a *second* connection, `LockTotal`-ed (`SetLockNoReadWrite`, `1.3`) each object on the first, and required `OcaStatus.Locked` (3) for the loser. The device answered `Locked` 16 times — 8 objects × 2 transport passes — then `Unlock` (`1.4`) restored access on both connections. Lock state is per-session, which is the only way this can pass. |
| `PropertyChanges` | **pass** | Subscribed via `AddSubscription2` (`3.8` on ONo 4, EV2), bulk-read every property through `PropertySync`, then round-tripped each three-valued property through its own reported **min**, **max** and original value — asserting each time that a `PropertyChanged` event with `CurrentChanged` arrived *and* that a subsequent get returned the value set. 20 `SetPosition` (`4.2`), and 6 each of `SetRatio`, `SetAttackTime`, `SetReleaseTime`, `SetHoldTime`, `SetDynamicGainCeiling`, `SetDynamicGainFloor`, `SetKneeParameter`, `SetSlope` — all `Ok`. |
| `CheckCallbackMethod` | **pass** | `GetActionObjects` on the root block twice in quick succession, once promise-style and once callback-style, with identical results. |

Both passes are the same six tests; the second runs every byte through the suite's own
TCP-fragmenting proxy, which splits each write at a random boundary with a short delay.
The device's reassembly is therefore exercised on arbitrary fragmentation, not just on
whole-PDU arrivals.

## Failures

None. There is nothing to attribute to the suite or to an upstream quirk.

## What the device answered, in full

From the device's own `--verbose` command log across the whole run: **756 commands, 672
`Ok`, 68 `NotImplemented`, 16 `Locked`, and nothing else.** No `BadONo`, no `BadMethod`, no
`ParameterError`, no `DeviceError`, no malformed PDUs, no framing errors, no dropped
connections across all 14 connections the suite opened.

The two non-`Ok` statuses are both correct answers rather than problems:

* **`Locked` × 16** — the `Locking` test's second controller, told exactly what it is
  looking for.
* **`NotImplemented` × 68** — methods the class *declares* but this device does not
  implement, which AES70-2 §B.3.0 requires be dispatched and answered rather than dropped,
  and which AES70.js skips silently:

  | Method | Count | Why it is a stub |
  |---|---|---|
  | `OcaWorker.GetPortClockMap` (`2.14`) | 32 | This stack models no signal ports. |
  | `OcaWorker.GetPorts` (`2.5`) | 16 | Same. |
  | `OcaBlock.GetSignalPaths` (`3.9`) | 4 | No internal signal flow is modelled. |
  | `OcaBlock.GetONoMap` (`3.16`) | 4 | Only meaningful for factory-constructed blocks. |
  | `OcaBlock.GetMostRecentParamSetIdentifier` (`3.11`) | 4 | No parameter-set library. |
  | `OcaBlock.GetGlobalType` (`3.15`) | 4 | No global type registry. |
  | `OcaBlock.GetDatasetObjects` (`3.29`) | 4 | No dataset objects. |

## Two bounds decisions the suite forced

Neither is a bug fix — nothing was failing — but both are load-bearing for the
`PropertyChanges` test being *meaningful* rather than vacuous. Both are class-level
defaults: `tools/generate_classes.py` carries a `ClassSpec.bounds` table and seeds it into
each generated `from_root`, so every construction path reports them, not just a device the
factory spawned.

* **`OcaSwitch.PositionMin`/`PositionMax` default to `1`/`1`**, not to `0`/`0`.
  `PropertyChanges` reads `GetPosition`'s `(value, min, max)` triple and then *sets the
  property to min and to max*. A switch reporting `0..=0` would have had the suite drive it
  out of range and then confirm a round-trip that never left zero. The factory still
  overwrites `position_max` with the position count from the YAML — the class cannot know
  how many positions a particular device's switch has — but no longer sets `position_min`.
* **`OcaDynamics`' `*_min`/`*_max` bounds** (ratio `1..=100`, threshold `-80..=20` dB,
  times `0..=10` s, and so on) are physically sensible constants rather than `0.0`, for
  the same reason. They are not in the YAML because they are properties of the processor
  model, not of a particular device description — which is equally the reason they belong
  in the class rather than in `crates/oca-factory/src/build.rs`, where they used to be set.
  The values are unchanged; only their home is.

Generated defaults are additionally clamped into their own bounds, so a property's default
can never sit outside the range it reports — that moved `OcaSwitch.Position` from `0` to
`1` and `OcaDynamics.Ratio` from `0.0` to `1.0`. `OcaTemperatureSensor.Reading` gets a
class default range of `-50.0..=150.0` on the same mechanism; there the factory still sets
`reading_min`/`reading_max` from the YAML.

## What this suite does *not* prove

Worth stating, because "12/12" is easy to over-read:

* **The managers are never touched.** `GetDeviceTree()` walks from the root block, and
  `OcaDeviceManager` (ONo 1) is not a member of it. Nothing here exercises
  `GetManufacturer`, `GetProduct`, `GetDeviceName` or the device identity the `device:`
  block populates. AES70 Explorer does read them, and they are verified in the Explorer
  section below.
* **Keep-alive is not tested.** The suite's `KeepaliveTests` module (`IdleTime`,
  `RemoteClose`) is imported but commented out of the active list in `tests/device.js`. It
  does call `set_keepalive_interval(1)` on every connection, so keep-alive traffic is
  *tolerated* here, but the idle-timer behaviour is not asserted. It is covered instead by
  `crates/oca-device/tests/controller_sequence.rs`, by the multi-keepalive sequence in
  `crates/oca-device/tests/sessions.rs` (see "Keep-alive" below) and by the idle test noted
  below.
* **The EV1 subscription path is not exercised.** The suite probes `AddSubscription2`
  first and only falls back to classic `AddSubscription` on a `RemoteError`. `AddSubscription2`
  succeeded 16 times out of 16, so the fallback never ran. EV1 is implemented and covered
  by `crates/oca-device/tests/sessions.rs`.
* **Only properties AES70.js's bundled class library knows how to introspect are checked**,
  and only those with both a getter and a setter whose getter returns a three-item
  `Arguments`. `OcaTemperatureSensor.Reading` is read-only, so its value is verified by the
  bulk read but never round-tripped.
* **Some of the class-level bounds above are never reached.** The suite runs against a
  device spawned by `oca-factory`, and the factory overwrites every default that has a YAML
  key. `positions` even defaults to `["Off", "On"]` when the YAML omits it
  (`crates/oca-factory/src/validate.rs`), so no device description can expose the class's
  own `position_max`. Not exercised here, and not exercisable here: `OcaSwitch`'s default
  `position_max = 1`, `OcaTemperatureSensor`'s default `Reading` range `-50.0..=150.0`, and
  the clamped defaults `Position = 1` and `Ratio = 1.0`. Rust-level tests cover them
  instead; nothing on the wire in this run does.
* **These bounds have no oracle backing, and never could have.** By inspection, neither
  `docs/spec/class-model.json` nor `docs/spec/xmi-class-model.json` contains any `min`,
  `max`, `lowerBound` or `upperBound` field: AES70's class model describes property
  identity and type, not value ranges. The nine `OcaDynamics` pairs are at least validated
  empirically, by this suite's own `PropertyChanges` run recorded above. The four values in
  the previous bullet rest on judgement alone.

## AES70 Explorer

The second acceptance gate, run against the same live device:

```bash
./scripts/run-explorer.sh 127.0.0.1:65000     # --no-mdns, static destination
curl -s http://localhost:8080/_api/destinations
```

```json
[{"protocol":"tcp","port":65000,"host":"127.0.0.1","name":"127.0.0.1_65000","source":"static"}]
```

The device appears. Enumeration happens in the browser, over the WebSocket tunnel the
Explorer server exposes at `/_control/<key>?<token>` — where `<key>` is
`makeDestinationKey()`'s `source-protocol-host-port`, i.e. `static-tcp-127.0.0.1-65000`,
**not** the `name` field the destinations endpoint reports. Driving that same tunnel with
the same AES70.js the Explorer UI runs on returns the whole tree:

```
role map through Explorer tunnel (8 objects):
  Fixed Room Sensor               ono=5000  class=OcaTemperatureSensor    classid=1.1.2.5
  Input Channel 1                 ono=4096  class=OcaBlock                classid=1.1.3
  Input Channel 1/Compressor      ono=4099  class=OcaDynamics             classid=1.1.1.14
  Input Channel 1/Mute            ono=4097  class=OcaSwitch               classid=1.1.1.4
  Input Channel 1/Phantom Power   ono=4098  class=OcaSwitch               classid=1.1.1.4
  Input Channel 2                 ono=4100  class=OcaBlock                classid=1.1.3
  Input Channel 2/Mute            ono=4101  class=OcaSwitch               classid=1.1.1.4
  Room Temperature                ono=4102  class=OcaTemperatureSensor    classid=1.1.2.5
GetPosition on Input Channel 1/Mute -> value=1 min=1 max=2
GetPositionNames -> ["Off","On"]
GetReading on Room Temperature -> value=21.5 min=-10 max=60
GetFunction on Input Channel 1/Compressor -> Compress
GetRatio -> value=3 min=1 max=100
DeviceManager.GetDeviceName -> "Rack Unit 3000"
DeviceManager.GetManufacturer -> {"Name":"Acme Audio","OrganizationID":{"0":0,"1":0,"2":0},"Website":"","BusinessContact":"","TechnicalContact":""}
DeviceManager.GetProduct -> {"Name":"RU-3000","ModelID":"RU-3000","RevisionLevel":"1.4.2","BrandName":"Acme Audio","UUID":"","Description":""}
DeviceManager.GetSerialNumber -> "RU3000-00042"
DeviceManager.GetDeviceRevisionID -> "1.4.2"
DeviceManager.GetOcaVersion -> 4
```

Every value traces back to `examples/realistic.yaml`: the position names, the
`initial_reading: 21.5` inside the widened `-10 .. 60` range, `function: compress`,
`ratio: 3.0`, and the whole `device:` block surfacing through `OcaDeviceManager` — which is
the part the conformance suite never reaches, because ONo 1 is not a member of the root
block. `GetOcaVersion` answers 4, matching what the mDNS advertisement publishes as
`protovers` and what a real controller sends as the OCP.1 protocol version.

A connection opened through the same tunnel and then left **idle for 12 seconds** was still
answering afterwards, which is the property that matters for a browser session parked on a
device page: the device's own heartbeat keeps the peer alive, and the dead-peer timer does
not fire on a controller that is merely quiet.

## Discovery

The controller runs above connect to a configured TCP address. A separate
test registers a service, browses through an independent `mdns-sd` daemon,
and checks the resolved address, SRV port and TXT fields. The Stack uses
`txtvers=1` and `protovers=4` for AES70-2024. The test needs a
multicast-capable interface:

```sh
cargo test -p oca-net --test discovery_mdns -- --ignored
```

The device exposes OCP.1 on TCP and publishes `_oca._tcp`. The test also
checks DNS-SD output for other registered service types at the advertiser
level. TCP sessions are tested separately in
[`tcp_server.rs`](../../crates/oca-net/tests/tcp_server.rs).
[IANA service registry](https://www.iana.org/assignments/service-names-port-numbers/service-names-port-numbers.csv).

## Device Reset

IP Device Reset is optional under AES70-3 §8.3. The Stack's
`OcaDeviceManager.SetResetKey` (`3.14`) dispatches and returns
`NotImplemented` even for missing or incomplete parameters. An unsolicited
reset-shaped payload on the TCP control stream closes that session for
invalid framing. The test checks that a second session retains its locks,
subscriptions and device state. Implementing actual reset would require
key state and a UDP receive path.
[Stack reset tests](../../crates/oca-device/tests/device_reset.rs).

## Keep-alive

The session tests exercise the seconds and milliseconds encodings with an
independent virtual clock and two sessions. A controller heartbeat gets a
reply on its own session. The tests also check that periodic device
heartbeats stay on that session and that the idle peer eventually closes.
[Stack session tests](../../crates/oca-device/tests/sessions.rs).

## Declared members and coverage limits

The [dispatch contract tests](../../crates/oca-classes/tests/dispatch_contract.rs)
exercise the Stack's declared methods and events, including dispatch of
declared stubs and event subscription. These use the in-tree class model
and objects. The old compliance-tool comparison is recorded in
[ADR 0005](../adr/0005-mandatory-member-oracle.md).

Two historical gaps remain. `OcaWorker.GetPorts` (`2.5`) and
`OcaDeviceManager.GetModelDescription` (`3.6`) dispatch with
`NotImplemented`. Supporting the first requires a port-list handler.
Supporting the latter requires encoding the legacy description from the
device identity. The Stack already exposes manufacturer and product
through `3.21` and `3.22`.

The [controller sequence](../../crates/oca-device/tests/controller_sequence.rs)
covers a TCP keepalive handshake, split reads and property notifications.
The [class behavior tests](../../crates/oca-classes/tests/behaviour.rs) and
the external tree check cover manager and nested-member enumeration.
[Construction tests](../../crates/oca-device/tests/construction.rs) check
the reserved object-number range. The
[generated tests](../../crates/oca-classes/tests/generated_classes.rs)
check the class metadata against the selected protocol model.

## Reproducing

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo build -p oca-factory
./target/debug/oca-factory validate crates/oca-factory/examples/realistic.yaml
./target/debug/oca-factory spawn crates/oca-factory/examples/realistic.yaml \
    --bind 127.0.0.1 --no-mdns -v &
./scripts/run-conformance.sh          # exits 0; read the text, not the code
./scripts/run-explorer.sh 127.0.0.1:65000
```

`crates/oca-factory/tests/end_to_end.rs` covers the same chain in-process, over a real TCP
socket, without needing Node — run it with `cargo test -p oca-factory --test end_to_end`.
Run the in-process dispatch checks with `cargo test -p oca-classes --test dispatch_contract`.

### Recorded 11-object run on Zephyr

```bash
scripts/run-zephyr-conformance.sh     # the same suite, over Zephyr's own TCP/IP stack
```

The 12 verdicts for the preceding 11-object device were reproduced against the **embedded seam** built into a
Zephyr `native_sim` image, on a TAP interface, with the simulator slowed to real time — twice
per run, once per transport pass, on both the shipping-ABI image and the traced one. The
run's normalised trace is byte-identical to `tests/golden/conformance-trace.txt`, so the two
builds do not merely both pass: they answer the controller with the same bytes. See
`docs/dev/zephyr-conformance.md`.

## Backed value classes

The eight classes in [the backed values example](../device-yaml.md#backed-controls-and-telemetry)
are exercised through the host's YAML, TCP, backing, completion and injection
paths in `crates/oca-factory/tests/end_to_end.rs`. The generated-tree seam compares
the same objects and property bytes against the host build. These checks use the
checked-in class model and run offline alongside the existing realistic device tests.

### Stock AES70.js 2.0.23 class discovery

The backed-values device advertises `OcaFrequencyActuator` as `1.1.1.8` and
`OcaStringSensor` as `1.1.2.1.12`. The interop test compares the live
`GetMembers` and `GetClassIdentification` results with both the expected
ClassIDs from AES70-2 and the stock registry. It resolves the returned members through
`RemoteDevice` and exercises their own and inherited methods.

Run the example device in one terminal and the check in another, using an
existing installation of the pinned controller package.

```bash
cargo run --locked -p oca-factory -- spawn crates/oca-factory/examples/backed-values.yaml --port 65000
node scripts/check-aes70-class-interop.mjs /path/to/node_modules/aes70 65000
```

The realistic device continues to use the 2.0.19 oracle and its existing
golden trace. [ADR-0002](../adr/0002-classid-source-of-truth.md)
