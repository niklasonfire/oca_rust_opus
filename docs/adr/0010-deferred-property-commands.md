# ADR-0010 — Deferred property commands

**Status** Accepted · 2026-12-01
**Extends** ADR-0009 · **Issue** #19

## Dispatch and completion

A backing can answer a controller's Get or validated Set with
`BackingResult::Pending` from `read_command` or `write_command`. The defaults call
the existing synchronous `read` and `write`. Once dispatch has reserved a slot,
it passes the backing a `CompletionTicket` via `deferred`. That callback starts
the external operation and transfers the ticket to the code that will complete
it. A rejected handoff releases the slot and returns the backing's error to the
controller. Locks and Set parameter validation still run before the handoff.

The object tree's pending command slots are shared across Controller sessions.
The default is 16 slots, stored inline in every build. With
`alloc`, `ObjectTree::build_with_pending_capacity` reserves the requested slot
count at construction and the table never grows. Zero disables deferral.
Requests above 65,535 slots and failed allocations return a construction error.
Each entry holds the session, original handle, response-required flag, ONo,
PropertyID, and the kind of response. A ranged Get stores its two encoded bounds
at dispatch. The backing supplies the bare value at completion. No request
parameter or marshalling buffer is held across dispatches. A full table returns
`Busy` (17) for a command that needs a slot. The condition is temporary and
the backing has started no work, so the controller can retry once capacity is
available. Synchronous commands continue to run even when the table is full.

`Device::complete` consumes the opaque, non-cloneable ticket. The tree checks the
slot generation before removing the entry. Generations advance on reuse and
never wrap. Targets with 32-bit atomics also check an identity assigned to each
tree that issues tickets. On targets without those atomics, callers must route
tickets to the issuing tree and the generation check is local to that tree.
Closing a session frees its slots. Duplicate, stale and late completions return
`CompletionError` without any wire output.

The response routes to the issuing session with the original handle. The
device can serve other commands during the wait, so controllers match responses
by handle. A successful Set uses the same synchronous effective-value readback
as ADR-0009 to notify current subscribers before sending its response. A readback
or event encoding error suppresses the event and preserves Set success. A
plain `Ocp1Cmd` can defer and notify, but only `Ocp1CmdRrq` gets a response.
A pending operation retains the authorization it received at dispatch. Close
invalidates the ticket without cancelling work already handed to hardware.

## Host runtime

`DeviceRuntime::start_with_backings` moves owned, `Send` backings to the device
thread and installs them by ONo. A Rust caller can pass
`RuntimeOptions::default().with_pending_command_capacity(n)` to
`DeviceRuntime::start_with_backings_and_options`. The TCP pump applies up to
16 runtime commands per pass so it polls connections regularly even when the
tree admits a larger burst. `CompletionHandle` accepts completion results
from other threads over the TCP server's runtime command channel and signals
the existing wake latch. The device thread handles messages between connection
polls and sends PDUs through the same session router used for immediate replies.
The sender gets a receipt for the device's result. Sending after shutdown
returns `RuntimeStopped`. A receipt disconnects if shutdown happens before the
message is processed.

Future device messages such as external change injection (#20) can use the same
channel and wake-up by adding a runtime command variant.

## Scope

The Rust interface works without an allocator. The `oca-ffi` C ABI continues to
expose the synchronous device interface. Existing command tracing still records
synchronous exchanges. Observers can opt in to a deferred-dispatch callback
and see resulting PDUs through the usual transmission callback. Per-session
response counters cover responses emitted during feed.

Pending commands have no timeout. A lost ticket occupies its slot until the
session closes. A future timeout policy would need to define how controllers
and hardware learn that the device has stopped waiting.
