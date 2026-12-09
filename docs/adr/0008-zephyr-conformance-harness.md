# ADR-0008: Testing the Zephyr build — real TCP, a pinned container, a golden trace

**Status:** accepted · 2026-08-26 · amended 2026-08-27 (equivalence criterion, decided on #6) ·
amended 2026-08-27 (image pin confirmed, issue #9) ·
amended 2026-08-27 (triple, libc and panic path measured on the simulator, issue #11) ·
amended 2026-08-27 (real time verified, TAP addresses corrected, oracle green, issue #12) ·
amended 2026-08-27 (both memory gates delivered, thread analyzer replaced, issue #13) ·
amended 2026-08-27 (an opt-in interactive path publishes the port, issue #15)
**Extends:** ADR-0006, ADR-0007 · **Affects:** `scripts/`, CI, `tests/golden/`, `docker/`

## Context

The acceptance criterion does not change for the embedded build. AES70.js's `tests/device.js`
is the oracle, it is unmodifiable, and `scripts/run-conformance.sh` already wraps it —
including the trap that the suite **exits 0 even when tests fail**, which is why the script
greps for `\tfailed` and exits 2.

The script's whole interface is a host and a port:

```
Usage: scripts/run-conformance.sh [host:port]
```

It does not care what answers there. So the entire test problem reduces to: *make the Zephyr
build answer TCP on a port the oracle can reach*. mDNS is not on the oracle path at all,
which is why discovery is not part of this decision.

`native_sim` offers two ways, testing very different things:

- **T1, a TAP interface.** `eth_native_tap` creates `zeth` on the Linux host (~~host
  192.0.2.1, Zephyr 192.0.2.2~~ — the two are the other way round; corrected in the issue #12
  amendment). The traffic goes through the **real Zephyr TCP/IP stack**.
- **T2, offloaded sockets.** Socket calls are forwarded to the host's sockets. No root, no
  setup — and Zephyr's networking is not exercised.

T2 proves the `oca-ffi` seam and the generated tree, both of which the host build already
covers. It proves nothing about the stack where interop bugs actually live: segment
boundaries, the receive window, delayed acknowledgements. The oracle deliberately re-runs
every test through a `FragmentationProxy` that splits writes at random byte offsets — that
adversary is only meaningful against a real stack.

## Decision

**T1 from the beginning. The oracle runs inside a pinned Zephyr container, against the real
Zephyr TCP/IP stack, and the pass criterion is a golden trace.**

### Simulated time is the first thing to get right

`native_sim` runs its clock as fast as it can by default. The oracle is a Node process on the
host wall clock. `STACK-CONFORMANCE.md` records the consequence:

> Dead-peer timeout is 3 missed heartbeat intervals.

A free-running simulated clock declares the **Controller** dead before its second
**KeepAlive** arrives, and every test fails for a reason that looks like a protocol bug.
Real-time mode must be on (Zephyr spells it `CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME`, with a
`--rt` command-line switch — ~~*symbol unverified here, the problem is not*~~ **verified on
issue #12; both names are right, see the amendment below**).

ADR-0006's decision that C owns the clock is what keeps this containable: the simulator clock
enters through `oca_tick(now_ms)` and nowhere else.

### The environment is pinned, and the oracle lives inside it

Base on the official image, `ghcr.io/zephyrproject-rtos/zephyr-build`, **pinned to a release
tag and ideally a digest — never `latest`**. This follows from the pass criterion, not from
taste: if the base image moves, the trace can change and nothing distinguishes "our bug" from
"their bump".

The image ships the Zephyr SDK and neither of the other two tools, so a derived `Dockerfile`
adds `rustup` with the `native_sim` target triple, plus Node and the AES70.js
conformance clone (`.reference/aes70js-testsuite`, per `run-conformance.sh`).

**The oracle runs inside the container.** Running it outside would insert a second network
boundary into a test whose entire subject is a network boundary.

T1 needs two flags, and the container's own namespace then isolates `zeth`:

```
docker run --cap-add=NET_ADMIN --device=/dev/net/tun …
```

### The pass criterion: a normalised golden trace

"Byte-identical on both builds" is the goal, but taken literally it cannot pass. Three
differences are legal: KeepAlive PDUs come from a timer and will not align; TCP segmentation
differs by design under the fragmentation proxy; wall-clock durations appear in output.

The criterion is therefore stated over **normalised whole PDUs**:

- Compare PDUs, never TCP segments. The framer already provides that boundary.
- **Drop** every KeepAlive PDU (`PduType` 4) from both traces.
- **Keep** every response and every `Ocp1Notification2` with full bytes.
- **Keep** the provoking command: `ONo`, MethodID, status.

The comparison is against a **checked-in golden file**, not between two live runs:

```
tests/golden/conformance-trace.txt   ← produced by the host build, committed
```

Both builds must match it. A change to either build that alters the trace must update the
file in the same commit, where a reviewer sees exactly what moved.

**Prerequisite, and the first task of the whole port:** run the oracle twice against the host
build and diff the traces. If they are not already identical, this criterion is unreachable
and the reason must be understood before any Zephyr work starts.

#### Amendment: what "must match" means, and the handle ordering claim that was wrong

*Decided on issue #6 · measured on issue #7 · 2026-08-27.*

This ADR originally said:

> Everything else must match byte for byte. `SessionId` and handle ordering are deterministic
> — `open_session` counts up, and the oracle probes ONo 1…13 in a fixed order — so a mismatch
> there is a real finding, not noise.

The first half holds. **The second half is wrong, and the prerequisite run proved it.** The
host build is deterministic; the oracle is not. `Locking` and `PropertyChanges` both extend
`ObjectTest`, whose `run()` starts one async task per discovered object and awaits them with
`Promise.all`, so the order the **Controller** emits commands in — and hence which handle
AES70.js gives each command — is decided by the Node event loop. Eleven of fourteen control
sessions were byte-identical across four runs; the other three were permutations of each other
with the handles following the positions. The oracle is unmodifiable, so the claim does not
generalise past the manager-probing phase and a position-for-position criterion cannot gate
anything.

This is the case the "Consequences" section reserved for an explicit ruling. The ruling:

> **Equivalence is judged as a multiset on the key `(session, ONo, MethodID)`.** Each command
> is keyed by session number, **ONo** and MethodID; the PDUs it provoked are compared
> order-insensitively as a multiset. The controller-chosen handle is blanked before
> comparison. Ordering between commands is not part of the criterion.

What that changes, and what it costs:

- **The handle leaves the comparison.** It is blanked in the `cmd` line and inside the
  response PDU. Handle echoing is a real wire obligation and stays covered by
  `crates/oca-device/tests/device_reset.rs` and `crates/oca-codec`'s batch round-trip, where
  no live controller chooses the value.
- **Ordering between commands leaves the comparison.** That is precisely what the oracle
  randomises, so it was never observable through this route. Ordering *within* one command —
  a notification raised before the response, and every notification the command owes — is
  still compared, and it also settles the open question this ADR recorded about notification
  fan-out order across subscribed sessions: a fan-out's notifications are one command's
  answer, compared as a set.
- **Everything the device chooses still matches byte for byte:** status, response length and
  every parameter byte, every notification whole, and the session each was delivered to.
- **The golden file is byte-reproducible.** The recorder emits records in canonical order — by
  key, then by the record's own text — so sorting the multiset *is* comparing it. Six oracle
  runs against the host build produced six byte-identical normalised traces, and
  `tests/golden/conformance-trace.txt` is committed: 1578 lines, 756 commands, 14 sessions.
- **`SessionId` is now part of the key.** Anything that changes how the harness waits for the
  port shifts every session number and invalidates the golden file wholesale.

`docs/dev/golden-trace.md` carries the evidence and the format; `oca_factory::trace` is the
implementation; `crates/oca-factory/tests/trace.rs` asserts each rule.

### Where the trace comes from

`Device::observe` takes a `CommandObserver`; installing one on both builds yields the trace
directly, with no wire tap and no dependence on the oracle's own output format. The oracle's
printed output is coarse — pass or fail per test. The observer trace names the **first**
command where the two builds diverge, which is the one worth debugging.

### Gates that ride along with the same run

The oracle exercises the deepest path the device owns — dispatch inside fan-out inside
framing — so the run is also the best measurement available without hardware:

- **No heap, proven at link time.** `nm` the Rust `staticlib` and fail on `malloc`, `calloc`
  or `k_malloc`; set `CONFIG_HEAP_MEM_POOL_SIZE=0`. ADR-0007's constraint becomes a test
  rather than a promise, and a dependency that quietly wants an allocator is caught in CI.
- **Buffer margin.** Add a largest-`PduSize` counter to `SessionStats`, print it after the
  run, and fail if the margin against the generated `SESSION_BUFFER` falls below ~50 %. This
  is what keeps ADR-0007's derivation honest against a real tree.
- **Stack high-water mark**, via Zephyr's thread analyzer.

## Consequences

- **CI needs `NET_ADMIN` and `/dev/net/tun`.** That is the price of testing the real stack,
  and it was paid knowingly. A user-namespace variant (`unshare --user --map-root-user --net`)
  exists as a fallback for environments that refuse the capability.
- **The container defines the test.** A developer running the oracle outside it may get a
  different trace. The golden file belongs to the container and CI is the authority.
- **The golden file is the review surface for behaviour.** This is the point, and also the
  cost: unrelated work that legitimately changes responses now touches a large diff.
- ~~**One open question, deliberately recorded:** notification ordering when a single command
  changes a property two sessions subscribe to. The fan-out walks the registry, whose order
  depends on subscription arrival order. It should be identical on both builds; if it ever is
  not, that is the one divergence that could be legal rather than a defect, and it must be
  ruled on explicitly rather than normalised away by reflex.~~ **Ruled on** — see the
  amendment above. A fan-out's notifications are one command's answer and are compared as a
  set, so registry walk order is out; *which* sessions were notified, and with what bytes, is
  in. The ordering that actually forced the ruling was not this one but the oracle's own.
- **What the oracle cannot see, and therefore what the second suite must cover:** discovery, a
  reboot, a controller that vanishes mid-session, and long-run stability. The oracle checks
  one short session. Hardware bugs come from that list.
- ~~**Unverified in this ADR, to be confirmed on first contact:** the real-time config symbol,
  the exact image tag and what the image already ships, and whether the Rust `staticlib` and
  the `native_sim` image agree on libc.~~ **The image pin, what it ships, and the libc
  question are confirmed** — see the amendment below. The real-time config symbol remains
  unverified; it is #12's concern, not this ticket's.

#### Amendment: the image pin, confirmed, and two assumptions corrected (issue #9)

*Decided and measured on issue #9 · 2026-08-27.*

Issue #9 built `docker/zephyr-build/Dockerfile` and pinned it — see
`docs/dev/zephyr-container.md` for the full record. Two things this ADR assumed turned out
not to hold:

1. **The image tag does not encode a Zephyr version.** This ADR's "pinned to a release tag"
   read as if the tag *was* a Zephyr version. `zephyrproject-rtos/docker-image` versions
   itself independently (`v0.29.3` is that repo's own release number). The Zephyr release an
   image actually targets has to be cross-referenced through the image's `ZSDK_VERSION`
   against Zephyr's own `SDK_VERSION` file at a candidate tag — done once, for this pin:
   `v0.29.3` (digest `sha256:2dc9b50a…`) ships SDK `1.0.1`, which is the SDK Zephyr `v4.4.2`
   itself pins. **Zephyr v4.4.2** is therefore the release this pin refers to.
2. **The image already ships two of the "three tools" this ADR said it lacked.** It said the
   image "ships the Zephyr SDK and neither of the other two tools" (Rust, Node). In fact
   `Dockerfile.base` already installs `nodejs`/`npm` via apt and runs `rustup` — but as
   **root**, for Zephyr's own bare-metal triples only, not on the `user` account's `PATH` and
   without the `native_sim` host target. The derived image still installs its own `rustup` for
   `user`, because the root one is not reachable from the account builds actually run as.

What was actually unverified and is now settled: **the Rust target triple `native_sim` needs
is `x86_64-unknown-linux-gnu`**, confirmed by the image being Ubuntu 24.04/amd64 (glibc) and
`native_sim` linking a native Linux binary on that platform — so the staticlib and the image
agree on libc as long as the staticlib targets that triple. This is what issue #11 needs
before it links the staticlib into a Zephyr build.

The proof this issue delivers is deliberately narrow: `scripts/run-conformance.sh`,
unmodified, passing against the **host** `oca-factory` build from inside the pinned
container (`scripts/run-conformance-in-container.sh`). No Zephyr application exists yet; that
is issue #11 (linking) and #12 (answering the oracle over `native_sim`'s TAP interface).

#### Amendment: the triple, the libc and the panic path, measured (issue #11)

*Built and measured on issue #11 · 2026-08-27. Full record in `docs/dev/zephyr-smoke.md`.*

`zephyr/oca-smoke` exists: a Zephyr application that links `liboca_ffi.a` through CMake,
runs on `native_sim`, and answers a fixed byte vector with the PDUs the host build answers
it with, byte for byte (`tests/golden/canned-pdus.txt`, `scripts/run-zephyr-smoke.sh`). No
network, deliberately — the whole point was to separate the three assumptions below from
each other, so that a failure names one of them rather than looking like a protocol bug.

1. **The triple depends on the board variant, and the amendment above named only one of
   them.** Issue #9 recorded "the Rust target triple `native_sim` needs is
   `x86_64-unknown-linux-gnu`". That is true of `native_sim/native/64` and **false of the
   default board**: plain `native_sim` builds a 32-bit x86 image and needs
   `i686-unknown-linux-gnu`. Both were built and both produce the identical canned output.
   `zephyr/oca-smoke/CMakeLists.txt` therefore derives the triple from Zephyr's own
   `CONFIG_64BIT` rather than hardcoding either, and the image installs both targets.

2. **The libc question is settled, and its answer has a sting.** `native_sim` is a
   `NATIVE_BUILD`, and Zephyr's `LIBC_IMPLEMENTATION` choice defaults to
   `CONFIG_EXTERNAL_LIBC` for those — `lib/libc/common` is not compiled at all. So the
   staticlib and the image agree about libc for the strongest possible reason: *both use
   the host's glibc*. `memcpy`, `memset`, `memmove`, `memcmp`, `bcmp` and `fma` resolved
   with no extra link flags, and the crate's own `rust_eh_personality` was accepted. The
   sting is that `abort()` is glibc's too, which is the next point.

3. **A panic does not reach Zephyr's fatal-error path by itself.** ADR-0006 says the
   `#[panic_handler]` "routes to Zephyr's fatal-error path" through `abort()`. With an
   embedded libc that holds — `CONFIG_COMMON_LIBC_ABORT` compiles an `abort()` that calls
   `k_panic()` — but on `native_sim` `abort()` is the host's, so a panic would die by
   `SIGABRT` and Zephyr would never notice. The port defines `abort()` itself and calls
   `k_panic()`, which is the split ADR-0006 chose: where a fatal error goes is the C side's
   decision. Proved, not assumed, by a seventh entry point behind the non-default
   `panic-probe` cargo feature; the image built with it prints
   `>>> ZEPHYR FATAL ERROR 4: Kernel panic on CPU 0`, halts, and exits 1.

Three more things this issue settles for the tickets after it:

- **The base image ships no Zephyr source tree.** `docker/zephyr-build/Dockerfile` now
  clones `zephyr` at `v4.4.2`, shallow, as a west workspace, and runs **no** `west update`:
  a `native_sim` application that uses the kernel and `printk` needs no module, and
  `scripts/zephyr_module.py` skips a project whose directory is absent. Verified by
  building in exactly that image.
- **`CONFIG_HEAP_MEM_POOL_SIZE=0` holds on a real image**, which is the run-time half of
  the gate `scripts/check-no-allocator.sh` enforces at link time.
- **The stack high-water mark this ADR wanted cannot be taken here.** Zephyr's thread
  analyzer `depends on !ARCH_POSIX`, and `native_sim` runs Zephyr threads on host pthread
  stacks, so a `CONFIG_MAIN_STACK_SIZE` of 2 KiB also ran clean. The application sets
  32 KiB as headroom and says so; a hardware port has to measure it.

The real-time config symbol this ADR flagged is still unverified, and still #12's concern:
the canned exchange has no clock at all.

#### Amendment: the oracle is green over Zephyr's own stack, and what real time actually is

*Built and measured on issue #12 · 2026-08-27. Full record in
`docs/dev/zephyr-conformance.md`.*

`zephyr/oca-conformance` exists: a Zephyr application whose C shim owns the sockets, the
clock and the session-to-socket table, on a TAP interface, in real time. The unmodifiable
oracle passes against it — both the plain-TCP pass and the packet-fragmentation pass, on both
the shipping-ABI image and the traced one — through the **unmodified**
`scripts/run-conformance.sh`, and the run's normalised trace matches
`tests/golden/conformance-trace.txt` under this ADR's multiset rule. That closes the decision
this ADR opened: **T1 was the right choice and it works.** The status moves from *proposed* to
*accepted*.

Three things this ADR left open or got wrong:

1. **The real-time symbol is confirmed, and it is not the only half of the switch.**
   `CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME` is the name — `boards/native/native_sim/Kconfig`
   defines it and `boards/native/native_sim/misc.c` turns it into a
   `NATIVE_TASK(…, PRE_BOOT_1, 0)` calling `hwtimer_set_real_time_mode(true)`. Its default is
   `default y if BT_USERCHAN || !TEST`, so it is already on for an application like this one
   and would silently flip off if anything later selected `TEST`. The application states it
   anyway, and the harness *also* passes `--rt`, which
   `scripts/native_simulator/native/src/timer_model.c` registers as the same switch from the
   command line. Both halves, because the failure mode of losing this setting is not a build
   error — it is every test failing as though the protocol were wrong.

2. **The two TAP addresses are the other way round from what this ADR wrote.** The Context
   section said "host 192.0.2.1, Zephyr 192.0.2.2". Zephyr's own convention for `zeth`, from
   `samples/net/sockets/echo_server`, is the reverse: the **simulator** is `192.0.2.1`
   (`CONFIG_NET_CONFIG_MY_IPV4_ADDR`) and the host end of the pair is `192.0.2.2`. Following
   the ADR literally would have produced an address collision rather than a clean failure, so
   the application's `prj.conf` is the authority and `scripts/run-zephyr-conformance.sh`
   re-reads the address out of it before dialling.

3. **The container needs `--user root` as well as the two flags this ADR named.** Creating a
   TAP interface is privileged, and `--cap-add=NET_ADMIN --device=/dev/net/tun` grant the
   capability to a process that has it, not to the unprivileged `user` account the image
   defaults to. The harness therefore runs the container as root and keeps every artefact in
   `/tmp` inside it, so nothing root-owned is left in the bind-mounted repo. **This is what
   CI (#14) has to reproduce**: `--user root --cap-add=NET_ADMIN --device=/dev/net/tun`.

Two more things this run settles, both for #13:

- **The interface must be created before the simulator starts.** `eth_native_tap` attaches
  with `TUNSETIFF`, so letting the driver create the interface leaves the harness racing to
  address it before the oracle dials. Creating it persistent and addressed first — what
  Zephyr's own `net_setup.sh` does — removes the race entirely.
- **The simulator must be stopped with `SIGTERM`, never `SIGKILL`.** native_sim turns
  `SIGTERM` into a graceful `nsi_exit()` that flushes the console, and on this build the
  console *is* the **raw event log**. A `SIGKILL` throws the trace away and the run reports a
  missing trace rather than a failing one.

`CONFIG_HEAP_MEM_POOL_SIZE=0` still holds with the whole IP stack compiled in — Zephyr's
networking sizes its pools statically — so the no-heap gate survived contact with the
largest dependency it is ever likely to meet.

The two gates this ADR wanted alongside the run are **not** delivered here and are #13's:
the buffer margin against the **derived buffer**, and a stack high-water mark, which
`native_sim` cannot produce at all (`depends on !ARCH_POSIX`).

#### Amendment: both memory gates ride the run, and the thread analyzer had to be replaced

*Built and measured on issue #13 · 2026-08-27. Full record in
`docs/dev/zephyr-conformance.md`.*

The two gates under "Gates that ride along with the same run" are delivered.
`scripts/run-zephyr-conformance.sh` reads both numbers off the console the oracle run already
produced — no second device, no second oracle pass, no measurement build — and reports them
per image, after `scripts/run-conformance.sh` has passed and still without ever reading the
oracle's own exit code. New exit codes: **5** the buffer margin is gone, **6** the stack
high-water mark could not be measured.

1. **Buffer margin: the threshold this ADR wrote as "~50 %" is ADR-0007's `SAFETY` factor,
   and it is now emitted rather than restated.** ADR-0007 derives `SESSION_BUFFER` as the
   worst modelled batch times two; half the buffer is that factor read from the other end, so
   the two are one decision. `oca-codegen` emits it as `SESSION_PDU_BUDGET` beside the buffer
   and `oca-ffi` exports it as `OCA_SESSION_PDU_BUDGET`, so the gate cannot drift away from
   the derivation it polices.

   **The measurement is the interesting part.** Predicted worst batch 2 474; largest `PduSize`
   AES70.js actually sent 2 060; budget 2 560. The formula is 17 % out on one capture's worth
   of evidence, and the gate has 24 % of headroom rather than the decorative margin issue #12
   expected from the golden trace's 82-byte maximum. #12 was right that the interesting side
   is inbound and right that the counter had to live in `SessionStats` — the trace records
   what the **Device** sends, and no reader of it could ever have found 2 060. The number is
   not deterministic (2 060, 1 992, 2 060, 2 060 over four image runs), for the same event-loop reason
   this ADR's equivalence amendment concedes, so the gate is a threshold test and must never
   become an exact-value assertion.

2. **The stack high-water mark could not come from the thread analyzer, and does come from
   the run.** `CONFIG_THREAD_ANALYZER` `depends on !ARCH_POSIX` because `arch/posix/core/
   thread.c` runs a Zephyr thread on a *host pthread's* stack and, in its own words, "cheats
   quite a bit" — the Zephyr-allocated stack holds only the thread status, so
   `CONFIG_INIT_STACKS` paints memory the thread never runs on. The application therefore
   applies the analyzer's own method (`z_stack_space_get`: paint `0xaa`, find the deepest
   surviving byte) to the memory the thread really uses, with
   `CONFIG_ARCH_POSIX_UPDATE_STACK_INFO=y` supplying the real bounds — a symbol whose help
   text names exactly this use.

   **20 952 bytes**, identically on both images, reached before the first controller connects
   and never moving again: the first call in builds the tree in that frame and everything
   after it lives in `.bss`. `CONFIG_MAIN_STACK_SIZE=32768` was a guess 1.56× that size —
   11 816 bytes spare — and on this board is not in use at all.

   **This is a substitution, and it is bounded.** The number is x86-64's; frames on a
   Cortex-M differ, so it sizes no hardware stack. What it does establish is which call is the
   deep one and that the steady state is flat. A hardware port re-measures, and there the
   analyzer this ADR asked for simply works.

#### Amendment: a second, opt-in path that publishes the port (issue #15)

*Built and measured on issue #15 · 2026-08-27. Full record in `docs/dev/zephyr-explorer.md`.*

This ADR's Consequences section states the gate's isolation as a benefit — "the container has
its own network namespace, so `zeth` is isolated to it and nothing on the developer's machine
is touched." It also makes the build unreachable, which is fine for the oracle and useless for
a human who wants to click through the tree in AES70 Explorer.

`scripts/run-zephyr-device.sh` is that path, and it is **additive**: the gate is unchanged, it
still publishes no port, and its trace still matches. Three things worth recording:

1. **The mechanism is a userspace TCP relay, not DNAT.** `docker -p` publishes a *container*
   port, and `192.0.2.1` is not a Linux address at all — it belongs to Zephyr's stack inside
   the simulator, reachable only across `zeth`, whose Linux end is `192.0.2.2`. So something in
   the container must listen. `socat TCP-LISTEN:65000,fork,nodelay → TCP:192.0.2.1:65000,nodelay`
   is that something; it is already in the pinned image, so the mechanism costs no change to the
   image the gate builds. DNAT was rejected on measurement: the image ships no `iptables`, and
   forwarding inside the container needs a namespaced sysctl and therefore more privilege than
   the three flags above.

2. **The relay does not reshape the traffic, and that was tested rather than assumed.** The
   unmodifiable oracle was run *from the host* across the published port — twelve tests, plain
   and fragmentation passes, all OK — and the device's own `largest-pdu` counter reported the
   same 2 060 bytes it reports on the TAP address directly.

   That host-side run is **not** a second gate and must not become one. This ADR keeps the
   oracle inside the container precisely so that a test whose subject is a network boundary does
   not acquire a second one; running it from outside checks the bridge, not the device.

3. **The split between the two scripts is deliberate.** `scripts/lib/zephyr-build.sh` now holds
   what both must agree on exactly — the pinned image, the Zephyr tree, the application build
   and the allocator check — for the same reason `zephyr/cmake/oca-ffi.cmake` holds the CMake
   half. The `docker run` invocation is *not* shared: the published port is the only difference
   between the gate and the interactive path, and sharing the line it lives on would hide it.
