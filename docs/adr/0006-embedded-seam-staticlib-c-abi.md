# ADR-0006: The embedded seam — a sans-io `staticlib` behind a C ABI

**Status:** accepted · 2026-08-26 · amended 2026-08-27 (built and proved against the oracle, issue #10) ·
amended 2026-08-27 (linked into Zephyr; the panic route corrected, issue #11) ·
amended 2026-08-27 (the shim carried a real network unchanged, issue #12) ·
amended 2026-08-27 (a read-only diagnostic, issue #13) ·
amended 2026-12-01 (external property injection, [ADR-0011](0011-external-property-changes.md))
**Extends:** ADR-0001 (crate architecture) · **Affects:** new crate `oca-ffi`, no existing crate

## Context

The stack has to run inside an embedded product. Zephyr is the first host, because
`native_sim` gives a full RTOS with real networking and no hardware. The eventual silicon is
undecided, and FreeRTOS is a live possibility. Two constraints are fixed: **no heap on the
device path**, and the existing `#![forbid(unsafe_code)]` in every crate.

Neither constraint is new work. `cargo build -p oca-device --no-default-features` compiles
clean today — `alloc` is already a per-crate opt-out feature, and the `String` occurrences
throughout the tree are `OcaString`, which is inline-sized. ADR-0001 already put the
transport outside the runtime, and `time.rs` states the invariant the port depends on:

> the runtime is a pure function of `(state, input, now)` — which is also what makes the
> keep-alive state machine testable without sleeping.

So the port is not a rewrite. It is a build integration, a transport, and a way to construct
a tree without a filesystem (ADR-0007).

Four shapes were considered for where Rust stops and Zephyr starts:

| | Shape | Rejected because |
| --- | --- | --- |
| A | Cargo builds a `staticlib`, CMake links it | **chosen** |
| B | `zephyr-lang-rust` west module | Upstream is experimental and pins a Zephyr version range into this repo permanently. Buys safe wrappers we barely need, given the runtime touches no OS primitive. |
| C | Rust owns `main`, Zephyr is a libc-ish blob consumed via bindgen | Puts every socket call behind `unsafe` in Rust and makes the RTOS swap a Rust-side change. |
| D | Skip Zephyr's net stack, run `smoltcp` on a raw NIC | Discards the one thing `native_sim` is for: exercising a real TCP stack against the oracle's fragmentation proxy. |

A wins on exactly one criterion, and it is the criterion that matters: a FreeRTOS port
becomes a new C shim, not a new Rust build.

## Decision

**`oca-ffi` is a new crate producing a `staticlib`. Zephyr's CMake links it. The C side owns
the loop, the sockets and the clock.** The Rust library is sans-io.

### The interface is a mirror, not a design

The C device entry points wrap the Rust API. [ADR-0011](0011-external-property-changes.md)
adds external property injection to the original interface.

| C | Rust |
| --- | --- |
| `oca_session_open(fd) -> uint32_t` | `Device::open_session` + `Session::new` |
| `oca_feed(session, bytes, len, now_ms)` | `Device::feed(&mut session, bytes, now, out)` |
| `oca_tick(session, now_ms)` | `Device::poll(&mut session, now, out)` |
| `oca_notify(ono, prop, change)` | `Device::notify_property_changed` |
| `oca_inject_property_changed(ono, prop, bytes, len, out)` | `Device::inject_property_changed` |
| `oca_session_close(session)` | `Device::close_session` |

Nothing is invented. `feed` and `poll` already take `now: Millis` as a parameter, which is
what makes "the C side owns the clock" a zero-cost decision rather than a refactor.

### One callback, because `Transmit` routes by session

`transport.rs` explains why the output cannot be a return value:

> A response goes back on the connection its command arrived on, but a notification does
> not: a `SetPosition` on session A must produce an `Ocp1Notification2` on every *other*
> session subscribed to that object.

So `oca-ffi` implements `Transmit` over one C function pointer:

```c
void (*oca_transmit_fn)(uint32_t session, const uint8_t *pdu, size_t len);
```

Rejected alternative: a per-session outbox that C drains. It needs a fixed-capacity queue per
session — memory spent to re-implement what the transport already does. `Transmit`'s contract
already assigns back-pressure and short writes to the transport, so C is the correct owner.

The C side therefore holds exactly one piece of device state: a **session → socket** table.

### `unsafe` is contained in `oca-ffi`, and nowhere else

`forbid(unsafe_code)` rejects the C ABI outright. Verified:

```
error: usage of the unsafe `#[no_mangle]` attribute
note: the lint level is defined here
  --> src/lib.rs:2:11  #![forbid(unsafe_code)]
```

`oca-ffi` therefore sets `deny(unsafe_code)` — not `forbid` — and carries `#[allow(unsafe_code)]`
on each individual FFI item. The seven existing crates keep `forbid` unchanged, so the
project-wide claim in `STACK-CONFORMANCE.md` narrows to a precise one: *no `unsafe` outside the FFI
shim*, enforced by the compiler in both directions.

### Panics abort

A `no_std` `staticlib` does not link otherwise. Verified:

```
error: unwinding panics are not supported without std
```

`oca-ffi` sets `panic = "abort"` in both profiles and supplies a `#[panic_handler]` that
routes to Zephyr's fatal-error path. This is also the correct semantic: unwinding across a C
ABI boundary is undefined, and `oca-core`'s doc comment already promises "no panics on any
input a peer controls".

### Object lifetime: statics, not a stack frame

Because C owns the loop, `oca_feed` returns between calls and the `Device` must outlive every
call — `'static`. The construction pattern in `crates/oca-device/tests/` builds its objects as
locals and runs the device inside a closure; that shape is unavailable here. `oca-ffi` holds
the objects, the node array and the buffers in statics via a `StaticCell`-style one-shot cell.
The cell crate contains `unsafe`; it is a dependency, not our code, and it sits in the one
crate already permitted to.

This is also the right call for the target: Zephyr thread stacks are commonly 2–8 KiB, and
the tree plus buffers do not fit there. `.bss` is where they belong.

## Consequences

- **A FreeRTOS port is a C file.** The Rust side does not change. That is the whole reason A
  was chosen over B and C, and it is the thing to protect in review.
- **`oca-net` is untouched and stays the host transport.** The host build and the Zephyr build
  therefore differ only below `Transmit` — which is precisely the boundary ADR-0008's golden
  trace compares across.
- **CMake does not track Rust sources.** The `add_custom_command` must list them in `DEPENDS`
  by hand, or a stale `.a` gets linked silently. Prefer a glob-generated dependency list and
  treat a missing rebuild as a CI bug, not a developer habit.
- **The target triple must match the Zephyr ABI** (float ABI, CPU flags) on hardware. On
  `native_sim` the output is a host Linux binary, and the Rust `staticlib` and the Zephyr
  image must agree about libc. ~~*Not yet verified — first task of the port.*~~ **Verified
  on issue #11** — and the triple turned out to be a property of the board variant, not of
  the simulator; see the amendment below.
- **The C header is hand-written or `cbindgen`-generated, and either way it is maintained.**
  Five functions and one function-pointer typedef is small enough that hand-written wins until
  it does not.
- **`Device::notify` (raw payload) is deliberately not exported.** `oca_notify` takes an
  `ONo`, a `PropertyId` and a change type, and lets `notify_property_changed` marshal. An FFI
  that accepts a pre-marshalled event payload from C would put wire-format correctness in the
  hands of the shim, where no test can see it.

## Amendment: what the build settled, and four places the sketch was not quite right

*Built and measured on issue #10 · 2026-08-27. Full record in `docs/dev/embedded-seam.md`.*

`crates/oca-ffi` exists, `crates/oca-ffi/host/oca-host.c` drives it over real sockets, and
`scripts/run-ffi-conformance.sh` runs the oracle against it through the unmodified
`scripts/run-conformance.sh`. The suite passes, and the trace the run produces is
**byte-identical** to `tests/golden/conformance-trace.txt` — stronger than the multiset rule
ADR-0008 asks for. Everything above held. Four details did not survive contact:

1. **`oca_session_open` takes `now_ms`, not `fd`.** The `fd` in the table above was dead
   weight: the C side owns the session-to-socket table, so the library never learns what a
   socket is. What it *does* need is the clock — a session whose heartbeat started at zero
   while the host's clock is elsewhere is declared dead before its first `KeepAlive`. The
   signature is `oca_session_open(uint64_t now_ms)`, and it returns `0` when
   `OCA_MAX_SESSIONS` connections are already open.

2. **The `Transmit` callback is a parameter.** `oca_feed`, `oca_tick` and `oca_notify`
   each take `oca_transmit_fn`, mirroring the Rust API. External injection uses
   the same callback as described in [ADR-0011](0011-external-property-changes.md).

3. **The trace entry point is behind a non-default Cargo feature.** ADR-0008 makes the
   golden trace the pass criterion for this build, and a `TraceRecorder` needs the device in
   the same process. `oca_trace` reports each dispatched command to a host callback; the
   PDUs need no hook of their own, because `oca_transmit_fn` already hands the host every
   one, in the same order. The host logs both streams verbatim and `oca-factory trace-replay`
   normalises them through the one implementation of the rules. It is gated on
   `--features trace`. The harness runs the oracle against *both* builds.
   [ADR-0011](0011-external-property-changes.md) later extended the default interface.

4. **`panic = "abort"` was necessary but not sufficient to link.** The prebuilt `core` rlib
   is compiled for a target that has unwinding and emits a `DW.ref.rust_eh_personality`
   relocation, so a C link fails with `undefined reference to rust_eh_personality` however
   this crate is compiled. `oca-ffi` defines an empty `extern "C" fn rust_eh_personality()`;
   the real lang item is nightly-only and rebuilding `core` needs `-Z build-std`. Sound
   because nothing unwinds. **Issue #11's CMake link needs this too.**

Two consequences the ADR did not anticipate, both about cargo rather than about C:

- **`oca-ffi` is a workspace member but not a default member.** The v2 resolver unifies
  features across everything built in one invocation, and `oca-net` and `oca-factory` both
  want `oca-device/alloc`. A plain `cargo build` would switch `alloc` on underneath the one
  crate that links without `std`, and the link fails with *no global memory allocator
  found*. Build and lint it with `-p oca-ffi`.
- **The crate can have no Rust test target** (`[lib] test = false`): a test harness links
  `std`, whose `panic_impl` collides with the `#[panic_handler]`. The C program is the test,
  and it carries a `--selftest` mode that drives the device entry points, including
  `oca_notify` and the injection call added in [ADR-0011](0011-external-property-changes.md).

## Amendment: the archive is in a Zephyr image, and "panics abort" needed one more sentence

*Built and measured on issue #11 · 2026-08-27. Full record in `docs/dev/zephyr-smoke.md`.*

`zephyr/oca-smoke` links `liboca_ffi.a` through CMake and runs it on `native_sim`. Shape A
held: the Rust side did not change to be linked into an RTOS, and the port is a `CMakeLists`,
a `prj.conf` and a 60-line `main.c`. Three things this ADR asserted needed correcting or
completing.

1. **"Panics abort" is right; "routes to Zephyr's fatal-error path" is not automatic.** The
   `#[panic_handler]` calls `abort()`, and this ADR assumed the RTOS's libc would provide one
   that reaches the fatal-error handler. It does on an embedded libc
   (`CONFIG_COMMON_LIBC_ABORT` → `k_panic()`), but `native_sim` is a `NATIVE_BUILD`, where
   Zephyr defaults to `CONFIG_EXTERNAL_LIBC=y` and does not compile `lib/libc/common` at all
   — so `abort()` is the *host glibc's*, and a panic would die by `SIGABRT` with Zephyr never
   hearing about it. The application defines `abort()` itself and calls `k_panic()`. That is
   not a workaround: where a fatal error goes belongs to the C side, exactly like the loop,
   the sockets and the clock, and a FreeRTOS port will answer it differently again.

2. **There is a seventh entry point, behind a non-default cargo feature.** `oca_panic_probe()`
   panics on purpose, under `--features panic-probe`, so that point 1 is demonstrated rather
   than argued. Like `oca_trace` it is absent from the shipping ABI, and the image that
   carries it is a different image from the one that answers PDUs.

3. **The target triple is a property of the board, not of "Zephyr".** `native_sim` builds a
   32-bit image (`i686-unknown-linux-gnu`) and `native_sim/native/64` a 64-bit one
   (`x86_64-unknown-linux-gnu`). `zephyr/oca-smoke/CMakeLists.txt` reads Zephyr's own
   `CONFIG_64BIT` rather than hardcoding one, which is the general form of this
   Consequence's "the target triple must match the Zephyr ABI".

The Consequence about CMake not tracking Rust sources survived contact exactly as written,
and is now enforced: the `DEPENDS` list covers every `.rs` and `Cargo.toml` under `crates/`,
the device description the **generated tree** comes from, and the lockfile and toolchain
file, and `scripts/run-zephyr-smoke.sh` proves the list is real by editing an exported
constant and reading the new value off the simulator's console.

The two open items in "Consequences" are now closed for the host: `nm` on the archive shows
no allocator symbol (`scripts/check-no-allocator.sh`, run over both feature sets by the
harness), and the C header is hand-written and maintained at
`crates/oca-ffi/include/oca_ffi.h`. The libc question is settled for `native_sim` in
ADR-0008's own amendment; what this issue adds is the symbol list a link must satisfy —
`abort`, `memcpy`, `memset`, `memmove`, `memcmp`, `bcmp` and `fma`.

## Amendment: the shim carried a real network, and the Rust side did not move

*Built and measured on issue #12 · 2026-08-27. Full record in
`docs/dev/zephyr-conformance.md`.*

`zephyr/oca-conformance` puts the same archive behind Zephyr's own TCP/IP stack on a TAP
interface and lets the unmodifiable oracle run against it. It passes, and the run's
normalised trace is byte-identical to `tests/golden/conformance-trace.txt`. Shape A held
completely: **not one line of Rust changed** to go from a host `poll()` loop to an RTOS on a
real network. The port is a `CMakeLists.txt`, a `prj.conf` and a `main.c` that is
`crates/oca-ffi/host/oca-host.c` with `poll`/`recv`/`send` replaced by `zsock_poll`/
`zsock_recv`/`zsock_send`. That is the claim this ADR made when it chose A over B and C, and
it is now measured rather than argued.

Three things this adds to what a port inherits, none of them a correction:

1. **Call the RTOS's sockets by their unambiguous names.** `native_sim` links against the
   host glibc, so a bare `socket()` in the shim compiles, links and *works* — against the
   host's network stack, silently turning the run back into the offloaded-socket variant
   ADR-0008 rejected. The shim uses `zsock_*` throughout for that reason. A hardware port
   will not have this hazard; a simulator port will have it again.

2. **Where output goes is the shim's, and on a target it may be a console.** The traced build
   writes its **raw event log** to `printk` rather than to a file, prefixed so the harness can
   separate it from the RTOS's own output. Nothing in the ABI changed to allow that: the two
   streams were always `oca_trace` and `oca_transmit_fn`.

3. **The thread that calls in is the loop thread**, and it is the one that needs the stack
   headroom this ADR's "Object lifetime" section describes, because the tree is built in the
   first call's frame before moving into `.bss`.

## Amendment: a read-only diagnostic beside the device entry points

*Added on issue #13 · 2026-08-27.*

The original device ABI had five entry points. `oca_trace` and `oca_panic_probe`
are feature-gated. **`oca_largest_pdu()` is exported in the default build** as a
diagnostic independent of the device loop.
[ADR-0011](0011-external-property-changes.md) later added the default
`oca_inject_property_changed` entry point.

The obligation it discharges is ADR-0007's: the framing buffer is derived from the object
count on the strength of one capture, so the derivation has to be checked against what a real
controller sends. The counter itself is `oca-device`'s (`SessionStats::largest_pdu`), but a
session's counters die with the connection, and the session that sent the largest batch is
usually one that hung up long before anybody asks. Something in the library has to keep the
high-water mark, and something has to hand it out.

The diagnostic has three properties that keep it independent of the device loop.

1. **It is not protocol surface.** It takes no session, transmits nothing, takes no callback
   and cannot change what the device answers. A port that never calls it is complete, and the
   loop in `oca_ffi.h` is unchanged.
2. **The alternative was worse.** Behind `--features trace` it would exist only in the
   instrumented image, and the buffer margin of the library that *ships* would then be
   inferred from a different binary — the exact assumption the two-image harness exists to
   refuse.
3. **It is the pattern already here.** `OCA_SESSION_BUFFER_FORCED` was exported for the same
   gate and the same reason: the harness reads the built library rather than re-deriving the
   YAML. `OCA_SESSION_PDU_BUDGET` joins it, and `oca_largest_pdu()` is the one fact among them
   that cannot be a `static`.

A product integrator gets something out of it too, which is the honest test of whether it
belongs in the shipping build: the failure ADR-0007 describes — an honest controller whose
legal batch does not fit — is silent in the field, and this is the only number that shows it
coming.
