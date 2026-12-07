# The golden trace

ADR-0008 makes a **golden trace** the pass criterion for every build after the host build: a
normalised record of what the device said to a controller, committed to the repo, that both
the host build and the Zephyr build must reproduce.

The file is `tests/golden/conformance-trace.txt`: 1578 lines, **756 dispatched commands**, 66
notifications, 14 control sessions, produced by the host build against
`crates/oca-factory/examples/realistic.yaml`.

```bash
# Three oracle runs, each traced, compared with each other and then with the golden file.
scripts/run-golden-trace.sh

# Same, but write run 1 to tests/golden/conformance-trace.txt instead of comparing.
scripts/run-golden-trace.sh --update
```

The harness never reads the oracle's exit code. `tests/device.js` exits 0 even when tests
fail; `scripts/run-conformance.sh` is the one place that knows to grep the output and exit 2
instead, and the harness calls that wrapper unchanged and reads *its* status.

## What is built

| Piece | Where |
| --- | --- |
| The outbound-PDU hook | `CommandObserver::transmitted`, `crates/oca-device/src/device.rs` |
| The recorder and normaliser | `oca_factory::trace`, `crates/oca-factory/src/trace.rs` |
| Recording a run | `oca-factory spawn … --trace FILE` |
| Comparing two traces | `oca-factory trace-diff EXPECTED ACTUAL` |
| The harness | `scripts/run-golden-trace.sh` |
| The golden file | `tests/golden/conformance-trace.txt` |
| What the rules actually do | `crates/oca-factory/tests/trace.rs` |
| Recording a run from *outside* this process | `oca-factory trace-replay RAW OUT` |
| The harness for the **embedded seam** | `scripts/run-ffi-conformance.sh` |
| The harness for the Zephyr build, over real TCP | `scripts/run-zephyr-conformance.sh` |

## A device that is not in this process

A `TraceRecorder` has to be installed on a live `Device`, and the `oca-ffi` build's device is
behind a C ABI — on the target it will be behind a serial console as well. Such a build emits
a **raw event log** instead: every dispatched command and every outbound PDU, verbatim, in
emission order.

```text
pdu 2 3b00040000000b0400010001
cmd 2 100 3 5 0
pdu 2 3b000400000051030001000000480000000000010004000010000003…
```

`oca-factory trace-replay RAW OUT` feeds that through the same `TraceRecorder`, so the
normalisation rules below have exactly one implementation whichever build produced the
events. `crates/oca-factory/tests/trace.rs` asserts the two paths agree by driving one script
down both. `docs/dev/embedded-seam.md` describes where the two streams come from.

## The equivalence criterion

> **Equivalence is a multiset on the key `(session, ONo, MethodID)`.** Each command is keyed
> by session number, **ONo** and MethodID; the PDUs it provoked are compared
> order-insensitively as a multiset. The controller-chosen handle is blanked before
> comparison. Ordering between commands is not part of the criterion.

Decided on issue #6 after the measurement below; recorded in ADR-0008 and implemented in
`oca_factory::trace`.

### The trace format

A record is one command and everything the device said because of it:

```
cmd session=7 ono=4099 method=4.24 status=Ok
ntf session=7 3b00040000001f050001000000160000100300010001000004000d0000000001
rsp session=7 3b0004000000130300010000000a........0000
```

* `cmd` — a dispatched command: the session, the **ONo**, the MethodID, and the status the
  response will carry.
* `ntf` — an `Ocp1Notification2` the command provoked, whole, in hex, including the header.
  The session on the line is the session it was *delivered* to, which on a fan-out is not the
  session that commanded.
* `rsp` — the `Ocp1Response`, likewise whole, with the four handle bytes shown as `........`.

Records are written in **canonical order** — by key, then by the record's own text — and a
record's PDUs are sorted within it. Sorting a multiset and comparing element-wise *is*
multiset comparison, so the rendered file is byte-reproducible across runs: plain `diff` and
`oca-factory trace-diff` say the same thing, and `git diff` on the golden file is a readable
behaviour diff.

### What is normalised away, and why

* **KeepAlive PDUs are dropped.** They come from a timer; a host loop and an RTOS will never
  emit the same number of them.
* **Whole PDUs are compared, never TCP segments.** The oracle's fragmentation proxy splits
  writes at random byte offsets by design, so a segment boundary carries no information.
* **No wall-clock value ever enters the file.**
* **The handle is blanked**, in the `cmd` line and inside the response PDU. It is chosen by
  the controller and handed out in emission order, and the oracle permutes emission order.
* **Ordering between commands is dropped**, by the canonical sort.

Everything else is kept byte for byte: every response length, status and parameter byte, and
every notification in full.

Session identity is deliberately *not* normalised — `open_session` counts up and the oracle's
tests connect in a fixed order — nor is the session a notification was delivered to.

### What this gives up, and where the cover moved

Two obligations leave the golden trace and have to be covered elsewhere:

* **Handle echoing.** That a response carries back the handle its command was given is a real
  wire obligation; AES70.js keeps a handle table and an unanswered or mis-answered handle
  wedges it. It stays checked where the value is not chosen by a live controller:
  `crates/oca-device/tests/device_reset.rs` asserts every response comes back under the handle
  its command carried, and `crates/oca-codec`'s batch round-trip
  (`crates/oca-codec/src/pdu.rs`) asserts the encoder puts each handle on the right response.
* **Ordering between commands.** The trace can no longer detect a build that answers the right
  things in the wrong order across independent objects. The oracle randomises exactly that, so
  it was never observable through this route in the first place.

Ordering *within* one command — that a notification is raised before the response, and that
every notification a command owes is raised — is still covered: it is asserted directly in
`crates/oca-factory/tests/trace.rs`, and the multiset of a command's PDUs still has to match.

## The measurement

### Why the rule is a multiset (issue #7)

Four oracle runs against the host build, before the rule changed:

* 1578 trace lines, 756 dispatched commands, 14 control sessions — identical counts in all
  four runs.
* **11 of the 14 sessions were byte-identical across all four runs.**
* Three were not: sessions 7 and 14 (`PropertyChanges`, once per transport pass) and session
  12 (`Locking`'s second connection in the fragmentation pass).
* Blanking the controller-chosen handle out of each response, the multiset of
  `(session, ONo, MethodID, status, provoked PDUs)` was identical across all four runs.

The device answered every command the same way every time. What moved is the order in which
the controller *asked*, and therefore which handle each command got:

```
-cmd session=7 ono=4101 method=4.2 handle=193 status=Ok   +cmd session=7 ono=4097 method=4.1 handle=193 status=Ok
-cmd session=7 ono=4097 method=4.1 handle=194 status=Ok   +cmd session=7 ono=4098 method=4.1 handle=194 status=Ok
-cmd session=7 ono=4098 method=4.1 handle=195 status=Ok   +cmd session=7 ono=4101 method=4.2 handle=195 status=Ok
```

Three commands against three different objects, permuted. Each still got the same status and
the same response bytes; only the handle followed the position.

The controller's locking and property tests schedule work for several
objects concurrently. Event-loop and socket timing can change the order in
which commands arrive and the handles assigned to them. The tree and
callback checks use sequential commands and stayed stable in these runs.
[Controller test scheduler](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/tests/device/test.js).

### That the rule holds (issue #7, after the change)

Six oracle runs against the host build, in two invocations of `scripts/run-golden-trace.sh
--runs 3`. All six normalised to **byte-identical** files — a stronger result than the rule
demands, because the canonical sort turns the permutation into the same file rather than into
a matching multiset. `tests/golden/conformance-trace.txt` is run 1 of the first invocation,
and runs 4–6 were compared against the committed file and matched.

## Locating a change

`trace-diff` names the first key whose answers do not match, and prints the multiset
difference on both sides. *First* means lowest key — earliest session, then lowest **ONo**,
then lowest MethodID — because ordering between commands is no longer part of the criterion
and so cannot supply a "first".

```
first command answered differently: session=7 ono=4099 method=4.24
  commanded 3× in the reference trace, 3× in the trace under test
  only in the reference trace:
    status=Ok
    ntf session=7 3b00040000001f05…
    rsp session=7 3b000400000013030001…
  only in the trace under test:
    status=NotImplemented
    ntf session=7 3b00040000001f05…
    rsp session=7 3b000400000013030001…
```

A count line reading `2× … 1×` is a command the device stopped answering at all — the failure
mode a per-position diff hides behind a cascade of shifted lines.

## Note on session numbering

The harness polls the TCP port before starting the oracle, and that probe is a connection like
any other: it consumes session 1 and contributes no commands. The oracle's first test
therefore runs on session 2. Anything that changes how the harness waits for the port will
shift every session number in the trace — and, because the session is part of the key, will
invalidate the golden file wholesale.

All three harnesses wait the same way for that reason, down to the `/dev/tcp` probe loop:
`run-golden-trace.sh`, `run-ffi-conformance.sh` and `run-zephyr-conformance.sh`. The Zephyr
run reaches the same fourteen sessions, numbered 2 through 15, over a TAP interface and a
real TCP stack.
