# ADR-0002: ClassID source of truth where AES70.js and the normative XMI disagree

**Status:** historical · accepted 2026-08-25 · amended 2026-08-26 (third model) and 2026-12-07 (AES70.js 2.0.23)

The decision below records the original Explorer compatibility work. See
[model regeneration](../spec/README.md) for the current model inputs. The
two-class interop check still verifies what stock AES70.js 2.0.23 resolves
on the wire.

## Context

The historical comparison used two machine-readable models of the AES70
class tree:

- `docs/spec/xmi-class-model.json` — 391 classes, from the normative AES70-2-2024 UML
  model (`AES70-2-2024-240514.xmi`, Wayback mirror; the live aes.org URL 404s).
- `docs/spec/class-model.json` — 119 classes from AES70.js 2.0.19, the version
  pinned for the realistic-device conformance suite.

The original comparison found 0 parent mismatches,
0 ClassVersion mismatches, 5 type mismatches after typedef normalisation — **except for
16 classes whose ClassID leaf differs**:

| Class | AES70.js 2.0.19 | XMI |
| --- | --- | --- |
| OcaFrequencyActuator, OcaCurrentSensor, OcaUint32Actuator, OcaUint32Sensor, OcaLibraryManager | leaf `98` | leaf `8` |
| OcaFilterFIR, OcaStateSensor, OcaStringActuator, OcaStringSensor, OcaTaskAgent, OcaCodingManager | leaf `102` | leaf `12` |
| OcaFilterArbitraryCurve, OcaBitstringActuator, OcaBitstringSensor, OcaTaskScheduler, OcaDiagnosticManager | leaf `114` | leaf `13` |

The divergence is systematic, not random: three normative leaves map to three AES70.js
leaves. ~~AES70.js appears to predate a renumbering present in the 2023-12-18 revision.~~
That hypothesis is **falsified** — see "Corroboration" below.

## Original decision for AES70.js 2.0.19

At the time, the generator used the AES70.js 2.0.19 ClassIDs to match AES70
Explorer. An ID absent from the controller's registry falls back to prefix
matching, so Explorer renders the object as its nearest known ancestor.

The original generator used the historical AES70.js model for all classes.

## Amendment for stock AES70.js 2.0.23

The stock `aes70` 2.0.23 package used by the Gateway registers these two
executable classes at their normative IDs.

| Class | Legacy AES70.js 2.0.19 ID | AES70.js 2.0.23 and AES70-2 ID |
| --- | --- | --- |
| `OcaFrequencyActuator` | `1.1.1.98` | `1.1.1.8` |
| `OcaStringSensor` | `1.1.2.1.102` | `1.1.2.1.12` |

The generator at that revision took these two ClassIDs from `xmi-class-model.json`. It kept
their class versions, parents, methods and properties from the base model.
Both new IDs were vacant in the base registry. The generator and generated
tests reject duplicate IDs. At that revision the other class definitions
still used the base model. The realistic device still uses the 2.0.19 golden trace. A stock
2.0.19 controller falls back to the respective parent for these two classes.

`scripts/check-aes70-class-interop.mjs` verifies live member discovery, exact
registry resolution and calls to class-defined and inherited methods with the
unmodified 2.0.23 package.

## Corroboration: the compliancy-tool oracle (2026-08-26)

The [historical compliance-tool oracle](0005-mandatory-member-oracle.md)
provided a third independent reference. Its data stops at **AES70-2018** —
it predates the 2024 edition and the 2023-12-18 revision entirely. That makes it a clean
test of the renumbering hypothesis above, and it fails the test:

- Of the 16 classes, the oracle covers 12. **All 12 carry the normative XMI leaf**
  (`8` / `12` / `13`) — `OcaLibraryManager` 1.3.8, `OcaCodingManager` 1.3.12,
  `OcaFrequencyActuator` 1.1.1.8, `OcaFilterFIR` 1.1.1.12, `OcaBitstringActuator`
  1.1.1.1.13, and so on. **None** carries 98 / 102 / 114.
- The oracle disagrees with the XMI on ClassID for **zero** classes.

The older tool already used the normative values. This ruled out a recent
renumbering and confirmed a divergence in the 2.0.19 registry. The original
decision still applied to that version because Explorer needed its exact IDs.

The same oracle also settles the Property/Method ID question left open in the last bullet
of "Consequences". The oracle records an **explicit** `Index` attribute per member — not
declaration order. Against it, AES70.js disagrees on 13 of 462 shared members; the XMI's
declaration order disagrees on 155 of 477. XMI declaration order is therefore not MethodID,
showing why that comparison used the explicit numbering from AES70.js. (Of the 13, twelve are the methods of
`OcaTaskManager` — `AvailableSince="AES70-2018"`, wholly renumbered after the tool's last
update — and the thirteenth is the upstream duplicate
`OcaSignalGenerator.SetFrequency2` at both Index 2 and 4, where Index 2 is `SetFrequency1`
in both other models.)

## Scope of the risk

None of the 16 divergent classes appeared in the original MVP. `OcaSwitch` (1.1.1.4),
`OcaTemperatureSensor` (1.1.2.5), `OcaDynamics` (1.1.1.14), `OcaBlock` (1.1.3),
`OcaDeviceManager` (1.3.1), `OcaSubscriptionManager` (1.3.4) and the whole
`OcaRoot`→`OcaWorker`→`OcaActuator`/`OcaSensor` spine are byte-identical across both
sources. The amendment applies to the two classes introduced by issue #29.

## Consequences

- Check the current controller registry and the normative model when implementing
  another class from the historical discrepancy list. Cite this ADR at its
  definition site.
- The historical comparison used a truncated Annex A file. Current model
  generation reads the numbered wire coordinates from the complete pinned
  Annex A. [Model regeneration](../spec/README.md).
