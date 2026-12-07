#![no_std]
#![deny(missing_docs)]
//! The embedded seam: an AES70 **Device** behind a C ABI, with no heap, no allocator and
//! no I/O of its own (ADR-0006).
//!
//! # What this crate is
//!
//! A `staticlib`. C owns `main`, the sockets and the clock; this owns the object tree, the
//! framing buffers and the protocol. That split costs nothing to adopt, because
//! `oca-device`'s runtime is already a pure function of `(state, input, now)` — `feed` and
//! `poll` take the time as a parameter, so "the C side owns the clock" is a call signature
//! rather than a refactor.
//!
//! # The interface
//!
//! The device entry points wrap the Rust API and share one output callback:
//!
//! | C | Rust |
//! | --- | --- |
//! | [`oca_session_open`] | [`Device::open_session`] + [`Session::new`] |
//! | [`oca_feed`] | [`Device::feed`] |
//! | [`oca_tick`] | [`Device::poll`] |
//! | [`oca_notify`] | [`Device::notify_property_changed`] |
//! | [`oca_inject_property_changed`] | [`Device::inject_property_changed`] |
//! | [`oca_session_close`] | [`Device::close_session`] |
//!
//! The public header is `crates/oca-ffi/include/oca_ffi.h`.
//!
//! [`oca_largest_pdu`] is exported alongside them and is deliberately *not* in that table.
//! It takes no session, transmits nothing and cannot change what the device answers; it
//! reads one counter, so that the host can report the buffer margin ADR-0007's derivation is
//! judged by. A loop that never calls it is still a complete port.
//!
//! ## Why output is a callback and not a return value
//!
//! A response goes back on the connection its command arrived on; an
//! `Ocp1Notification2` does not. A `SetPosition` on session A must reach every *other*
//! session subscribed to that object, so the runtime names the destination and lets the
//! transport route — which is exactly what [`Transmit`] does in Rust and what
//! `oca_transmit_fn` does here. Back-pressure and short writes stay with the transport,
//! so the C side holds exactly one piece of **Device** state: a session-to-socket table.
//!
//! ## Why the raw-payload notification is not exported
//!
//! [`Device::notify`] takes an already-marshalled event payload. Exporting it would put
//! wire-format correctness in the shim, where no test can see it. [`oca_notify`] takes an
//! **ONo**, a `PropertyId` and a change type instead, and lets
//! [`Device::notify_property_changed`] read the value out of the tree and marshal it.
//!
//! # `unsafe`, panics and statics
//!
//! `#![forbid(unsafe_code)]` rejects a C ABI outright — `#[no_mangle]` alone is enough to
//! trip it — so this crate is the one ADR-0006 permits to say `deny(unsafe_code)`, with an
//! `#[allow(unsafe_code)]` on each item that needs it. The seven crates below it keep
//! `forbid`.
//!
//! A `no_std` `staticlib` will not link with unwinding, so both cargo profiles set
//! `panic = "abort"` and this crate supplies the [`#[panic_handler]`](panic). That is also
//! the correct semantic: unwinding across a C ABI boundary is undefined.
//!
//! Because C owns the loop, every call returns between PDUs and the **Device** must
//! outlive all of them. The objects, the `Node` array, the marshalling storage and the
//! per-session framing buffers therefore live in `static`s, not in a stack frame, and the
//! runtime is built lazily on the first call in. On the target that also puts them in
//! `.bss` rather than on a 2–8 KiB RTOS thread stack, where they would not fit.
//!
//! # Threading
//!
//! **This library is single-threaded.** [`Device`] is `!Send` and `!Sync`, the statics
//! below are shared through wrappers that assert `Sync` on that basis, and every entry
//! point takes `&mut` state derived from them. Call them from one thread — the C loop's.
//! That is the same contract `oca-net` works under, where "the thread that calls `serve`
//! is the only thread that ever touches the device".

use core::array;
use core::cell::UnsafeCell;
use core::mem::MaybeUninit;

use oca_core::{OcaObject, PropertyChangeType, SessionId};
use oca_device::{Device, DeviceBuffers, Disposition, KeepAliveConfig, Millis, Session, Transmit};
use oca_types::{ONo, OcaStatus, PropertyId};

// The generator supplies each field, its constructor and its distinct reference slot.
// Keep the raw-pointer writes here so other generated trees remain entirely safe Rust.
macro_rules! init_device_objects {
    ($subscriptions:ident; $($chunk:ident [$($slot:literal: $field:ident = $value:expr,)+]),+ $(,)?) => {
        const _: () = {
            let slots = [$($($slot,)+)+];
            assert!(slots.len() == OBJECT_COUNT);
            let mut index = 0;
            while index < slots.len() {
                assert!(slots[index] == index);
                index += 1;
            }
        };
        // Require an exhaustive field pattern so duplicate or missing fields
        // also fail at compile time. The pattern borrows the aggregate.
        const _: fn(&DeviceObjects<'_>) = |DeviceObjects { $($($field: _,)+)+ }| {};

        #[allow(unsafe_code)]
        pub(super) fn init_in_place<'a, 'store: 'a>(
            objects: &'a mut core::mem::MaybeUninit<DeviceObjects<'store>>,
            slots: &'a mut core::mem::MaybeUninit<[&'a mut dyn oca_core::OcaObject; OBJECT_COUNT]>,
            $subscriptions: &'store dyn oca_classes::manual::subscription::SubscriptionStore,
        ) -> &'a mut [&'a mut dyn oca_core::OcaObject; OBJECT_COUNT] {
            $(
                // Without this boundary an unoptimized build can reserve temporaries
                // for every constructor in one frame.
                ///
                /// # Safety
                ///
                /// Both pointers must reference exclusive, aligned storage for the
                /// full aggregate and slot array. This chunk's fields and slots must
                /// be uninitialized and unused by all other live references.
                #[inline(never)]
                unsafe fn $chunk<'a, 'store: 'a>(
                    objects: *mut DeviceObjects<'store>,
                    slots: *mut &'a mut dyn oca_core::OcaObject,
                    $subscriptions: &'store dyn oca_classes::manual::subscription::SubscriptionStore,
                ) {
                    $(
                        // SAFETY: Each field is in bounds and uniquely borrowed.
                        // Project it without referencing a partially initialized
                        // DeviceObjects, then initialize the field and its slot once.
                        unsafe {
                            let field = &raw mut (*objects).$field;
                            field.write($value);
                            slots.add($slot).write(&mut *field);
                        }
                    )+
                }
            )+
            let objects = objects.as_mut_ptr();
            let first_slot = slots.as_mut_ptr().cast();
            // SAFETY: Both pointers come from exclusive, aligned MaybeUninit storage.
            // The generated chunks initialize each field and slot exactly once, in
            // construction order. The initialized references borrow the object storage.
            unsafe {
                $($chunk(objects, first_slot, $subscriptions);)+
                slots.assume_init_mut()
            }
        }
    };
}

/// The generated tree and derived buffers for `OCA_DEVICE_YAML` at build time.
/// The default is the host golden trace's `crates/oca-factory/examples/realistic.yaml`.
mod device_tree {
    include!(concat!(env!("OUT_DIR"), "/device_tree.rs"));
}

/// How many control connections this build serves at once.
///
/// The oracle needs two — `Locking` opens a second connection to test contention — and its
/// fragmentation pass relays through a proxy that holds one more. Eight leaves room for a
/// controller and a monitor without making the framing buffers the largest thing in `.bss`:
/// at the generated `SESSION_BUFFER` the whole table is
/// `MAX_SESSIONS × SESSION_BUFFER` bytes.
pub const MAX_SESSIONS: usize = 8;

/// Objects in the **generated tree**, the AES70 conformance floor included.
#[allow(unsafe_code)]
#[no_mangle]
pub static OCA_OBJECT_COUNT: usize = device_tree::OBJECT_COUNT;

/// Bytes of framing buffer one session gets — the **derived buffer**, not
/// `RECOMMENDED_SESSION_BUFFER`.
#[allow(unsafe_code)]
#[no_mangle]
pub static OCA_SESSION_BUFFER: usize = device_tree::SESSION_BUFFER;

/// The largest `PduSize` a **Controller** may send before `OCA_SESSION_BUFFER`'s margin is
/// gone — half the buffer, the safety factor ADR-0007's derivation multiplies by.
///
/// Exported next to the buffer it belongs to, because the number it is compared against —
/// [`oca_largest_pdu`] — is only meaningful beside it, and the harness reads both out of the
/// library rather than recomputing the derivation in a shell script.
#[allow(unsafe_code)]
#[no_mangle]
pub static OCA_SESSION_PDU_BUDGET: usize = device_tree::SESSION_PDU_BUDGET;

/// Whether the description forced `OCA_SESSION_BUFFER` below its derived size.
///
/// Exported rather than merely compiled in because ADR-0008's buffer-margin gate has to
/// report a forced constant loudly, and it reads the built library rather than the YAML.
#[allow(unsafe_code)]
#[no_mangle]
pub static OCA_SESSION_BUFFER_FORCED: bool = device_tree::SESSION_BUFFER_FORCED;

/// Bytes of shared marshalling storage the device divides between events, parameters and
/// the outbound PDU.
#[allow(unsafe_code)]
#[no_mangle]
pub static OCA_DEVICE_BUFFER: usize = device_tree::DEVICE_BUFFER;

/// Whether the description forced `OCA_DEVICE_BUFFER` below its derived size.
#[allow(unsafe_code)]
#[no_mangle]
pub static OCA_DEVICE_BUFFER_FORCED: bool = device_tree::DEVICE_BUFFER_FORCED;

/// [`MAX_SESSIONS`], for a host that sizes its own connection table from it.
#[allow(unsafe_code)]
#[no_mangle]
pub static OCA_MAX_SESSIONS: usize = MAX_SESSIONS;

/// [`oca_feed`] / [`oca_tick`]: the connection may stay open.
pub const OCA_OPEN: i32 = 0;
/// [`oca_feed`] / [`oca_tick`]: close the connection — the peer missed three heartbeats.
pub const OCA_CLOSE_PEER_TIMEOUT: i32 = 1;
/// [`oca_feed`] / [`oca_tick`]: close the connection — the byte stream desynchronised.
pub const OCA_CLOSE_FRAMING: i32 = 2;
/// Any entry point: the session number names no open session.
pub const OCA_ERR_NO_SESSION: i32 = -1;
/// [`oca_notify`]: the change type is not an `OcaPropertyChangeType` value.
pub const OCA_ERR_BAD_CHANGE_TYPE: i32 = -2;

/// Where the device's outbound PDUs go: one callback, keyed by the **session** the PDU is
/// destined for.
///
/// `pdu` is one complete OCP.1 PDU including its `SyncVal`. It borrows the runtime's
/// scratch and is invalid once the callback returns, so an implementation that queues must
/// copy. `NULL` is accepted and discards everything, which is what a device-internal call
/// made before any controller connected wants.
///
/// It runs with the runtime borrowed, so it must not call back into this library. Write the
/// bytes, or copy them; do anything else afterwards.
pub type OcaTransmitFn = Option<extern "C" fn(session: u32, pdu: *const u8, len: usize)>;

/// One command, as the device dispatched it: who asked, of which object, for which method,
/// and the status the response will carry.
///
/// Only compiled with the `trace` feature. See [`oca_trace`].
#[cfg(feature = "trace")]
pub type OcaTraceFn =
    Option<extern "C" fn(session: u32, ono: u32, def_level: u16, index: u16, status: u8)>;

// ---------------------------------------------------------------------------------------
// Storage that outlives every call
// ---------------------------------------------------------------------------------------

/// A `static` cell whose contents are reachable as `&'static mut`.
///
/// The runtime borrows everything it touches — `&'a mut [Node]`,
/// `&'a mut [&'a mut dyn OcaObject]`, `DeviceBuffers<'a>` — from storage the caller placed
/// somewhere with a stable address. On the host that storage is a stack frame; here it
/// cannot be, because C owns the loop and every call returns. `'a` is therefore `'static`,
/// and `'static` storage that is written at run time is what this is.
struct SyncCell<T>(UnsafeCell<T>);

// SAFETY: nothing here is thread-safe and nothing pretends to be. `Device` is `!Send` and
// `!Sync`, so the contract this crate documents — one thread calls in — is not an
// additional restriction but the only usable one. `Sync` is asserted so the values can be
// `static` at all; a second thread calling in violates the header's contract, not this
// impl's.
#[allow(unsafe_code)]
unsafe impl<T> Sync for SyncCell<T> {}

impl<T> SyncCell<T> {
    const fn new(value: T) -> SyncCell<T> {
        SyncCell(UnsafeCell::new(value))
    }

    /// The contents, for the rest of the program's life.
    ///
    /// # Safety
    ///
    /// The caller must not hold two live borrows of the same cell. Every call site below
    /// either takes the borrow once during initialisation and keeps it, or takes it for
    /// the duration of one entry point.
    #[allow(unsafe_code)]
    unsafe fn get(&self) -> &'static mut T {
        // SAFETY: the pointer comes from a `static`, so it is non-null, aligned and valid
        // for the whole program. The lifetime is unbounded on purpose; see the doc above
        // for the aliasing obligation the caller carries.
        unsafe { &mut *self.0.get() }
    }
}

/// The subscription registry, shared rather than owned: it is `&'a dyn SubscriptionTable`
/// to the runtime and `&'store dyn SubscriptionStore` to the generated
/// `OcaSubscriptionManager`, and its interior mutability is already a `RefCell`.
struct SyncRegistry(oca_device::SubscriptionRegistry<SUBSCRIPTION_CAPACITY>);

const SUBSCRIPTION_LIMIT: usize = oca_device::tree_subscription_limit(device_tree::OBJECT_COUNT);
const SUBSCRIPTION_CAPACITY: usize = 2 * SUBSCRIPTION_LIMIT;

// SAFETY: as `SyncCell`. The registry is `!Sync` because of its `RefCell`; this crate is
// single-threaded by contract, so the cell is never reached from two threads.
#[allow(unsafe_code)]
unsafe impl Sync for SyncRegistry {}

/// The one registry every object and the runtime share.
static REGISTRY: SyncRegistry = SyncRegistry(oca_device::SubscriptionRegistry::with_session_limit(
    SUBSCRIPTION_LIMIT,
));

/// The generated `Node` scratch `ObjectTree::build` fills in.
static NODES: SyncCell<[oca_core::Node; device_tree::OBJECT_COUNT]> =
    SyncCell::new(device_tree::NODES);

/// The generated marshalling storage `DeviceBuffers::split` divides up.
static STORAGE: SyncCell<[u8; device_tree::DEVICE_BUFFER]> = SyncCell::new(device_tree::STORAGE);

/// The framing buffers, one per session slot, sized from the **derived buffer** constant.
///
/// `SESSION_BUFFER`, never `RECOMMENDED_SESSION_BUFFER`: the recommendation is AES70.js's
/// own 64 KiB batching cap, and ADR-0007 derives the real number from the tree the
/// **Controller** actually walks.
static SESSION_BUFFERS: SyncCell<[[u8; device_tree::SESSION_BUFFER]; MAX_SESSIONS]> =
    SyncCell::new([[0; device_tree::SESSION_BUFFER]; MAX_SESSIONS]);

/// The objects themselves, built once from the generated constructors.
static OBJECTS: SyncCell<MaybeUninit<device_tree::DeviceObjects<'static>>> =
    SyncCell::new(MaybeUninit::uninit());

/// The borrowed view of [`OBJECTS`] that `ObjectTree::build` binds into a tree.
type ObjectRefs = [&'static mut dyn OcaObject; device_tree::OBJECT_COUNT];
static BORROWED: SyncCell<MaybeUninit<ObjectRefs>> = SyncCell::new(MaybeUninit::uninit());

/// The runtime, built on the first call in.
static RUNTIME: SyncCell<Option<Runtime>> = SyncCell::new(None);

/// The **Device** and its open sessions.
struct Runtime {
    device: Device<'static>,
    sessions: [Option<Session<'static>>; MAX_SESSIONS],
    /// The largest `PduSize` any session has seen since boot.
    ///
    /// Kept here rather than read out of a [`Session`] on demand, because the number is
    /// wanted after the run and a session's counters die with the connection — and the
    /// session that sent the largest batch is usually one that has already hung up.
    largest_pdu: u32,
}

impl Runtime {
    /// Assembles the generated tree into a running device.
    ///
    /// Every `expect` here is a build-time fact restated at run time: the tree comes from
    /// `oca-codegen`, which refuses to emit a description `oca-factory` would reject, and
    /// `crates/oca-generated-tree/tests/seam.rs` builds the same output through
    /// `Device::build`. A failure is a defect in this crate's assembly, not a condition a
    /// peer can provoke, so aborting is the honest response.
    fn build() -> Runtime {
        // SAFETY: `Runtime::build` runs once, from `runtime()`, which caches its result.
        // Each of these borrows is taken exactly here and then held for the program's
        // life, so no second live borrow of any of them can exist.
        #[allow(unsafe_code)]
        let (objects, borrowed, nodes, storage) =
            unsafe { (OBJECTS.get(), BORROWED.get(), NODES.get(), STORAGE.get()) };

        let borrowed = device_tree::init_in_place(objects, borrowed, &REGISTRY.0);
        let buffers = DeviceBuffers::split(storage)
            .expect("the generated DEVICE_BUFFER splits into usable regions");
        let mut device = Device::build(nodes, borrowed, &REGISTRY.0, buffers)
            .expect("the generated tree is a valid device");
        observe(&mut device);

        Runtime {
            device,
            sessions: array::from_fn(|_| None),
            largest_pdu: 0,
        }
    }

    /// The device and the session `session` names, borrowed apart.
    ///
    /// [`Device::feed`] takes both at once, and they are two fields of one struct — so the
    /// lookup has to yield both from a single destructuring rather than borrow `self`
    /// twice.
    fn session(&mut self, session: u32) -> Option<(&mut Device<'static>, &mut Session<'static>)> {
        let Runtime {
            device, sessions, ..
        } = self;
        let open = sessions
            .iter_mut()
            .flatten()
            .find(|open| open.id().get() == session)?;
        Some((device, open))
    }
}

/// Installs the diagnostic command hook the `trace` feature adds.
#[cfg(feature = "trace")]
fn observe(device: &mut Device<'static>) {
    device.observe(&trace::HOOK);
}

/// Without the `trace` feature there is no observer, and the device does one `Option` test
/// per command instead of a call.
#[cfg(not(feature = "trace"))]
fn observe(_device: &mut Device<'static>) {}

/// The runtime, built on first use.
fn runtime() -> &'static mut Runtime {
    // SAFETY: single-threaded by contract, and no entry point holds this borrow across a
    // call to another one — each takes it, uses it, and returns.
    #[allow(unsafe_code)]
    let slot = unsafe { RUNTIME.get() };
    slot.get_or_insert_with(Runtime::build)
}

/// Session slot `index`'s framing buffer.
///
/// Sound because each index is handed out to at most one live [`Session`] at a time:
/// [`oca_session_open`] only takes an empty slot, and [`oca_session_close`] drops the
/// session that held the previous borrow before the slot can be reused.
fn session_buffer(index: usize) -> &'static mut [u8] {
    // SAFETY: `index < MAX_SESSIONS`, checked by the caller, so the projection is in
    // bounds; `addr_of_mut!` narrows to the one element without ever materialising a
    // reference to the whole array, so buffers handed out for different indices do not
    // alias.
    #[allow(unsafe_code)]
    unsafe {
        let all = SESSION_BUFFERS.0.get();
        let one = core::ptr::addr_of_mut!((*all)[index]);
        core::slice::from_raw_parts_mut(one.cast::<u8>(), device_tree::SESSION_BUFFER)
    }
}

/// [`Transmit`] over the C callback.
struct CTransmit(OcaTransmitFn);

impl Transmit for CTransmit {
    fn transmit(&mut self, session: SessionId, pdu: &[u8]) {
        if let Some(out) = self.0 {
            out(session.get(), pdu.as_ptr(), pdu.len());
        }
    }
}

/// A [`Disposition`] as the C return code.
fn disposition(value: Disposition) -> i32 {
    match value {
        Disposition::Open => OCA_OPEN,
        Disposition::Close(oca_device::CloseReason::PeerTimeout) => OCA_CLOSE_PEER_TIMEOUT,
        Disposition::Close(oca_device::CloseReason::Framing(_)) => OCA_CLOSE_FRAMING,
    }
}

// ---------------------------------------------------------------------------------------
// The C ABI
// ---------------------------------------------------------------------------------------

/// Mints a session for a newly accepted connection, and returns its number.
///
/// Returns `0` — never a valid session — when [`MAX_SESSIONS`] connections are already
/// open, which the caller should treat as "accept and immediately close".
///
/// `now_ms` starts the session's heartbeat clock. It is a parameter for the same reason
/// [`oca_feed`]'s is: the C side owns the clock, and a session whose clock started at zero
/// while the caller's is elsewhere would be declared dead before its first **KeepAlive**.
///
/// # Safety
///
/// Call from one thread only; see the crate documentation.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn oca_session_open(now_ms: u64) -> u32 {
    let runtime = runtime();
    let Some(index) = runtime.sessions.iter().position(Option::is_none) else {
        return 0;
    };
    let id = runtime.device.open_session();
    let buffer = session_buffer(index);
    let session = Session::new(id, buffer, KeepAliveConfig::DEFAULT, Millis::new(now_ms));
    // `position` returned this index, so the slot exists and is empty.
    if let Some(slot) = runtime.sessions.get_mut(index) {
        *slot = Some(session);
    }
    id.get()
}

/// Feeds received bytes in, and puts whatever they provoke on the wire through `out`.
///
/// `bytes` may be any fragment of the stream — a single byte, several whole PDUs, or half
/// of one; arbitrary fragmentation is the normal case, and the oracle re-runs its whole
/// suite through a proxy that splits every write at a random offset.
///
/// Returns [`OCA_OPEN`], [`OCA_CLOSE_PEER_TIMEOUT`], [`OCA_CLOSE_FRAMING`] or
/// [`OCA_ERR_NO_SESSION`]. On any close code the caller must close the socket and call
/// [`oca_session_close`].
///
/// # Safety
///
/// `bytes` must point to `len` readable bytes, or be `NULL` with `len` zero. Call from one
/// thread only.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn oca_feed(
    session: u32,
    bytes: *const u8,
    len: usize,
    now_ms: u64,
    out: OcaTransmitFn,
) -> i32 {
    let runtime = runtime();
    let Some((device, open)) = runtime.session(session) else {
        return OCA_ERR_NO_SESSION;
    };
    // SAFETY: the caller guarantees `len` readable bytes at `bytes`; an empty read is
    // spelled as a null pointer with a zero length, which `from_raw_parts` will not accept.
    let bytes = if bytes.is_null() || len == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(bytes, len) }
    };
    let mut out = CTransmit(out);
    let verdict = device.feed(open, bytes, Millis::new(now_ms), &mut out);
    // Folded in here, on the only path that can move it: `oca_feed` is where PDUs are
    // framed. Reading it back out of the session afterwards costs one compare and keeps
    // [`oca_largest_pdu`] answerable once the connection is gone.
    let largest = open.stats().largest_pdu;
    runtime.largest_pdu = runtime.largest_pdu.max(largest);
    disposition(verdict)
}

/// The largest `PduSize` any **Controller** has declared on any session since boot.
///
/// Zero until a PDU arrives. Read-only, takes no session and transmits nothing: this is a
/// diagnostic accessor that the loop can call on demand
/// `crates/oca-ffi/include/oca_ffi.h` documents.
///
/// Compare it against [`OCA_SESSION_PDU_BUDGET`]. Above that, the framing buffer ADR-0007
/// derived from the object count has spent the safety factor the derivation multiplies by,
/// and the next honest controller to batch a little harder loses its session to a terminal
/// framing error with no clue on its side. A size too large to accept is counted too, so the
/// number does not stop just below the buffer it is meant to police.
///
/// # Safety
///
/// Call from one thread only; see the crate documentation.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn oca_largest_pdu() -> u32 {
    runtime().largest_pdu
}

/// Advances the heartbeat: emits one if due, and reports a peer that has gone silent.
///
/// Call whenever there is nothing to feed, at least once per heartbeat period — the AES70
/// Explorer default is 1 s, so a few hundred milliseconds is the right cadence. Return
/// codes are [`oca_feed`]'s.
///
/// # Safety
///
/// Call from one thread only.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn oca_tick(session: u32, now_ms: u64, out: OcaTransmitFn) -> i32 {
    let Some((device, open)) = runtime().session(session) else {
        return OCA_ERR_NO_SESSION;
    };
    let mut out = CTransmit(out);
    disposition(device.poll(open, Millis::new(now_ms), &mut out))
}

/// Reads a property out of the tree and notifies every subscribed session.
///
/// For a device whose state changes on its own — a front-panel knob, a sensor reading.
/// Marshalling stays in Rust deliberately: the raw-payload entry point
/// [`Device::notify`] is not exported, because an FFI that accepted a pre-marshalled event
/// payload would put wire-format correctness in this shim, where no test can see it.
///
/// Returns the number of sessions notified, or the negated `OcaStatus` for a rejected
/// request — `-5` for an unknown **ONo**, `-6` for a property the class does not declare,
/// `-8` for one it cannot produce, `-14` for a payload that did not fit — or
/// [`OCA_ERR_BAD_CHANGE_TYPE`].
///
/// # Safety
///
/// Call from one thread only.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn oca_notify(
    ono: u32,
    def_level: u16,
    index: u16,
    change: u8,
    out: OcaTransmitFn,
) -> i32 {
    let Some(change) = PropertyChangeType::from_u8(change) else {
        return OCA_ERR_BAD_CHANGE_TYPE;
    };
    let runtime = runtime();
    let mut out = CTransmit(out);
    match runtime.device.notify_property_changed(
        ONo::new(ono),
        PropertyId::new(def_level, index),
        change,
        &mut out,
    ) {
        Ok(counts) => i32::try_from(counts.delivered).unwrap_or(i32::MAX),
        Err(status) => -i32::from(status.as_u8()),
    }
}

/// Updates a property from one bare OCP.1 value and notifies subscribers on change.
///
/// Returns the number of notifications delivered, or a negated OcaStatus for a
/// rejected request. A null pointer with nonzero length returns ParameterError.
///
/// # Safety
///
/// A non-null `bytes` must point to `len` initialized readable bytes in one
/// allocation outside the library's runtime storage, with `len` at most
/// `isize::MAX`. The bytes must stay valid and unchanged throughout the call.
/// Call from one thread only. The callback must not re-enter the library.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn oca_inject_property_changed(
    ono: u32,
    def_level: u16,
    index: u16,
    bytes: *const u8,
    len: usize,
    out: OcaTransmitFn,
) -> i32 {
    let value = if len == 0 {
        &[]
    } else if bytes.is_null() {
        return -i32::from(OcaStatus::ParameterError.as_u8());
    } else {
        // SAFETY: the caller guarantees readable, immutable storage for this call.
        unsafe { core::slice::from_raw_parts(bytes, len) }
    };
    let mut out = CTransmit(out);
    match runtime().device.inject_property_changed(
        ONo::new(ono),
        PropertyId::new(def_level, index),
        value,
        &mut out,
    ) {
        Ok(counts) => i32::try_from(counts.delivered).unwrap_or(i32::MAX),
        Err(status) => -i32::from(status.as_u8()),
    }
}

/// Tears a session down: drops every lock and every subscription it held.
///
/// Both halves are mandatory — AES70-1 §26 rule 9 and AES70-3 §6.4.2 — because a
/// controller that dies holding a total lock would otherwise brick that object until
/// reboot, and a stale subscription would aim notifications at a session number a later
/// connection may be given. Idempotent.
///
/// # Safety
///
/// Call from one thread only.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn oca_session_close(session: u32) {
    if session == 0 {
        return;
    }
    let runtime = runtime();
    if let Some(index) = runtime
        .sessions
        .iter()
        .position(|slot| slot.as_ref().is_some_and(|open| open.id().get() == session))
    {
        if let Some(slot) = runtime.sessions.get_mut(index) {
            *slot = None;
        }
    }
    let _released = runtime.device.close_session(SessionId::new(session));
}

/// The diagnostic command hook the **golden trace** is recorded through.
///
/// This feature-gated entry point lets the host produce the conformance trace. The
/// shipping build does not have it.
#[cfg(feature = "trace")]
mod trace {
    use oca_core::{Outcome, SessionId};
    use oca_device::oca_codec::Ocp1Command;
    use oca_device::CommandObserver;

    use crate::{OcaTraceFn, SyncCell};

    /// Where dispatched commands are reported, or `None` until [`crate::oca_trace`] sets it.
    static SINK: SyncCell<OcaTraceFn> = SyncCell::new(None);

    /// The observer installed on the device, forwarding to [`SINK`].
    pub(crate) static HOOK: Hook = Hook;

    /// A [`CommandObserver`] that reports commands and ignores PDUs.
    ///
    /// PDUs need no hook here: they already reach the host through `oca_transmit_fn`, in
    /// the same order, because the runtime tees the observer immediately before the
    /// transport. So the host sees exactly the two event streams `oca_factory::trace`
    /// replays, and the normalisation — dropping **KeepAlive** PDUs, blanking the handle,
    /// filing each PDU under the command it answers — stays in the one place that
    /// implements it.
    #[derive(Debug)]
    pub(crate) struct Hook;

    impl CommandObserver for Hook {
        fn dispatched(&self, session: SessionId, command: &Ocp1Command<'_>, outcome: Outcome) {
            // SAFETY: single-threaded by contract; the borrow does not outlive this call.
            #[allow(unsafe_code)]
            let sink = unsafe { SINK.get() };
            if let Some(report) = *sink {
                report(
                    session.get(),
                    command.target.get(),
                    command.method.def_level,
                    command.method.index,
                    outcome.status.as_u8(),
                );
            }
        }
    }

    /// Reports every dispatched command to `observer`, or stops reporting when it is `NULL`.
    ///
    /// # Safety
    ///
    /// Call from one thread only, before the first command arrives.
    #[allow(unsafe_code)]
    #[no_mangle]
    pub unsafe extern "C" fn oca_trace(observer: OcaTraceFn) {
        // SAFETY: as above.
        let sink = unsafe { SINK.get() };
        *sink = observer;
    }
}

/// Panics on purpose, so a port can prove where a panic ends up.
///
/// [`panic`] routes to the C runtime's `abort()`, and on an RTOS that is supposed to reach
/// the fatal-error handler rather than return, corrupt memory or spin. That claim is only
/// worth anything if somebody makes it happen, so this exists to make it happen — once,
/// from a build made for the purpose.
///
/// Behind the non-default `panic-probe` feature: a shipping library with a deliberate
/// crash in its ABI would be a defect, not a diagnostic. `crates/oca-ffi/include/oca_ffi.h`
/// declares it under `OCA_FFI_PANIC_PROBE` for the same reason.
///
/// # Safety
///
/// Never returns. Call it from a build you intend to crash.
#[cfg(feature = "panic-probe")]
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn oca_panic_probe() -> ! {
    panic!("oca_panic_probe: a deliberate panic from the embedded seam");
}

/// Aborts, because unwinding across a C ABI boundary is undefined and a `no_std`
/// `staticlib` does not link with unwinding at all.
///
/// `abort` is the C runtime's; Zephyr's libc provides it, as does glibc for the host proof
/// program. Reaching here means a `Result` the generated tree makes impossible came back
/// `Err`, or the runtime hit a bug — `oca-core` promises "no panics on any input a peer
/// controls", so a peer cannot get here.
/// Satisfies a reference the prebuilt `core` carries, and is never called.
///
/// `panic = "abort"` removes unwinding from *this* crate's code, but the `core` rlib that
/// ships with the toolchain was compiled for a target that has unwinding, and it emits a
/// `DW.ref.rust_eh_personality` relocation. Linking the archive into a C program therefore
/// fails with `undefined reference to rust_eh_personality` unless the symbol exists.
/// Defining the personality routine properly needs `#[lang = "eh_personality"]`, which is
/// nightly-only, and rebuilding `core` needs `-Z build-std`; an empty symbol is the stable
/// answer, and it is sound precisely because nothing unwinds — with `panic = "abort"` there
/// is no path that reaches a personality routine.
///
/// Any C build that links this archive needs this, `native_sim` included.
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn rust_eh_personality() {}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    extern "C" {
        fn abort() -> !;
    }
    // SAFETY: `abort` takes no arguments and does not return; every C runtime this library
    // links against provides it.
    #[allow(unsafe_code)]
    unsafe {
        abort()
    }
}
