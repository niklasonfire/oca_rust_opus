# ADR-0007: One YAML, two targets — the device tree and its buffers are generated

**Status:** accepted · 2026-08-26 · amended 2026-08-27 (the derivation measured against a real
run, issue #13)
**Extends:** ADR-0004 (object model and dispatch) · **Affects:** `oca-factory`, `oca-ffi`, `docs/device-yaml.md`

## Context

`oca-factory` reads a YAML description and builds a `Device` at run time. On an embedded
target there is no filesystem and no heap, so that path does not exist. Something must
produce a tree anyway, and the oracle is strict about what it accepts: every `ONo` ≥ 4096,
every `Role` non-empty and unique among siblings, and — per `STACK-CONFORMANCE.md` — a real min and max
on every property whose getter returns `(value, min, max)`, because the suite *sets the
property to both*.

Four options were considered: a hand-written `const` tree, the YAML baked in with
`include_str!` and parsed into a static arena at boot, a Zephyr devicetree overlay, and
build-time code generation. The overlay is the most Zephyr-native and the most hostile to
ADR-0006's FreeRTOS goal. A hand-written tree guarantees the host and target trees drift.
Baking the YAML in pays for a parser at boot for a value known at build time.

The generator also has a target already written. `crates/oca-device/tests/unconfigured_bounds_round_trip.rs`
constructs a device by hand:

```rust
let mut root = OcaBlock::root_block();
let mut switch = OcaSwitch::new(SWITCH, Role::new("Switch"), ROOT_BLOCK, true);
let mut objects: [&mut dyn OcaObject; 6] = [&mut manager, &mut subscriptions, &mut root, …];
let mut nodes = [Node::UNSET; 6];
let buffers = DeviceBuffers::split(&mut storage)?;
Device::build(&mut nodes, &mut objects, &registry, buffers)?
```

That block is the generator's output format. It is not a new abstraction; it is the one the
tests already exercise.

## Decision

**A build-time generator reads the same YAML for both targets and emits the tree.** The host
build and the Zephyr build construct byte-identical object trees from one file, which is what
makes ADR-0008's golden trace a meaningful comparison rather than a coincidence.

The generator reuses `oca-factory`'s parser and — importantly — its **validation**. A tree
that `oca-factory` rejects at run time must fail the build, not fail the oracle.

### The buffers are generated too

The generator knows the object count, so it also emits the sizes:

```rust
pub const OBJECT_COUNT: usize = 11;
pub const SESSION_BUFFER: usize = 4096;
pub const DEVICE_BUFFER:  usize = 8192;
```

This replaces a constant somebody guessed with one derived from the device that actually
exists. Add ten objects and the buffers grow; delete them and the RAM comes back.

### Why `RECOMMENDED_SESSION_BUFFER` is the wrong number for a target

`session.rs` sets it to 65 536, and the doc comment names the source:

> AES70 Explorer batches up to 64 KiB, one observed capture carried 21 commands in a single
> PDU.

The [controller interop notes](../spec/controller-expectations.md) record the
observed batch behavior.
So 64 KiB is the **Controller's** own batching cap — the largest message AES70.js *can*
build, not one it was seen to build. `PduSize` is a `u32`; the protocol imposes no limit at
all. Four sessions at the recommended size cost 256 KiB, which is not a reasonable ask of an
MCU that also has a product to run.

The measured cost is far smaller. The same capture shows `type=1 count=2 size=54` — about 22
bytes per command plus a 10-byte header — and the worst observed batch is 21 commands, near
480 bytes.

The batch size is not arbitrary: AES70.js sends whatever its event loop queued in one turn,
and it queues work *per object in the tree*. The capture shows 13 commands to probe the
managers (ONo 1…13), roughly 9 per action object opened, and 21 against `OcaDeviceManager`.
Hence the derivation:

```
session_buffer ≈ 10 + 22 × (13 + probes_per_object × object_count),  rounded up, × safety
```

**The batch scales with our own tree, and a small device has a small tree.** That is the
whole justification for shrinking the number, and it is why the number must be *derived* from
the tree rather than configured next to it.

### A too-small buffer disconnects; it does not overflow

Worth stating because it changes how the risk is weighed. Nothing allocates, so a peer cannot
exhaust memory — a `PduSize` larger than the buffer is reported as terminal:

```rust
return Disposition::Close(CloseReason::Framing(CodecError::BufferFull { needed, available }));
```

A hostile peer costs one closed socket. The real risk is the *honest* controller whose legal
batch does not fit: the session dies and the Explorer shows nothing, with no clue on the
controller side. The failure is loud in a test and silent in the field, which is exactly why
ADR-0008 makes the measured margin a CI gate.

### The YAML may override, but not by accident

An author with a hard RAM budget can state a size. If the stated size is below the derived
one, the build **fails**, naming the derived value. Forcing it requires an explicit
acknowledgement key in the YAML, and the generator marks the constant as forced so the
conformance gate reports its margin loudly.

### The outbound buffer is the one that binds first

`RECOMMENDED_DEVICE_BUFFER` is 8192 (with floors of 64 / 128 / 192 for events, parameters and
outbound). `GetMembersRecursive` returns the whole tree in **one** response, and `STACK-CONFORMANCE.md`
calls that method "the gate — every later test depends on it". So a growing tree pressures the
*outbound* buffer before the session buffer. Both constants are derived from the same
`OBJECT_COUNT` for that reason.

## Consequences

- **One YAML is now load-bearing for two builds.** A change to it changes the generated tree,
  the buffer sizes and — by construction — the golden trace of ADR-0008. That is the intended
  coupling: it makes tree changes visible in review.
- **The generator must not diverge from `oca-factory`.** If they can drift, they will. The
  generator calls the factory's parser and validator; it does not re-implement them.
- **Statics, not stack.** Per ADR-0006 the generated objects are held in statics inside
  `oca-ffi`. The generator emits plain constructors; the cell lives in the shim.
- **`RECOMMENDED_SESSION_BUFFER` keeps its value and its meaning** — a host default that
  cannot lose to Explorer. It is no longer what an embedded build uses.
- **Deferred: a streaming framer.** Today the framer buffers a whole PDU before dispatching.
  Because the body is a list of independent sub-messages and `PduSize` arrives first, a framer
  that dispatched each sub-message as it completed would need only the largest *single
  command* (~100 bytes) instead of the largest *batch*, and the buffer would stop scaling with
  the tree. That is an `oca-codec` change facing the oracle's fragmentation proxy, so it is
  deliberately off the port's critical path. Revisit when a tree gets large enough to matter.
- **The derived formula is empirical, not normative.** It rests on one capture in
  `docs/spec/controller-expectations.md`. ADR-0008's largest-PDU counter exists to keep it
  honest against a real tree.

## Amendment: the derivation, measured against a real run

*Built and measured on issue #13 · 2026-08-27. Full record in
`docs/dev/zephyr-conformance.md`.*

The counter this ADR asked for exists — `SessionStats::largest_pdu`, reached from a host
through `oca_largest_pdu()` — and `scripts/run-zephyr-conformance.sh` now reports it after
every conformance run and fails when the margin is gone. Here is what the derivation predicts
for the 11-object `realistic.yaml` tree, and what the oracle actually sent:

| | Bytes |
| --- | --- |
| Predicted worst batch, `10 + 22 × (13 + 9 × 11)` | 2 474 |
| × `SAFETY` (2), rounded to a 512-byte granule → `SESSION_BUFFER` | **5 120** |
| `SESSION_PDU_BUDGET` = `SESSION_BUFFER / 2` — the gate | **2 560** |
| Largest `PduSize` AES70.js actually sent, whole run | **2 060** |

**The derivation is right, and it is not comfortable.** 2 060 against a predicted 2 474 is a
17 % error on a formula assembled from one capture, which is far better than it had any right
to be — and it leaves only 500 bytes, 24 %, between the measured worst batch and the gate. So
this ADR's central bet holds *and* the gate it asked for is a live one rather than a
decoration: a tree about a fifth larger, or an AES70.js that drains one more object per event
loop turn, trips it.

That also settles a question issue #12 raised and could not answer. It observed that the
largest PDU anywhere in the **golden trace** is 82 bytes and concluded the interesting margin
must be inbound. It was right, and the size of the gap is the reason the counter had to live
in `SessionStats` rather than be inferred from the trace: the trace records what the **Device**
*sends*, and the device's largest single response is twenty-five times smaller than the
**Controller's** largest batch. Nothing that reads the trace could ever have found 2 060.

**The number is not deterministic.** Four image runs reported 2 060, 1 992, 2 060, 2 060. That
is the same nondeterminism ADR-0008's equivalence rule already concedes — AES70.js emits
whatever its event loop queued in one turn — so the margin gate is a threshold test and must
never become an exact-value assertion. With 24 % of headroom the threshold is safe; anyone
narrowing it should re-measure across several runs first.

Three decisions this amendment records:

1. **The gate's threshold is `SAFETY`, not a new number.** ADR-0008 asked for "fail if the
   margin against the generated `SESSION_BUFFER` falls below ~50 %". Half the buffer *is* the
   safety factor this derivation multiplies by, read from the other end, so the two are one
   decision and the budget is emitted as `SESSION_PDU_BUDGET` beside the buffer rather than
   recomputed in a shell script. Crossing it does not mean the device is about to fail; it
   means the derivation's only defence against being wrong has been spent, and the next
   controller to batch a little harder loses its session.

2. **The budget follows the *emitted* size, not the derived one.** A description that forced
   its buffer down with `buffers.accept_undersized` is judged against the buffer it actually
   has, and the harness prints the forcing loudly beside the margin. That is what
   "the generator marks the constant as forced so the conformance gate reports its margin
   loudly" above cashes out to.

3. **A `PduSize` too large to accept is counted too**, from the header field, before the
   connection is closed on it. Otherwise the one number that proves the buffer is too small
   would be the one number the counter could never show.

**"Statics, not stack" is now measured too, on one target.** The same run reports the stack
high-water mark of the thread that makes the first call in — the one that builds the tree in
that frame before moving it into `.bss`. Zephyr's thread analyzer cannot run on `native_sim`
(`depends on !ARCH_POSIX`), so the application paints and scans the host pthread stack the
thread really runs on, which is the analyzer's own method applied to the right memory:

```
oca-stack: high-water 20952 bytes of 262144 painted     # both images, identically
```

**20 952 bytes, and it is reached before the first controller connects.** The mark does not
move again for the rest of the run, which is the Consequence above turned into an observation:
the tree is built in one call's frame and everything afterwards lives in `.bss`. Two things
follow. `CONFIG_MAIN_STACK_SIZE=32768` was a guess 1.56× the size of what the deep call
actually needs — 11 816 bytes spare, closer than a guess deserves to be — and on `native_sim` that
setting is not even in use, because ARCH_POSIX runs Zephyr threads on host pthread stacks. And
the number is x86-64's: a different ABI and a different code generator give different frames,
so a hardware port must re-measure, where it can simply switch `CONFIG_THREAD_ANALYZER` on.


## Amendment · Large trees (issue #28)

Derive the expected **inbound** batch as the smaller of the empirical
object-count estimate and the AES70.js default 65,536-byte batch cap. Apply
the existing 2× margin and rounding after that minimum. On the 3,003-object
description this changes `SESSION_BUFFER` from 1,189,888 to 131,072 bytes and
`SESSION_PDU_BUDGET` from 594,944 to 65,536 bytes. Across eight slots that
saves 8,470,528 bytes. The 21-object default still derives 9,216 bytes.
Explicit YAML overrides and the acknowledgement for undersized values
continue to compare against the corresponding derived sizes. The
`PduSize` gate continues to use half the emitted session buffer.

The **outbound** response grows with the list. Keep the 513,024-byte
`DEVICE_BUFFER` derivation for this tree, including 192,384 bytes of
parameter storage. Its largest response contains a 58,802-byte parameter
list, or 58,822 bytes with framing. The generated-device test decodes
all 3,000 descendants and checks that insufficient parameter storage
produces a parameter-free `BufferOverflow` response.

The embedded seam initializes each object and reference slot directly in
static storage via bounded initializer chunks. The previous 927,952-byte
aggregate already exceeded the 256 KiB probe window by itself. The large
debug C host passed startup under that limit. The baseline large release
archive took 43.07–43.76 s to rebuild with warm dependencies, and the
in-place build took 8.47–8.53 s. [Measurements and limits](../dev/large-trees.md).

At roughly 300 objects and above (329 with the current rounding) the derived
PduSize budget equals the default AES70.js batch cap. Default AES70.js batches
therefore stay within this gate once the cap applies. CI run 47004265765
observed 65,529 bytes against the 65,536-byte budget at 3,003 objects.
