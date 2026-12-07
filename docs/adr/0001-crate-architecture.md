# ADR-0001: Crate architecture

**Status:** accepted · 2026-08-25

## Context

We need an AES70 device stack that runs both on a desktop (the factory CLI) and on
embedded targets (no heap, no OS). AES70 has 119 classes, 92 enums and 108 structs;
hand-transcribing them is neither feasible nor safe.

## Decision

A Cargo workspace, layered so that `no_std` correctness is structural rather than a
discipline:

| Crate | `no_std` | Contents |
| --- | --- | --- |
| `oca-types` | yes, no alloc | Identity types (`OcaStatus`, `ClassId`, `ONo`, `PropertyId`, `MethodId`, `EventId`) and generated enum **data**. No codec dependency. |
| `oca-codec` | yes, no alloc | OCP.1 marshalling: `Encode`/`Decode` traits over byte cursors, PDU framing, keepalive. |
| `oca-core` | yes, `alloc` optional | Object model: the `OcaObject` dispatch trait, property/method tables, class registry, event plumbing. |
| `oca-classes` | yes, `alloc` optional | Concrete classes: `OcaRoot` → managers, `OcaBlock`, `OcaSwitch`, `OcaTemperatureSensor`, `OcaDynamics`. Largely generated. |
| `oca-device` | yes, `alloc` optional | Device runtime: session state machine, subscription registry, notification fan-out. Transport-agnostic — it consumes and produces byte slices. |
| `oca-net` | no (`std`) | TCP listener, mDNS/DNS-SD advertisement, timers. |
| `oca-factory` | no (`std`) | The CLI: YAML device description → spawned device. |

Dependencies point strictly downward. `oca-device` never names a socket; that inversion
is what lets the same runtime serve a desktop TCP listener and a bare-metal link layer.

### Allocation strategy

Core crates are `no_std` with an `alloc` feature (default on). Containers are abstracted
so a capacity-bounded backing store can be substituted on embedded targets. The device's
object tree is built once at construction and is immutable in shape thereafter, so a
device can be assembled from static storage.

### Code generation

`tools/` scripts already emit `docs/spec/class-model.json` and `docs/spec/datatypes.json`.
A generator consumes those and emits Rust into `oca-types` and `oca-classes`. Generated
files are **committed** (so a plain `cargo build` works without Python) and carry a
`// @generated` header naming the tool and input.

## Amendment (2026-08-25): where generated structs live

The original table put the 108 generated structs in `oca-types`. That is not buildable.
`oca-codec` depends on `oca-types`, and Cargo forbids the reverse edge — but nearly every
AES70 struct has fields typed as codec containers (`OcaString`, `OcaBlob`, `OcaListRef`,
`OcaMapRef`, …). Structs therefore cannot sit below the codec.

Actual split, mirroring the hand-written `OcaStatus`/`ClassId` precedent:

- `oca-types/src/generated/enums.rs` — enum and bitset **data** only: `repr`,
  discriminants, `TryFrom`/`From`. Zero codec dependency, so the identity layer stays a
  leaf.
- `oca-codec/src/generated/` — all 93 generated structs (data + `Encode`/`Decode`
  together), plus the `Encode`/`Decode` impls for the enums above.

The rejected alternative was hoisting the container types down into `oca-types` to make it
the leaf. That is arguably cleaner, but the codec already owns those types coherently and
the churn buys nothing the current split doesn't.

## Consequences

- Adding a class is a regeneration, not an editing session.
- Wire-format bugs are confined to one crate with no dependencies, so they can be fuzzed
  and differentially tested against AES70.js in isolation.
- The `std` boundary is one hop from the binary, keeping the embedded story honest.
