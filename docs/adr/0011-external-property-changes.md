# ADR-0011 — External property changes

**Status** Accepted · 2026-12-01
**Extends** ADR-0004, ADR-0006, ADR-0009 and ADR-0010 · **Issue** #20

## Injection and delivery

`Device::inject_property_changed` takes an ONo, a PropertyID and the bare
OCP.1 encoding of one value. `ObjectTree::inject_property_changed` resolves the
property and calls a generated cascade that checks its type, including complete
input consumption. The cascade supports stored, mutable properties with a generated
getter. The class metadata distinguishes properties marked read-only from evolving
values such as sensor readings that have no controller Set method. Structural
properties and properties with no supported implementation are rejected.

The new value must be within the inclusive minimum and maximum stored on
the object. Those local bounds apply to backed and unbacked properties,
including ranges that controller Set does not enforce. For
`OcaDynamics.Threshold`, the limits bound the dB component. Change the
advertised bounds before injecting a value outside the old range.

For an unbacked property, the generated cascade uses the same fixed-capacity
storage and decoders as the accessors. It compares the canonical encodings of
the decoded value and the field. For example, all the wire encodings of
boolean true compare equal, and floating-point values compare by their OCP.1
bits. A change replaces the field after the event payload fits the scratch
buffer. Controller locks govern controller access and are bypassed here.

An accepted change emits the same PropertyID, value and `CurrentChanged`
payload as a Set. The regular fan-out handles classic and EV2 subscriptions,
per-property filters and session routing. The device returns its usual
fan-out counts. A zero count can also mean that an applied change had no
subscribers.

## Backed properties

Update the backing before injection. Its synchronous `read` must encode
exactly the reported bytes for the call to succeed. A stale report returns
`InvalidRequest`. The backing stays authoritative for subsequent Gets,
including deferred Gets. On a runtime handle, coordinate updates so the
reported value remains current until the receipt arrives.

The tree compares the verified bytes to the last published value for that
ONo and PropertyID. Installation seeds this baseline with a synchronous read
when available. A successful injection or a `CurrentChanged` event from a
synchronous Set, deferred Set, or explicit property notification advances it
even if there are no subscribers. A Get does not advance it. This lets a
controller Get observe a hardware change while its injection is still queued
without suppressing the event. An unknown baseline makes the first verified
value a change. A successful Set whose readback or event encoding fails
invalidates its previous baseline. That Set retains its original response
status for independent properties, and a later injection of the old value
can be published again. A class that needs the effective value to update
dependent bounds may report a readback error on the Set.
Publishing an external change leaves pending tickets alone. A class can
refuse a publication that would invalidate a pending Set's range.

The tree can borrow a `BackingValueCache` through
`ObjectTree::set_backings_with_cache`. The cache holds 32 baselines and 2,048
shared encoded bytes and compares full values. If an entry or its bytes
will not fit, the change is still published and any older baseline for that
property is discarded. A later injection can therefore repeat a value that
could not be retained. The host runtime supplies a cache when it installs
backings. When the tree includes a string or JSON value class, the host
uses the optional allocated pool to retain multiple large values. Plain `set_backings` leaves every backed value uncached, so every
verified injection is published. Builds without backings need only the
optional cache reference, and local fields use their existing storage.
The event scratch buffer must fit each injected payload.

## Runtime and C interface

`DeviceRuntime::injection_handle` returns a cloneable `Send` handle. It copies
a value into the same runtime command channel used for completion and wakes
the device thread. A receipt carries the device result or disconnects if
shutdown takes precedence. Submission after shutdown returns `RuntimeStopped`.
The runtime admits 32 in-flight injections across all clones. At capacity, the
receipt immediately reports `Busy` and the value is left with the caller.
Injection admission is separate from completion admission so a pending
operation can still enqueue its completion from a backing callback without
blocking the device thread.

The C binding adds `oca_inject_property_changed` alongside `oca_notify`.
It borrows the caller's value bytes for the duration of the call and uses the
existing session-keyed output callback. It returns a notification count or a
negative OCA status. The five original device entry points retain their
signatures and the same loop and callback contract. The injection entry
point uses the same allocation-free path as Rust.
