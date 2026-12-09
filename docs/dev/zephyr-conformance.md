# The oracle against Zephyr, over Zephyr's own TCP/IP stack

The 3,003-object Device measurements and pinned-image checks are documented in
[Large Device trees](large-trees.md).

This is the thing the whole port exists for: DeutscheSoft's unmodifiable AES70.js device
conformance suite talking to an OCP.1 **Device** running on `native_sim`, over a TAP
interface and Zephyr's own network stack, and answering it with the same **golden trace**
the host build produces.

```bash
scripts/run-zephyr-conformance.sh        # the whole proof, inside the pinned container
```

Everything before it was a rehearsal, and deliberately so:

| Ticket | What it isolated |
| --- | --- |
| #9 | the container: Rust, Node and the oracle, with no Zephyr application |
| #10 | the **embedded seam**: the oracle against a host C program, no Zephyr |
| #11 | the link: the archive inside a Zephyr image, a **canned exchange**, no network |
| **#12** | **all of it at once, over real TCP** |

A failure in this run is therefore about the network, the clock or the shim, because the
three questions underneath it — the target triple, libc, and where a panic goes — were
answered by an image with no sockets in it.

## What is built

| Piece | Where |
| --- | --- |
| The C shim — the loop, the sockets, the clock, the session table | `zephyr/oca-conformance/src/main.c` |
| Its configuration — real time, TAP, no heap | `zephyr/oca-conformance/prj.conf` |
| The staticlib glue, shared with `oca-smoke` | `zephyr/cmake/oca-ffi.cmake` |
| The harness | `scripts/run-zephyr-conformance.sh` |
| The oracle wrapper it calls, unmodified | `scripts/run-conformance.sh` |
| The pass criterion | `tests/golden/conformance-trace.txt` |

## Real TCP, not offloaded sockets

`native_sim` can forward socket calls to the host's sockets. That would have been much less
work and would have proved nothing: ADR-0008 rejected it because the seam and the
**generated tree** are already covered by #10 and #11, while the stack where interop bugs
live — segment boundaries, the receive window, delayed acknowledgements — would not be
exercised at all. The oracle re-runs its entire suite through a `FragmentationProxy` that
splits every write at a random byte offset, and that adversary is only an adversary against
a real stack.

The shim therefore calls `zsock_socket`, `zsock_bind`, `zsock_listen`, `zsock_accept`,
`zsock_poll`, `zsock_recv`, `zsock_send` and `zsock_close` — Zephyr's, explicitly. This is
not stylistic caution. `native_sim` links against the host glibc (`CONFIG_EXTERNAL_LIBC`,
measured on #11), so a bare `socket()` would compile, link and *work* — against the host's
network stack, silently turning this run back into the thing ADR-0008 rejected.

## The trap that dominates the ticket: simulated time

`native_sim` advances its clock as fast as it can. The oracle is a Node process on the host
wall clock. `STACK-CONFORMANCE.md` records the consequence:

> Dead-peer timeout is 3 missed heartbeat intervals.

With a free-running clock the **Device** declares the **Controller** dead before its second
**KeepAlive** arrives, and every test fails for a reason that looks like a protocol bug.

**The configuration that achieves real time**, verified against the Zephyr v4.4.2 tree in the
pinned image rather than taken from the ADR's guess:

```
CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME=y     zephyr/oca-conformance/prj.conf
zephyr.exe --rt                               scripts/run-zephyr-conformance.sh
```

* `boards/native/native_sim/Kconfig` defines the symbol.
* `boards/native/native_sim/misc.c` turns it into a `NATIVE_TASK(…, PRE_BOOT_1, 0)` that
  calls `hwtimer_set_real_time_mode(true)`.
* `scripts/native_simulator/native/src/timer_model.c` registers `--rt` and `--no-rt` as the
  command-line half of the same switch.

The symbol's default is `default y if BT_USERCHAN || !TEST` — that is, it is *already* on for
this application and would silently flip off if anything later selected `TEST`. It is stated
explicitly for that reason, and the harness passes `--rt` as well, so an image whose
configuration lost the symbol still runs against wall time instead of failing as a protocol
bug three layers away from the cause.

ADR-0006's decision that the C side owns the clock is what keeps this containable: simulated
time reaches the library only through the `now_ms` argument of `oca_session_open`,
`oca_feed` and `oca_tick`, and nowhere else. The shim reads it from `k_uptime_get()`.

## The TAP interface

`eth_native_tap` attaches to a TUN/TAP device with `TUNSETIFF` and speaks Ethernet through
it. The harness creates the interface first — persistent, addressed, up — which is what
Zephyr's own `net-tools/net_setup.sh` does, and which removes the race in the other order
(the driver creating the interface, the harness trying to configure it before the oracle
dials).

```
ip tuntap add mode tap dev zeth
ip address add 192.0.2.2/24 dev zeth
ip link set dev zeth up
```

| End | Address |
| --- | --- |
| The simulator | `192.0.2.1` (`CONFIG_NET_CONFIG_MY_IPV4_ADDR`) |
| The host end of the pair, where the oracle runs | `192.0.2.2` |

That is Zephyr's own convention for `zeth`, from `samples/net/sockets/echo_server`.
**ADR-0008 wrote the two the other way round**; see its amendment. The harness re-reads the
device's address out of `prj.conf` before it dials, so the two cannot drift apart into a
harness patiently waiting on an address nothing is listening on.

The container needs two things for this, and ADR-0008 paid for them knowingly:

```
docker run --user root --cap-add=NET_ADMIN --device=/dev/net/tun …
```

The container has a network namespace of its own, so `zeth` is invisible outside it and
nothing on the developer's machine is touched. Everything the run writes goes to `/tmp`
inside the container rather than into the bind-mounted repo, so running as root cannot leave
a root-owned artefact behind on the host; `--keep` copies the consoles and traces into
`target/zephyr-conformance/` and hands them back to the repo's owner.

## The C shim

`zephyr/oca-conformance/src/main.c` is `crates/oca-ffi/host/oca-host.c` with the host's
`poll`/`recv`/`send` replaced by Zephyr's. Keeping the two legibly the same program is how
ADR-0006's central claim — *"a FreeRTOS port is a C file"* — stays checkable rather than
merely asserted.

What it owns, and why each is the shim's rather than the library's:

* **The sockets**, because ADR-0006's whole point is that the library never learns what one
  is.
* **The clock**, `k_uptime_get()`, passed in on every call.
* **The session-to-socket table**, minted at `accept()`. Output is a callback keyed by
  **session** because a response returns on its own connection but an `Ocp1Notification2`
  goes to every *other* session subscribed to the object that changed — so routing is the
  one piece of **Device** state a host must hold.
* **Closing sessions.** `oca_session_close()` is what releases the locks and the
  subscriptions a session held (AES70-1 §26 rule 9, AES70-3 §6.4.2). The oracle's `Locking`
  test depends on it directly: it takes a total lock on one connection, expects `Locked` on
  a second, and then drops the first. A lock that outlives its socket fails every later test
  on that object.
* **`abort()`**, calling `k_panic()`. Without it a defect in the library would look like the
  simulator vanishing mid-run — the single most confusing thing that can happen inside a
  network test. Measured and explained on #11.

The **KeepAlive** obligation is the library's and needs nothing from the shim beyond being
called: the **Device** must answer a **Controller's** KeepAlive with its own before that
controller sends any command, or discovery hangs. The shim's part is to tick — the poll
timeout is 100 ms against a one-second heartbeat — so that a quiet connection still gets its
heartbeat and a genuinely dead peer is still detected.

## The one script

```
build the image → build both Zephyr images → nm the archives → bring up zeth
  → run the simulator --rt → wait for the port → scripts/run-conformance.sh ADDRESS
  → stop the simulator → normalise the console → trace-diff against the golden file
  → tear the simulator and the interface down
```

Three properties of it are load-bearing:

* **`scripts/run-conformance.sh` is reused, not modified and not copied.** It is the one
  place that knows `tests/device.js` exits 0 even when tests fail, greps for `\tfailed` and
  exits 2 instead. The harness reads *its* status and never the oracle's.
* **Teardown happens on success and on failure**, from a single `trap … EXIT` that stops the
  simulator with `SIGTERM` — not `SIGKILL`, because native_sim turns `SIGTERM` into a
  graceful `nsi_exit()` that flushes the console, and the console is where the trace lives —
  and then deletes the interface.
* **The port probe is byte for byte the one `run-golden-trace.sh` and
  `run-ffi-conformance.sh` use.** That is not a style choice: the probe is a connection like
  any other, so it consumes session 1 and every session number in the trace follows from it.
  `SessionId` is part of the golden file's key, so a different wait invalidates the golden
  file wholesale.

The oracle runs twice, once per image: against the **shipping ABI** (the five entry points
ADR-0006 specifies) and against the traced build (which adds the sixth, `oca_trace`). Running
only the instrumented build would leave the shipping one untested, which is the same reason
`scripts/run-ffi-conformance.sh` runs both. `--skip-plain` gives that evidence up in exchange
for halving the runtime.

## The trace, off a console

The traced image prints the **raw event log** to the console, one line per dispatched command
and one per outbound PDU, prefixed so the harness can tell them from Zephyr's own output:

```text
oca-trace: pdu 2 3b00040000000b0400010001
oca-trace: cmd 2 100 3 5 0
oca-trace: pdu 2 3b0004000000510300010000004800000000000100040000100000030001…
```

`sed` strips the prefix and `oca-factory trace-replay` feeds the result through the same
`TraceRecorder` the host build uses, so the normalisation rules have exactly one
implementation whichever build produced the events. `oca-factory trace-diff` then compares it
with `tests/golden/conformance-trace.txt` under ADR-0008's rule: a **multiset** on the key
`(session, ONo, MethodID)`, PDUs compared order-insensitively, the controller-chosen handle
blanked.

## Exit codes

| Scenario | `scripts/run-zephyr-conformance.sh` |
| --- | --- |
| Everything passed | `0` |
| Setup failed (no docker, no Zephyr tree, no TAP interface, the simulator would not start) | `1` |
| The oracle reported a failed test — propagated from `run-conformance.sh` | `2` |
| The trace is not equivalent to the golden file | `3` |
| A staticlib links an allocator | `4` |
| The buffer margin is gone | `5` |
| The stack high-water mark could not be measured | `6` |

## The two memory gates (issue #13)

Both ride along with the run above. Neither starts a second device, a second oracle pass or a
measurement build: the numbers come off the console the run already produced, and the harness
reports them per image after `scripts/run-conformance.sh` has passed.

### Buffer margin

`SessionStats::largest_pdu` records the largest `PduSize` a **Controller** declared on a
session; `oca_largest_pdu()` is the seam's read-only accessor for the largest across all
sessions since boot, and the shim prints it whenever it grows:

```text
oca-margin: largest-pdu 2060 budget 2560 buffer 5120 forced 0
```

A `PduSize` too large to accept is counted too, from the header field, before the connection
is closed on it — otherwise the one number that proves the buffer is too small would be the
one number the counter could never show.

**The threshold is half the buffer, and it is not a new number.** ADR-0007 derives
`SESSION_BUFFER` as *the worst batch its model expects × a safety factor of two*, and
ADR-0008 asks for a gate that fires when "the margin against the generated `SESSION_BUFFER`
falls below ~50 %". Those are the same factor read from opposite ends, so the budget is
`SESSION_BUFFER / 2`, emitted by `oca-codegen` as `SESSION_PDU_BUDGET` and exported as
`OCA_SESSION_PDU_BUDGET` rather than re-derived in a shell script. Above it, the derivation's
whole defence against being wrong is spent.

What the gate protects is *not* memory exhaustion. Nothing allocates, and an over-long
`PduSize` is a clean terminal framing error costing one socket. It is the **honest**
controller whose legal batch does not fit: its session dies, the Explorer shows nothing, and
there is no clue on the controller's side. Loud in a test, silent in the field.

**Measured:** the derivation predicts a worst batch near 2 474 bytes for this 11-object tree;
AES70.js actually sends 2 060. A 17 % error on a formula assembled from one capture, and only
500 bytes — 24 % — of headroom between the measurement and the gate. The gate is therefore a
live one: a tree about a fifth larger trips it.

This is also where issue #12's starting number turned out to be the wrong side of the wire.
The largest PDU anywhere in the **golden trace** is 82 bytes, because the trace records what
the **Device** sends; the **Controller's** largest batch is twenty-five times that. Nothing
that reads the trace could have found it, which is why the counter lives in `SessionStats`.

**The number is not deterministic.** Four image runs reported 2 060, 1 992, 2 060, 2 060 —
AES70.js emits whatever its event loop queued in one turn, the same nondeterminism ADR-0008's
equivalence rule already concedes. The gate is a threshold test for that reason and must never
become an exact-value assertion.

### Stack high-water mark

**Zephyr's thread analyzer cannot run on this board.** `CONFIG_THREAD_ANALYZER` says
`depends on !ARCH_POSIX`, and the reason is in `arch/posix/core/thread.c`: *"in this arch we
cheat quite a bit: we use as stack a normal pthreads stack and therefore we ignore the stack
size"*. A Zephyr thread here runs on a host pthread's stack; the Zephyr-allocated stack object
holds only the thread status, and `CONFIG_INIT_STACKS` paints that object rather than the
memory the thread actually runs on. So `CONFIG_MAIN_STACK_SIZE=32768` is not headroom on this
board — it is not used at all.

The substitute is the analyzer's own method applied to the right memory. The application
paints a 256 KiB window of its own stack, just below `main()`'s frame, with `0xaa` before it
calls `serve()`, and scans it from the poll loop for the deepest byte that still carries the
pattern — which is what `z_stack_space_get()` does in `kernel/thread.c`. Two Kconfig symbols
make the real bounds available so the painting is clamped inside them and the report can name
the real stack:

```
CONFIG_THREAD_STACK_INFO=y
CONFIG_ARCH_POSIX_UPDATE_STACK_INFO=y   # rewrites stack_info with the pthread's bounds
```

`ARCH_POSIX_UPDATE_STACK_INFO`'s own help text names this use: *"applications that perform
their own stack overflow checking against the real stack bounds"*.

```text
oca-stack: real stack 8388608 bytes at 0x… (CONFIG_MAIN_STACK_SIZE=32768 is not it: …)
oca-stack: painted 262144 bytes below 0x…
oca-stack: high-water 20952 bytes of 262144 painted
```

**Measured: 20 952 bytes, identically on both images, and reached before the first controller
connects.** It does not move again for the rest of the run, which is ADR-0007's "statics, not
stack" turned into an observation: the tree is built in one call's frame and everything
afterwards lives in `.bss`. `CONFIG_MAIN_STACK_SIZE=32768` was a guess 1.56× that size —
11 816 bytes spare, closer than a guess deserves to be, and on this board not even in use.

**Read the number for what it is.** It is the real stack this code path consumes compiled for
x86-64 by the host toolchain. It bounds the call depth and it prices the first call in, and it
is a measurement rather than a guess. It does **not** transfer to a Cortex-M: a different ABI
and a different code generator give different frames. A hardware port still has to measure,
and there it can simply switch `CONFIG_THREAD_ANALYZER` on, which is what this board denied.

The run fails (exit 6) if no high-water line appears, or if the probe window was filled — in
which case the number is a lower bound rather than a measurement and `STACK_PROBE_BYTES` in
`main.c` has to grow.

## What this run still does not measure

* **Discovery, a reboot, a controller that vanishes mid-session, long-run stability.** The
  oracle checks one short session, and ADR-0008 records that list as the second suite's.
* **Stack use on hardware**, for the reason above.
* **Any thread but the one the application owns.** Zephyr's own networking threads run on
  their own pthread stacks and are not painted.

## Looking at the same build by hand (issue #15)

This run is sealed: no port is published, `192.0.2.0/24` lives in the container's own network
namespace, and by the time it prints a verdict everything is torn down. That is what makes it
safe to run on a developer's machine, and it is not going to change.

When you want to *see* the device rather than test it, `scripts/run-zephyr-device.sh` builds
the same application in the same container, leaves it running in the foreground, and publishes
its port to the host so AES70 Explorer can be pointed at `127.0.0.1:65000`. It shares this
script's build steps (`scripts/lib/zephyr-build.sh`) and shares nothing else — in particular
not the `docker run` line, which is where the difference between the two lives. It is not a
gate: no golden trace, no memory gates. See `docs/dev/zephyr-explorer.md`.
