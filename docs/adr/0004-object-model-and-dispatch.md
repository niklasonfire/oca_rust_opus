# ADR-0004: The object model — dispatch, property access, session-scoped locking

**Status:** accepted · 2026-08-25
**Supersedes:** nothing · **Affects:** `oca-core`, and everything built on it
(`oca-classes`, `oca-device`)

## Context

A device is a tree of control objects. A controller sends
`(TargetONo, MethodID{DefLevel, Index}, parameter bytes)`; the device must route that to an
implementation and answer with an `OcaStatus` and marshalled return parameters. That is the
whole job of `oca-core`, and four constraints bound it:

1. **119 classes, generated.** ADR-0001 makes class definitions a regeneration, not an
   editing session. Whatever dispatch looks like, it must be mechanical to emit.
2. **Inheritance is on the wire.** `DefLevel` names the class in the lineage that *defined*
   a member, not the class of the object. `GetRole` is `1.5` on an `OcaSwitch` at level 4
   and on every other class in the standard.
3. **`no_std`, no allocator, no `unsafe`.** ADR-0001 again. The object tree must be
   assemblable from static storage.
4. **The error contract is load-bearing for interop.** AES70-2 §B.3.0 requires a device to
   carry a *complete* dispatch table and answer `NotImplemented` (8) for the bodies it
   stubs. AES70.js swallows `NotImplemented` and `BadMethod` (11) silently and treats
   `BadONo` (5) — and only `BadONo` — as "this manager is absent"; any other status from a
   manager probe aborts the controller's entire device fetch
   (`fetch_device_content.js:101-112`).

## Decision

### 1. Dispatch: a static metadata chain beside a monomorphic match cascade

The two halves of "what a method is" and "what a method does" are separated, and each gets
the representation that suits it.

**Behaviour** is a match cascade over `DefLevel`, threaded through
composition-as-inheritance. `OcaSwitch` embeds an `OcaActuator`, which embeds an
`OcaWorker`, which embeds an `OcaRoot`. Each level matches its own `DefLevel` and forwards
everything else down, terminating in `OcaRoot::call_root`:

```rust
if method.def_level == 4 {
    return match method.index {
        1 => { self.position.encode(&mut *out)?; Ok(Invoked::ok(1)) }
        2 => { /* … */ Ok(Invoked::NONE) }
        _ => Ok(Invoked::Unhandled),
    };
}
self.base.dispatch_chain(cx, method, params, out)
```

**Metadata** is a parallel chain of `&'static ClassDef`, each linking to its parent and
listing only the members its own level *introduces*. Because `DefLevel` is a depth in that
chain, `ClassDef::find_method` walks a known number of links and then indexes a slice —
never searches.

The split is what makes constraint 4 satisfiable. A cascade alone cannot tell a method the
class declares but stubs from one that does not exist: both fall into `_ =>`. Consulting
the static table at the dispatcher lets `Invoked::Unhandled` mean `NotImplemented` when
`ClassDef::declares_method` says yes and `BadMethod` when it says no — so generated code
needs match arms only for methods it actually implements, and the 8-vs-11 distinction is
correct for all 119 classes for free.

Cost: zero allocation, zero indirection, no function-pointer tables, no `Any`, no
downcasting. The cascade compiles to nested jump tables; the metadata is `.rodata`.

**Rejected alternatives.**

- *A per-class static table of function pointers.* The obvious "vtable" shape, and the one
  that first suggests itself. It cannot be typed: a `&'static [MethodSlot]` shared across
  classes would need `fn(&mut dyn Any, …)` and a downcast in every method body, or a
  generic `ClassDef<T>` whose `parent` link has a different type at every level. Both trade
  a compile-time-checked cascade for a runtime-checked one, in exchange for nothing.
- *One flat match per class over the whole `(level, index)` space.* Correct, but it makes
  `OcaSwitch` restate all seven `OcaRoot` methods, all eighteen `OcaWorker` methods, and so
  on — quadratic generated code across a 6-deep tree, and every fix to an inherited method
  has to be applied 119 times.
- *Flattening ancestors' member tables into each class.* Same duplication in `.rodata`, and
  no lookup benefit: `DefLevel` already says which link to look in, so there is nothing to
  search.
- *A device-wide registry keyed by `(ClassId, MethodId)`.* Needs a map, so an allocator or
  a fixed-capacity structure with a hashing story, plus a lookup on the hot path — to
  replace something the compiler can already do with a jump table.

### 2. Property access: the same cascade, plus a generic reader

Properties are read through generated getters like any other method, but the subscription
machinery needs to marshal an arbitrary `PropertyId` without knowing which class owns it.
`OcaObject::get_property(&self, PropertyId, &mut dyn Writer)` is a second cascade with the
same shape, writing the value **bare** — exactly the bytes that sit between the property id
and the change type in an `OcaPropertyChangedEventData`.

`ObjectTree::read_property` wraps it and classifies: `BadONo` for an unknown object,
`ParameterError` for a property the class does not declare, `NotImplemented` for one it
declares but cannot produce. It deliberately does **not** consult locks — it is
device-internal state access on the notification path, which has no session of its own. A
controller-facing read goes through `dispatch` and the object's getter, and is gated.

### 3. `SessionId` and locking: a gate in the dispatcher, never in a class

AES70's lock model is per **control session** (one OCP.1 connection), not per device:
AES70-1 §26 rule 9 requires every lock a controller holds to be dropped when its
communication fails, and AES70-3 §6.4.2 makes that concrete for the connection. The
conformance suite tests exactly this — `tests/device/locking.js` opens a *second*
connection, calls `LockTotal` on the first, and requires the second to see `Locked` (3).

So `SessionId` is a parameter of `ObjectTree::dispatch`, and it threads through as follows:

```
runtime (per connection)
  └─ ObjectTree::dispatch(session, command, events, scratch, out)
       ├─ lock gate: ObjectLock::blocks(session, access)   ← before any class code runs
       └─ CallContext { session, topology, events, scratch }
            └─ OcaObject::call(..) ─▶ … ─▶ OcaRoot::call_root
                                            └─ ObjectLock::acquire(state, session)
```

Three consequences fall out of putting the gate in the dispatcher rather than in `OcaRoot`
or in each class:

- **No generated class can forget it.** All 119 of them are gated identically, including
  methods that have nothing to do with locking.
- **The read/write distinction is data, not code.** `MethodDef::access` says whether a
  method is a read; `LockNoWrite` blocks only writes, `LockNoReadWrite` blocks everything.
  The generator derives `access` from the method name (`Get*` and `Find*` are reads,
  everything else is a write), which matches AES70's naming discipline exactly and is
  overridable per method.
- **An unknown `MethodID` is treated as a write.** A totally locked object therefore
  answers `Locked` rather than disclosing whether a method exists to a session that may not
  read it at all.

Because the gate has already established that the caller is either the holder or facing an
unlocked object, `OcaRoot`'s own lock logic is three lines: non-lockable objects answer
`NotImplemented` to `1.3`/`1.4`/`1.6` (AES70-1 §26 rule 2, and the suite skips such an
object rather than failing it); the holder may upgrade or downgrade freely (rule 8); and
`Unlock` is idempotent, so a controller's defensive `Unlock()` is not a protocol error.

`ObjectTree::release_session(SessionId) -> usize` is the explicit disconnect hook. **The
runtime must call it when a connection closes**; otherwise a controller that dies holding a
total lock bricks that object until reboot. It is idempotent and returns how many locks it
dropped.

`SessionId::LOCAL` (zero) is reserved for device-internal calls and is never recorded as a
holder, so internal traffic cannot strand a lock.

### 4. Events: a sink, and the registry lives in `oca-device`

`EventSink::emit(emitter, event, data)` is the only thing an object knows about the outside
world. `CallContext::property_changed` marshals `PropertyID ‖ value ‖ ChangeType` into a
caller-supplied scratch buffer and hands it over; a generated setter is one line.

`emit` cannot fail. An object raising `PropertyChanged` has already changed its state;
failing the method afterwards would leave the controller with a wrong picture, and
back-pressure is the runtime's problem — AES70-1 §9.2.3 requires it to send an `EXCEPTION`
notification and drop the subscription, not to fail the triggering command.

**The subscription registry stays out of `oca-core`, in `oca-device`.** A subscription is
`(event | emitter + property, NotificationDeliveryMode, DestinationInformation)` bound to
*the control session the `AddSubscription2` arrived on* and destroyed with it. Sessions,
connections and delivery modes are the runtime's vocabulary; `oca-core` has no notion of
any of them. Keeping the registry out also preserves the property that makes this crate
testable at all: dispatch is a pure function of `(tree, session, command)` producing a
response and a list of events, exercised in the test suite with a recording sink and no
I/O.

`OcaSubscriptionManager` will be generated into `oca-classes` as an ordinary tree object
holding a reference to a store trait that `oca-device` defines and implements — so the
registry is reached through the *object*, not through `CallContext`, and `oca-core` never
learns it exists.

### 5. The object tree: struct-of-arrays, validated once, immutable in shape

`ObjectTree` borrows two same-length slices: `&mut [&mut dyn OcaObject]` and a scratch
`&mut [Node]` it fills from them. Both work as stack arrays on bare metal or as `Vec`s on a
host; neither needs an allocator, and no `Box` or `Vec` appears in any signature.

`Node` caches the immutable facts about an object — number, container, role, class. It
exists for a structural reason, not a performance one: `GetActionObjects` runs *inside* a
block object, so the block is mutably borrowed while it needs to read its members' numbers
and class ids. Splitting shape from behaviour into separate fields is what makes that
expressible without `unsafe`, interior mutability or a second pass — `&self.nodes` and
`&mut self.objects[i]` are disjoint field borrows. It also makes ADR-0001's "shape is fixed
after construction" a property of the type rather than a convention.

The Node scratch contains two sorted index permutations (ONo and owner plus
Role) and an owner index per object. Construction sorts and validates in
O(n log n), then restores construction order for enumeration. Validation
checks each successful owner link at most twice after building the indexes.
ONo dispatch takes O(log n), exact Role paths take O(path length × log n),
and a recursive listing follows cached owner links in O(n × containment
depth). The Root Block's listing is O(n) because every owned object
reaches it. Traversal uses the caller's existing Node scratch and preserves
the order of `GetActionObjects` and `GetActionObjectsRecursive`.

On the 3,003-object fixture, the median Root Block recursive response fell
from 11.83 ms to 0.224 ms and the last-ONo Get from 1.88 µs to 0.33 µs.
A Node grows from 64 to 88 bytes on x86-64. [Measurements and limits](../dev/large-trees.md).

`ObjectTree::build` refuses to return a tree that violates any structural rule: duplicate
or zero object numbers, a missing root block, an application object in the reserved range
1..=4095, a manager outside it or with a container, a duplicate role among siblings, a
non-empty root-block role, an empty role anywhere else, a dangling container, or a
containment cycle. A device with a duplicate role fails at boot with a named error rather
than three hours into a conformance run.

`Topology::encode_members` and `encode_members_recursive` marshal
`OcaList<OcaObjectIdentification>` and `OcaList<OcaBlockMember>` respectively. They live
here rather than in `oca-classes` because block traversal is tree machinery, not class
behaviour — which makes the generated `OcaBlock` a two-line delegation.

## Consequences

- Adding a class means emitting one `static ClassDef` and one struct with two match
  cascades. Nothing about dispatch, locking, identity or notification is per-class code.
- `OcaRoot` is a concrete struct in `oca-core`, not a generated class. Every class embeds
  it transitively, so `GetClassIdentification`, `GetRole`, `GetLockState` and the whole
  lock model are written once. `OcaRoot::new` takes the *leaf's* `ClassDef`, which is what
  makes `GetClassIdentification` on an `OcaSwitch` answer `1.1.1.4` rather than `1` —
  AES70.js's `find_best_class` walks that lineage key, so answering the wrong level makes
  the object unusable.
- `Role` is a 48-byte inline string rather than a `&'static str`. That costs 32 bytes per
  object and caps a role at 47 UTF-8 bytes, and buys a lifetime-free `OcaRoot` (and
  therefore a lifetime-free class hierarchy and `Node`) plus a YAML factory that does not
  have to leak. `Owner` lives in `OcaRoot` too, even though `Owner` is a level-2 property,
  because containment is universal structure the tree must validate for every object.
- `LockState` and `PropertyChangeType` are defined in `oca-core` rather than `oca-types`
  because the datatype generator has not run yet. When it does, `oca-core` should
  re-export from `oca-types` instead of defining them.
- `From<CodecError> for MethodError` is the single place a marshalling failure becomes an
  AES70 status. It lives here rather than in `oca-codec`, which has no business knowing
  device semantics, and it is what lets a generated method body use `?` freely.
- Dispatch centrally rejects a parameter block the method did not fully consume
  (`ParameterError`), so no generated body has to remember `expect_exhausted`.

## Where AES70.js overrules the standard, or the standard is silent

Per `STACK-CONFORMANCE.md`, AES70.js wins.

1. **`LockTotal` and `LockReadOnly` are legacy names.** They refer to
   `SetLockNoReadWrite` and `SetLockNoWrite`. The generated metadata records
   the aliases and dispatch uses method IDs `1.3` and `1.6`.
2. **`GetMembers` / `GetMembersRecursive` likewise.** They are the pre-2024 names for
   `GetActionObjects` (`3.5`) and `GetActionObjectsRecursive` (`3.6`); the rename kept the
   indices. Confirmed by `aes70js-testsuite/tests/device/custom_class.js:13-14`.
3. **`OcaPropertyChangedEventData` is positional.** The value occupies the
   bytes between the four-byte property ID and the final one-byte change
   type. Keep that field free of padding so the controller reads the
   correct value and change type.
   **Resolution:** `encode_property_changed` emits exactly that, verified against the
   captured `0004 0001 c0c00000 01` for `Gain = -6 dB`.
4. **`Role` uniqueness is "should", not "shall".** AES70-1 §8.3 says a role "should be
   unique within each Block" while also calling `Role` optional, and §8.3.1 reserves the
   empty role for the root block. The conformance suite's `CheckPath` treats a collision
   and an empty role as failures. **Resolution:** both are hard errors at construction.
5. **`Unlock` on an unlocked object is undefined.** No source states a status.
   **Resolution:** succeed. `InvalidRequest` would break a controller that unlocks
   defensively, and the interop risk is asymmetric.
6. **`GetLockState` on a non-lockable object is undefined.** **Resolution:** answer
   `NoLock`. Only the three lock *commands* return `NotImplemented` (AES70-1 §26 rule 2);
   a controller must be able to discover that an object cannot be locked, and the suite
   calls `GetLockable` before deciding whether to test locking at all.
