# Stack conformance and implementation notes

Pure-Rust AES70 (OCA) **device** stack, plus a command-line factory that spawns
devices from YAML descriptions.

Acceptance test: DeutscheSoft's [AES70 Explorer](https://github.com/DeutscheSoft/aes70explorer)
must discover a spawned device, enumerate its object tree, read/write properties and
receive notifications. The tighter automated loop is AES70.js's device conformance
suite (`node tests/device.js tcp:127.0.0.1:65000`).

## Conformance terminology and implementation

| Term | Meaning |
| --- | --- |
| **OCA** | Open Control Architecture. AES70 is its standardisation. |
| **OCC** | OCA Class Structure — the class tree every device exposes (AES70-2). |
| **OCP.1** | The TCP/IP binary protocol carrying OCA (AES70-3). |
| **Device** | What we implement: a server exposing a tree of control objects. |
| **Controller** | What talks to us (AES70 Explorer). We never implement one. |
| **Controller session** | An OCP.1 session the Device opens for a Controller's TCP connection. Each running device runtime counts its own open Controller sessions. |
| **ONo** | Object Number. `u32`, unique per device, nonzero. 1–4095 reserved. |
| **Root Block** | The `OcaBlock` at ONo 100 containing every application object. |
| **Manager** | Singleton object at a fixed reserved ONo (DeviceManager=1, SubscriptionManager=4, …). |
| **Action object** | A non-manager object: worker (`OcaActuator`/`OcaSensor`) or agent. |
| **ClassID** | Lineage key, e.g. `1.1.1.4` = `OcaSwitch`. Encodes inheritance path. |
| **DefLevel** | Depth in the class tree at which a property/method/event is *defined*. |
| **PropertyID / MethodID** | `(DefLevel, Index)` pair. Identity of a member on the wire. |
| **EV1 / EV2** | Notification generations. EV2 (`Notification2`, PDU type 5) is current. |
| **Role** | Human-readable name of an object within its block. Empty is reserved for the root block. |
| **Generated tree** | The object tree, `Node` array and buffer constants `oca-codegen` emits from a device description at build time, so a target with no filesystem and no allocator still gets one (ADR-0007). Proven equal to the factory-built tree by `crates/oca-generated-tree/tests/seam.rs`. |
| **Derived buffer** | `SESSION_BUFFER` / `DEVICE_BUFFER`, computed from the **generated tree**'s object count. The session buffer sizes inbound framing against AES70.js's 64 KiB batching cap and the device buffer sizes outbound marshalling against the member list. A description may state a smaller size only with an explicit acknowledgement, which marks the constant *forced*. |
| **Golden trace** | Normalised record of every command a controller sent and every response/notification the device answered with, produced by a `CommandObserver`. The pass criterion both the host and the embedded build must reproduce (ADR-0008), committed at `tests/golden/conformance-trace.txt`. See `docs/dev/golden-trace.md`. |
| **Embedded seam** | `oca-ffi`: the **generated tree** behind a C ABI as a `no_std` `staticlib` with no allocator, so C owns the loop, the sockets and the clock (ADR-0006). The device entry points, including external property injection (ADR-0011), share one output callback keyed by **session**. Proved by a host C program the oracle runs against; see `docs/dev/embedded-seam.md`. |
| **Raw event log** | What a **Device** outside this process writes instead of a **golden trace**: every dispatched command and every outbound PDU, verbatim, in emission order. `oca-factory trace-replay` normalises it through the same recorder an in-process device uses, so the rules have one implementation. |
| **Canned exchange** | A fixed OCP.1 byte vector and a table of made-up timestamps, fed to the **embedded seam** with no sockets and no wall clock, whose answers are compared against `tests/golden/canned-pdus.txt`. One definition in `crates/oca-ffi/canned/`, two hosts: the build machine and the simulator. It is what tells a port that the triple, the libc and the panic path are right *before* a network is involved (issue #11); see `docs/dev/zephyr-smoke.md`. |
| **Zephyr conformance run** | The oracle against a **Device** on `native_sim`, over Zephyr's own TCP/IP stack on a TAP interface, with the simulator slowed to real time (`CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME`). The C shim owns the sockets, the clock and the session-to-socket table; the pass criterion is a matching **golden trace**. `scripts/run-zephyr-conformance.sh`, `docs/dev/zephyr-conformance.md` (ADR-0008, issue #12). |
| **Buffer margin** | The largest `PduSize` a **Controller** actually sent (`SessionStats::largest_pdu`, exposed by `oca_largest_pdu()`) against `SESSION_PDU_BUDGET` — half the **derived buffer**, which is the safety factor ADR-0007's derivation multiplies by. A **Zephyr conformance run** reports it and fails below it. Measured 2 060 of 2 560; what it guards is the honest controller whose legal batch does not fit, not memory exhaustion (issue #13). |
| **Interactive Zephyr run** | The same image a **Zephyr conformance run** builds, left running in the foreground with its port relayed out of the container to the host, so a **Controller** driven by hand (AES70 Explorer, as a static destination — there is no discovery) can reach it. Opt-in and not a gate: no **golden trace**, no **buffer margin**. `scripts/run-zephyr-device.sh`, `docs/dev/zephyr-explorer.md` (issue #15). |
| **Trace equivalence** | How two golden traces are judged: a **multiset** on the key `(session, ONo, MethodID)`, whose value is the command's status and the PDUs it provoked, themselves order-insensitive. The controller-chosen handle is blanked; ordering between commands is not compared, because the oracle randomises it. Decided on issue #6, amended into ADR-0008. |

## Authoritative sources

AES70 publishes the normative class and wire models as Annex A to AES70-2
and AES70-3. [Model regeneration](docs/spec/README.md) records the exact
source files and the extraction commands.

| File | What | Source |
| --- | --- | --- |
| `docs/spec/class-model.json` | ClassIDs, versions, parents and numbered properties, methods and events | AES70-2-2024 Annex A via `tools/extract_class_model.py` |
| `docs/spec/datatypes.json` | The Stack's base types, enums, structs and wire layouts | AES70-2 and AES70-3 Annex A via `tools/extract_datatypes.py` |
| `docs/spec/controller-expectations.md` | Explorer interoperability behavior | Project wire observations and controller references |

AES70.js is the library AES70 Explorer runs on. The realistic device is verified
against the pinned 2.0.19 oracle. The stock 2.0.23 interop check verifies
the normative ClassIDs for `OcaFrequencyActuator` and `OcaStringSensor`.
See [ADR-0002](docs/adr/0002-classid-source-of-truth.md).

The Stack's in-tree dispatch checks exercise current model metadata and
device behavior. [ADR-0005](docs/adr/0005-mandatory-member-oracle.md) records
the earlier comparison with the AES70-2018 compliance tool.

Reference clones live in `.reference/` (gitignored).

## Conformance floor

A minimally conformant device needs exactly three objects:

| ONo | Class |
| --- | --- |
| 1 | `OcaDeviceManager` |
| 4 | `OcaSubscriptionManager` |
| 100 | `OcaBlock` (root block) |

Methods that exist in a class but are not implemented must still **dispatch and return
`NotImplemented` (8)** — never drop the command.

### What the conformance suite actually demands

The spec's floor is not the real bar. AES70.js's `tests/device.js` additionally requires:

- Every object in the tree has **ONo ≥ 4096** (the reserved range is 1–4095, and the
  suite enforces the boundary).
- `OcaBlock.GetMembers` **and** `GetMembersRecursive` — tree discovery is the gate; every
  later test depends on it. `GetActionObjects` alone is not enough.
- `OcaRoot`: `GetRole` (non-empty, unique among siblings), `GetClassIdentification`,
  `GetOwner`.
- **Locking**: `GetLockable`, `LockTotal`, `Unlock`, with correct multi-client semantics —
  the suite opens a second connection and expects `Locked` (3) for the loser. Lock state is
  therefore per-session, not per-object-global.
- **Both subscription generations**: the suite probes EV2 `AddSubscription2` and *falls
  back to* classic `AddSubscription`. We implement both.
- Property set → `PropertyChanged` / `CurrentChanged` notification delivery.
- **A "value + range" getter's min and max are not decoration.** For every property whose
  getter returns `(value, min, max)`, the suite *sets the property to that min and to that
  max* and requires both round-trips. An object that reports `0..=0` is telling the suite to
  drive it out of range, so bounds have to be real on *every* construction path — a
  hand-built device, not just a factory-spawned one. They are seeded in the generated
  classes for that reason; see `docs/dev/conformance-status.md`.

⚠ The suite **exits 0 even when tests fail** — only infrastructure throws exit 1, and
`check()` failures print without flipping a test's verdict. `scripts/run-conformance.sh`
greps the output and exits 2 instead. Never trust the raw exit code.

## Non-negotiable wire facts

These are the ones that silently break interop:

- **The device must answer a controller's KeepAlive with its own KeepAlive before the
  controller will send any command.** AES70 Explorer blocks on this and reports nothing.
- `OcaString`'s `u16` length prefix counts **UTF-8 codepoints, not bytes**.
- KeepAlive units are discriminated purely by PDU length: `PduSize` 11 → `u16` seconds,
  13 → `u32` milliseconds.
- Everything is big-endian. `SyncVal` = `0x3B`, and `PduSize` excludes it.
- **`ProtocolVersion` on the wire is 4, not 1.** AES70-3's prose says 1; AES70.js maps
  AES70-2024 → 4 and that is what a real controller sends. Confirmed by golden vector.
- Dead-peer timeout is 3 missed heartbeat intervals.

## Constraints

- No `unsafe` outside the **embedded seam**. `#![forbid(unsafe_code)]` in every crate but
  `oca-ffi`, which a C ABI cannot be written under — `#[no_mangle]` alone trips it. That one
  crate says `deny` and carries an `#[allow(unsafe_code)]` on each FFI item, so the claim is
  enforced by the compiler in both directions (ADR-0006).
- Core crates are `no_std`, allocation-optional, so the stack runs on embedded targets.
  `std` is confined to transport, discovery and the factory binary.
- Class/type definitions are **generated** from the JSON models, never hand-transcribed.
