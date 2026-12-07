# ADR-0009: Synchronous property backing

**Status:** accepted · 2026-12-01

**Extends:** ADR-0004 · **Issue:** #18

## Context

A device may expose a property whose current value is held outside the object
tree. The controller still uses the class's normal OCP.1 accessors.

## Decision

`ObjectTree::set_backings` borrows a caller-sized array of backings keyed by ONo.
Each backing selects which generated properties it serves by PropertyID. Dispatch
passes the selected object's backing to the existing class cascade after the
lock check. The generated getter obtains the current value from the backing
and encodes any range bounds from the object. Role, Owner and other structural
state stay on the object.

The generated setter validates the request against the OCP.1 wire type and
any bounds the class enforces on the object, such as `OcaGain`'s gain range,
before passing the original value bytes to the backing. The backing applies
its own capacity and value policy. The setter leaves the local field untouched
and returns the backing's status. Unselected properties use their local accessors.

On a successful write, dispatch reads the effective value and emits
`PropertyChanged` with `CurrentChanged` through the existing event sink. An
error reading or marshalling the event suppresses the event and preserves the
write status. This keeps the response accurate even when the effective value
differs from the request or the event buffer is too small.

## Extension points

The backing callbacks and the dispatch result are the points for deferred
completion (#19). The generic `ObjectTree::read_property` path resolves the same
source as a generated getter, so external change injection (#20) can reuse
property readback and the existing notification fan-out.
