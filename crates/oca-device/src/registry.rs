//! The subscription registry: [`SubscriptionRegistry`], and the [`SubscriptionTable`]
//! view the notification path reads it through.
//!
//! # Why the registry lives here and not in `oca-core`
//!
//! ADR-0004 §4: a subscription is bound to *the control session the `AddSubscription2`
//! arrived on* and dies with it (AES70-1 §26 rule 9, AES70-3 §6.4.2). Sessions and
//! connections are the runtime's vocabulary, so `oca-core` must not learn they exist —
//! keeping it out is what preserves "dispatch is a pure function of `(tree, session,
//! command)`".
//!
//! # The three contracts `SubscriptionStore` imposes
//!
//! 1. **`&self` and interior mutability.** The manager object at ONo 4 is moved into the
//!    object tree and is mutably borrowed for the whole of a dispatch, while the fan-out
//!    — which runs *outside* dispatch — must read the same table. Only a shared reference
//!    reaches both, so the table sits behind a [`RefCell`]. Every access uses
//!    `try_borrow`/`try_borrow_mut` and degrades to
//!    [`OcaStatus::DeviceError`] rather than panicking:
//!    nothing in this crate re-enters, but "never panic on anything a peer controls" is
//!    cheaper to guarantee than to argue.
//! 2. **Blobs are copied on insert.** `subscriber_context` and `destination_information`
//!    borrow the command's parameter bytes, which are the frame buffer, which is reused by
//!    the very next command. They are copied into the entry's inline storage; a blob
//!    larger than `BLOB` bytes is refused with
//!    [`ParameterOutOfRange`](oca_types::OcaStatus::ParameterOutOfRange), which is also the
//!    number [`GetMaximumSubscriberContextLength`](SubscriptionStore::max_subscriber_context_length)
//!    reports so a controller can see the limit before it hits it.
//! 3. **Subscriptions die with the session.** [`SubscriptionTable::release_session`] is
//!    the sweep, and [`Device::close_session`](crate::Device::close_session) calls it
//!    beside [`ObjectTree::release_session`](oca_core::ObjectTree::release_session).
//!
//! # Bounds
//!
//! Inline storage gives embedded Devices a fixed footprint. A host can reserve a
//! larger fixed table at construction with the `alloc` feature. A full table
//! returns [`BufferOverflow`](oca_types::OcaStatus::BufferOverflow).
//! Emitter buckets keep notification delivery and duplicate detection local
//! to the subscriptions in the bucket. Entries retain their slot order, even
//! when a removed slot is later reused.

use core::cell::RefCell;
use core::fmt;

#[cfg(feature = "alloc")]
use alloc::{boxed::Box, vec};

use oca_classes::manual::subscription::{
    EventSubscription, PropertySubscription, SubscriptionGeneration, SubscriptionStore,
};
use oca_codec::OcaMethod;
use oca_core::SessionId;
use oca_types::{EventId, ONo, OcaNotificationDeliveryMode, OcaStatus, PropertyId};

/// Subscriptions a [`SubscriptionRegistry`] holds when its capacity is left to default.
pub const DEFAULT_SUBSCRIPTIONS: usize = 64;

/// Subscriptions reserved for each of two Controllers by the default tree embeddings.
///
/// Each can subscribe to PropertyChanged on every object. The floor also preserves
/// the allowance for one Controller on a small Device.
#[must_use]
pub const fn tree_subscription_limit(object_count: usize) -> usize {
    if object_count > DEFAULT_SUBSCRIPTIONS {
        object_count
    } else {
        DEFAULT_SUBSCRIPTIONS
    }
}

/// Bytes of `subscriber_context` (and of `destination_information`) a
/// [`SubscriptionRegistry`] keeps per entry when its capacity is left to default.
pub const DEFAULT_BLOB: usize = 32;

/// How many sessions may have notifications suspended at once.
///
/// `DisableNotifications` (`3.3`) is rare — AES70 Explorer never calls it — so this is a
/// small side table rather than a per-session record.
pub const MAX_SUSPENDED_SESSIONS: usize = 16;

// Covers the reference embeddings' default connection limits.
const SESSION_COUNT_SLOTS: usize = 16;

/// One subscriber the fan-out must deliver to.
///
/// Borrows the registry for the duration of the
/// [`for_each_subscriber`](SubscriptionTable::for_each_subscriber) callback.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Delivery<'a> {
    /// The control session that subscribed, and therefore the destination.
    pub session: SessionId,
    /// Which generation the subscription was made with; picks the notification PDU type.
    pub generation: SubscriptionGeneration,
    /// EV1's subscriber method: the controller-side object and callback to address.
    /// `None` for EV2.
    pub subscriber: Option<OcaMethod>,
    /// EV1's opaque context, echoed verbatim in the notification. Empty for EV2.
    pub context: &'a [u8],
    /// The delivery mode the subscription asked for.
    pub delivery_mode: OcaNotificationDeliveryMode,
}

/// The runtime-side view of a subscription store.
///
/// [`SubscriptionStore`] is what the `OcaSubscriptionManager` object writes through; this
/// is what the device runtime reads back. Splitting them keeps `oca-classes` unaware of
/// sessions being swept and of notifications being fanned out.
pub trait SubscriptionTable: SubscriptionStore {
    /// Drops every subscription held by `session` and clears any notification suspension
    /// it set. Returns how many subscriptions were dropped.
    ///
    /// Idempotent, and safe for a session that held nothing.
    fn release_session(&self, session: SessionId) -> usize;

    /// Whether notifications are currently being delivered to `session`.
    ///
    /// `false` between `DisableNotifications` (`3.3`) and `ReEnableNotifications` (`3.4`).
    fn notifications_enabled(&self, session: SessionId) -> bool;

    /// Calls `deliver` once for every subscription that matches this event.
    ///
    /// `property` is `Some` only for `PropertyChanged`, where it is the property id parsed
    /// out of the front of the payload; it is what makes a narrow
    /// `AddPropertyChangeSubscription` fire for one property and stay silent for the rest.
    /// Suspended sessions are skipped.
    ///
    /// The callback must not mutate the registry.
    fn for_each_subscriber(
        &self,
        emitter: ONo,
        event: EventId,
        property: Option<PropertyId>,
        deliver: &mut dyn FnMut(Delivery<'_>),
    );

    /// How many subscriptions are currently held, across every session.
    fn subscription_count(&self) -> usize;
}

/// Inline byte storage for a copied blob.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Bytes<const N: usize> {
    data: [u8; N],
    len: u16,
}

impl<const N: usize> Bytes<N> {
    /// Copies `src`, or `None` if it does not fit.
    fn copy_from(src: &[u8]) -> Option<Bytes<N>> {
        if src.len() > N {
            return None;
        }
        let len = u16::try_from(src.len()).ok()?;
        let mut data = [0u8; N];
        data[..src.len()].copy_from_slice(src);
        Some(Bytes { data, len })
    }

    fn as_slice(&self) -> &[u8] {
        let len = usize::from(self.len).min(N);
        &self.data[..len]
    }
}

impl<const N: usize> fmt::Debug for Bytes<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes", self.len)
    }
}

/// What a subscription observes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    /// One event on one object — the shape AES70 Explorer always uses, with
    /// `event = PropertyChanged (1.1)`.
    Event { emitter: ONo, event: EventId },
    /// One property of one object, via `AddPropertyChangeSubscription(2)`.
    Property { emitter: ONo, property: PropertyId },
}

impl Target {
    fn emitter(self) -> ONo {
        match self {
            Self::Event { emitter, .. } | Self::Property { emitter, .. } => emitter,
        }
    }
}

/// One recorded subscription.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Entry<const BLOB: usize> {
    session: SessionId,
    target: Target,
    generation: SubscriptionGeneration,
    subscriber: Option<OcaMethod>,
    delivery_mode: OcaNotificationDeliveryMode,
    context: Bytes<BLOB>,
    destination: Bytes<BLOB>,
}

impl<const BLOB: usize> Entry<BLOB> {
    /// Identity for add-is-idempotent and for removal: the session, what is observed, and
    /// — for EV1, whose signature carries one — the subscriber method.
    fn same_subscription(
        &self,
        session: SessionId,
        target: Target,
        subscriber: Option<OcaMethod>,
    ) -> bool {
        self.session == session
            && self.target == target
            && (subscriber.is_none() || self.subscriber == subscriber)
    }

    fn delivery(&self) -> Delivery<'_> {
        Delivery {
            session: self.session,
            generation: self.generation,
            subscriber: self.subscriber,
            context: self.context.as_slice(),
            delivery_mode: self.delivery_mode,
        }
    }
}

const NONE: usize = usize::MAX;

#[derive(Clone, Copy)]
struct Slot<const BLOB: usize> {
    entry: Option<Entry<BLOB>>,
    // The slot array doubles as the bucket-head array and the free-slot heap.
    // These fields belong to their index, independently of any entry in that slot.
    head: usize,
    free: usize,
    next: usize,
}

impl<const BLOB: usize> Slot<BLOB> {
    const EMPTY: Self = Self {
        entry: None,
        head: NONE,
        free: NONE,
        next: NONE,
    };
}

enum Slots<const SUBS: usize, const BLOB: usize> {
    Inline([Slot<BLOB>; SUBS]),
    #[cfg(feature = "alloc")]
    Heap(Box<[Slot<BLOB>]>),
}

impl<const SUBS: usize, const BLOB: usize> Slots<SUBS, BLOB> {
    fn as_slice(&self) -> &[Slot<BLOB>] {
        match self {
            Self::Inline(slots) => slots,
            #[cfg(feature = "alloc")]
            Self::Heap(slots) => slots,
        }
    }

    fn as_mut_slice(&mut self) -> &mut [Slot<BLOB>] {
        match self {
            Self::Inline(slots) => slots,
            #[cfg(feature = "alloc")]
            Self::Heap(slots) => slots,
        }
    }
}

struct Table<const SUBS: usize, const BLOB: usize> {
    slots: Slots<SUBS, BLOB>,
    len: usize,
    used: usize,
    free_len: usize,
    suspended: [SessionId; MAX_SUSPENDED_SESSIONS],
    suspended_len: usize,
    session_limit: usize,
    // A session outside this array counts its entries on demand. A zero count
    // frees the record for reuse.
    session_counts: [(SessionId, usize); SESSION_COUNT_SLOTS],
}

impl<const SUBS: usize, const BLOB: usize> Table<SUBS, BLOB> {
    const fn new(slots: Slots<SUBS, BLOB>, session_limit: usize) -> Self {
        Self {
            slots,
            len: 0,
            used: 0,
            free_len: 0,
            suspended: [SessionId::LOCAL; MAX_SUSPENDED_SESSIONS],
            suspended_len: 0,
            session_limit,
            session_counts: [(SessionId::LOCAL, 0); SESSION_COUNT_SLOTS],
        }
    }

    fn session_count_slot(&self, session: SessionId) -> Option<usize> {
        self.session_counts
            .iter()
            .position(|&(id, count)| id == session && count != 0)
    }

    fn scan_count(&self, session: SessionId) -> usize {
        self.slots.as_slice()[..self.used]
            .iter()
            .filter(|slot| {
                slot.entry
                    .as_ref()
                    .is_some_and(|entry| entry.session == session)
            })
            .count()
    }

    fn count_for(&self, session: SessionId) -> usize {
        self.session_count_slot(session).map_or_else(
            || self.scan_count(session),
            |index| self.session_counts[index].1,
        )
    }

    fn bucket(&self, emitter: ONo) -> Option<usize> {
        (emitter.get() as usize).checked_rem(self.slots.as_slice().len())
    }

    fn chain(&self, bucket: usize) -> impl Iterator<Item = usize> + '_ {
        let slots = self.slots.as_slice();
        core::iter::successors(Some(slots[bucket].head), |&index| {
            slots.get(index).map(|slot| slot.next)
        })
        .take_while(|&index| index != NONE)
    }

    fn find(
        &self,
        bucket: usize,
        session: SessionId,
        target: Target,
        subscriber: Option<OcaMethod>,
    ) -> Option<usize> {
        self.chain(bucket).find(|&index| {
            self.slots.as_slice()[index]
                .entry
                .as_ref()
                .is_some_and(|entry| entry.same_subscription(session, target, subscriber))
        })
    }

    fn insert(&mut self, entry: Entry<BLOB>) -> Result<(), OcaStatus> {
        let bucket = self
            .bucket(entry.target.emitter())
            .ok_or(OcaStatus::BufferOverflow)?;
        if let Some(index) = self.find(bucket, entry.session, entry.target, entry.subscriber) {
            self.slots.as_mut_slice()[index].entry = Some(entry);
            return Ok(());
        }
        let capacity = self.slots.as_slice().len();
        if self.len == capacity {
            return Err(OcaStatus::BufferOverflow);
        }
        if self.session_limit < capacity {
            let tracked = self.session_count_slot(entry.session);
            let count = tracked.map_or_else(
                || self.scan_count(entry.session),
                |index| self.session_counts[index].1,
            );
            if count >= self.session_limit {
                return Err(OcaStatus::BufferOverflow);
            }
            if let Some(index) = tracked.or_else(|| {
                self.session_counts
                    .iter()
                    .position(|&(_, count)| count == 0)
            }) {
                self.session_counts[index] = (entry.session, count + 1);
            }
        }
        let index = self.take_free_slot();
        let predecessor = self.chain(bucket).take_while(|&slot| slot < index).last();
        let slots = self.slots.as_mut_slice();
        let link = match predecessor {
            Some(prev) => &mut slots[prev].next,
            None => &mut slots[bucket].head,
        };
        let next = core::mem::replace(link, index);
        slots[index].next = next;
        slots[index].entry = Some(entry);
        self.len += 1;
        Ok(())
    }

    fn remove(
        &mut self,
        session: SessionId,
        target: Target,
        subscriber: Option<OcaMethod>,
    ) -> bool {
        let Some(bucket) = self.bucket(target.emitter()) else {
            return false;
        };
        let Some(index) = self.find(bucket, session, target, subscriber) else {
            return false;
        };
        self.remove_at(bucket, index, session);
        true
    }

    fn remove_at(&mut self, bucket: usize, index: usize, session: SessionId) {
        let predecessor = self.chain(bucket).take_while(|&slot| slot < index).last();
        let slots = self.slots.as_mut_slice();
        let next = slots[index].next;
        match predecessor {
            Some(prev) => slots[prev].next = next,
            None => slots[bucket].head = next,
        }
        slots[index].entry = None;
        if let Some(index) = self.session_count_slot(session) {
            self.session_counts[index].1 -= 1;
        }
        self.len -= 1;
        if self.len == 0 {
            self.used = 0;
            self.free_len = 0;
        } else {
            self.recycle_slot(index);
        }
    }

    // Only previously occupied holes enter the min-heap. Taking a fresh slot
    // needs no search, and reusing the smallest hole preserves delivery order
    // and which entry a wildcard Remove matches.
    fn take_free_slot(&mut self) -> usize {
        if self.free_len == 0 {
            let index = self.used;
            self.used += 1;
            return index;
        }
        let slots = self.slots.as_mut_slice();
        let index = slots[0].free;
        self.free_len -= 1;
        let last = slots[self.free_len].free;
        let mut position = 0;
        loop {
            let left = 2 * position + 1;
            if left >= self.free_len {
                break;
            }
            let right = left + 1;
            let child = if right < self.free_len && slots[right].free < slots[left].free {
                right
            } else {
                left
            };
            if slots[child].free >= last {
                break;
            }
            slots[position].free = slots[child].free;
            position = child;
        }
        slots[position].free = last;
        index
    }

    fn recycle_slot(&mut self, index: usize) {
        let slots = self.slots.as_mut_slice();
        let mut position = self.free_len;
        self.free_len += 1;
        while position > 0 {
            let parent = (position - 1) / 2;
            if slots[parent].free <= index {
                break;
            }
            slots[position].free = slots[parent].free;
            position = parent;
        }
        slots[position].free = index;
    }

    fn is_suspended(&self, session: SessionId) -> bool {
        self.suspended[..self.suspended_len].contains(&session)
    }

    fn set_suspended(&mut self, session: SessionId, suspended: bool) -> Result<(), OcaStatus> {
        let position = self.suspended[..self.suspended_len]
            .iter()
            .position(|held| *held == session);
        match (suspended, position) {
            (true, Some(_)) | (false, None) => Ok(()),
            (true, None) => {
                if self.suspended_len == MAX_SUSPENDED_SESSIONS {
                    return Err(OcaStatus::BufferOverflow);
                }
                self.suspended[self.suspended_len] = session;
                self.suspended_len += 1;
                Ok(())
            }
            (false, Some(index)) => {
                self.suspended[index] = self.suspended[self.suspended_len - 1];
                self.suspended_len -= 1;
                Ok(())
            }
        }
    }
}

/// A fixed-capacity, allocation-free subscription registry.
///
/// `SUBS` is the total number of subscriptions the device will hold and `BLOB` the bytes
/// of `subscriber_context` kept per entry. Both default to
/// [`DEFAULT_SUBSCRIPTIONS`] / [`DEFAULT_BLOB`], which is roughly 4 KiB of inline state —
/// size them down for a microcontroller and up for a device with many observable objects.
///
/// ```
/// use oca_device::{SubscriptionRegistry, SubscriptionTable};
/// use oca_core::SessionId;
///
/// let registry: SubscriptionRegistry = SubscriptionRegistry::new();
/// assert_eq!(registry.subscription_count(), 0);
/// assert!(registry.notifications_enabled(SessionId::new(1)));
/// ```
pub struct SubscriptionRegistry<
    const SUBS: usize = DEFAULT_SUBSCRIPTIONS,
    const BLOB: usize = DEFAULT_BLOB,
> {
    inner: RefCell<Table<SUBS, BLOB>>,
    capacity: usize,
}

impl<const SUBS: usize, const BLOB: usize> SubscriptionRegistry<SUBS, BLOB> {
    /// An empty registry whose per-session limit is its whole capacity.
    #[must_use]
    pub const fn new() -> SubscriptionRegistry<SUBS, BLOB> {
        SubscriptionRegistry::with_session_limit(SUBS)
    }

    /// An empty registry that refuses a session more than `limit` subscriptions.
    ///
    /// The global capacity already makes memory exhaustion impossible; this is what stops
    /// one hostile connection from *filling* the table and starving well-behaved ones. A
    /// session at its limit gets [`OcaStatus::BufferOverflow`] and keeps what it has.
    #[must_use]
    pub const fn with_session_limit(limit: usize) -> SubscriptionRegistry<SUBS, BLOB> {
        SubscriptionRegistry {
            inner: RefCell::new(Table::new(Slots::Inline([Slot::EMPTY; SUBS]), limit)),
            capacity: SUBS,
        }
    }

    /// Total number of subscriptions this registry can hold.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Largest `subscriber_context` this registry will accept, in bytes.
    #[must_use]
    pub const fn blob_capacity(&self) -> usize {
        BLOB
    }

    /// Returns `true` if no subscriptions are held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.subscription_count() == 0
    }

    /// How many subscriptions `session` holds.
    #[must_use]
    pub fn count_for(&self, session: SessionId) -> usize {
        match self.inner.try_borrow() {
            Ok(table) => table.count_for(session),
            Err(_) => 0,
        }
    }

    /// `blobs` is `(subscriber_context, destination_information)`, both borrowing the
    /// command's parameter bytes.
    fn add(
        &self,
        session: SessionId,
        target: Target,
        generation: SubscriptionGeneration,
        subscriber: Option<OcaMethod>,
        delivery_mode: Option<OcaNotificationDeliveryMode>,
        blobs: (&[u8], &[u8]),
    ) -> Result<(), OcaStatus> {
        let (context, destination) = blobs;
        let entry = Entry {
            session,
            target,
            generation,
            subscriber,
            delivery_mode: delivery_mode.unwrap_or(OcaNotificationDeliveryMode::Normal),
            // The blobs borrow the command's parameter bytes, which the next command
            // overwrites. Copy now or lose them.
            context: Bytes::copy_from(context).ok_or(OcaStatus::ParameterOutOfRange)?,
            destination: Bytes::copy_from(destination).ok_or(OcaStatus::ParameterOutOfRange)?,
        };
        self.inner
            .try_borrow_mut()
            .map_err(|_| OcaStatus::DeviceError)?
            .insert(entry)
    }

    fn remove(
        &self,
        session: SessionId,
        target: Target,
        subscriber: Option<OcaMethod>,
    ) -> Result<(), OcaStatus> {
        // A removal that matches nothing answers `Ok`. AES70 leaves the status undefined
        // and the trait docs bless either choice; a controller that unsubscribes
        // defensively on teardown is far more common than one that would act on the
        // distinction.
        self.inner
            .try_borrow_mut()
            .map_err(|_| OcaStatus::DeviceError)?
            .remove(session, target, subscriber);
        Ok(())
    }
}

#[cfg(feature = "alloc")]
impl SubscriptionRegistry {
    /// Reserves a fixed table with room for at least `capacity` subscriptions.
    ///
    /// Small Devices use the standard inline table. A larger table allocates
    /// once here, and shares the same admission and dispatch paths.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        if capacity <= DEFAULT_SUBSCRIPTIONS {
            return Self::new();
        }
        Self::with_heap_limits(capacity, capacity)
    }

    /// Reserves one subscription per object for each of two Controllers.
    #[must_use]
    pub fn for_tree(object_count: usize) -> Self {
        let limit = tree_subscription_limit(object_count);
        Self::with_heap_limits(2 * limit, limit)
    }

    fn with_heap_limits(capacity: usize, limit: usize) -> Self {
        Self {
            inner: RefCell::new(Table::new(
                Slots::Heap(vec![Slot::EMPTY; capacity].into_boxed_slice()),
                limit,
            )),
            capacity,
        }
    }
}

impl<const SUBS: usize, const BLOB: usize> Default for SubscriptionRegistry<SUBS, BLOB> {
    fn default() -> Self {
        SubscriptionRegistry::new()
    }
}

impl<const SUBS: usize, const BLOB: usize> fmt::Debug for SubscriptionRegistry<SUBS, BLOB> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionRegistry")
            .field("subscriptions", &self.subscription_count())
            .field("capacity", &self.capacity())
            .field("blob_capacity", &BLOB)
            .finish()
    }
}

impl<const SUBS: usize, const BLOB: usize> SubscriptionStore for SubscriptionRegistry<SUBS, BLOB> {
    fn add_event_subscription(
        &self,
        session: SessionId,
        request: &EventSubscription<'_>,
    ) -> Result<(), OcaStatus> {
        self.add(
            session,
            Target::Event {
                emitter: ONo::new(request.event.emitter_o_no),
                event: request.event.event_id,
            },
            request.generation,
            request.subscriber,
            request.delivery_mode,
            (
                request.subscriber_context.as_bytes(),
                request.destination_information.as_bytes(),
            ),
        )
    }

    fn remove_event_subscription(
        &self,
        session: SessionId,
        request: &EventSubscription<'_>,
    ) -> Result<(), OcaStatus> {
        self.remove(
            session,
            Target::Event {
                emitter: ONo::new(request.event.emitter_o_no),
                event: request.event.event_id,
            },
            request.subscriber,
        )
    }

    fn add_property_subscription(
        &self,
        session: SessionId,
        request: &PropertySubscription<'_>,
    ) -> Result<(), OcaStatus> {
        self.add(
            session,
            Target::Property {
                emitter: request.emitter,
                property: request.property,
            },
            request.generation,
            request.subscriber,
            request.delivery_mode,
            (
                request.subscriber_context.as_bytes(),
                request.destination_information.as_bytes(),
            ),
        )
    }

    fn remove_property_subscription(
        &self,
        session: SessionId,
        request: &PropertySubscription<'_>,
    ) -> Result<(), OcaStatus> {
        self.remove(
            session,
            Target::Property {
                emitter: request.emitter,
                property: request.property,
            },
            request.subscriber,
        )
    }

    fn set_notifications_enabled(
        &self,
        session: SessionId,
        enabled: bool,
    ) -> Result<(), OcaStatus> {
        self.inner
            .try_borrow_mut()
            .map_err(|_| OcaStatus::DeviceError)?
            .set_suspended(session, !enabled)
    }

    fn max_subscriber_context_length(&self) -> u16 {
        u16::try_from(BLOB).unwrap_or(u16::MAX)
    }
}

impl<const SUBS: usize, const BLOB: usize> SubscriptionTable for SubscriptionRegistry<SUBS, BLOB> {
    fn release_session(&self, session: SessionId) -> usize {
        let Ok(mut table) = self.inner.try_borrow_mut() else {
            return 0;
        };
        let mut dropped = 0;
        for index in 0..table.used {
            let entry = table.slots.as_slice()[index].entry.as_ref();
            if let Some(entry) = entry.filter(|entry| entry.session == session) {
                let bucket = table.bucket(entry.target.emitter()).unwrap_or_default();
                table.remove_at(bucket, index, session);
                dropped += 1;
            }
        }
        let _ = table.set_suspended(session, false);
        dropped
    }

    fn notifications_enabled(&self, session: SessionId) -> bool {
        match self.inner.try_borrow() {
            Ok(table) => !table.is_suspended(session),
            // A borrow can only fail from inside a callback that is already reading the
            // table, and that read has already applied the suspension filter.
            Err(_) => true,
        }
    }

    fn for_each_subscriber(
        &self,
        emitter: ONo,
        event: EventId,
        property: Option<PropertyId>,
        deliver: &mut dyn FnMut(Delivery<'_>),
    ) {
        let Ok(table) = self.inner.try_borrow() else {
            return;
        };
        let Some(bucket) = table.bucket(emitter) else {
            return;
        };
        for index in table.chain(bucket) {
            let Some(entry) = &table.slots.as_slice()[index].entry else {
                continue;
            };
            let matches = match entry.target {
                Target::Event {
                    emitter: e,
                    event: ev,
                } => e == emitter && ev == event,
                Target::Property {
                    emitter: e,
                    property: p,
                } => e == emitter && property == Some(p),
            };
            if matches && !table.is_suspended(entry.session) {
                deliver(entry.delivery());
            }
        }
    }

    fn subscription_count(&self) -> usize {
        match self.inner.try_borrow() {
            Ok(table) => table.len,
            Err(_) => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oca_codec::{OcaBlob, OcaEvent};

    const A: SessionId = SessionId::new(1);
    const B: SessionId = SessionId::new(2);
    const SWITCH: ONo = ONo::new(4096);
    const PROPERTY_CHANGED: EventId = EventId::new(1, 1);

    fn event_request<'a>(
        emitter: ONo,
        generation: SubscriptionGeneration,
        context: &'a [u8],
    ) -> EventSubscription<'a> {
        EventSubscription {
            generation,
            event: OcaEvent {
                emitter_o_no: emitter.get(),
                event_id: PROPERTY_CHANGED,
            },
            subscriber: match generation {
                SubscriptionGeneration::Classic => Some(OcaMethod {
                    o_no: 1055,
                    method_id: oca_types::MethodId::new(1, 1),
                }),
                SubscriptionGeneration::Ev2 => None,
            },
            subscriber_context: OcaBlob(context),
            delivery_mode: Some(OcaNotificationDeliveryMode::Normal),
            destination_information: OcaBlob(&[]),
        }
    }

    fn targets(registry: &dyn SubscriptionTable, emitter: ONo) -> usize {
        let mut hits = 0;
        registry.for_each_subscriber(emitter, PROPERTY_CHANGED, None, &mut |_| hits += 1);
        hits
    }

    #[test]
    fn colliding_emitters_and_reused_slots_keep_delivery_and_wildcard_order() {
        let registry: SubscriptionRegistry<4> = SubscriptionRegistry::new();
        let other = ONo::new(SWITCH.get() + 4);
        let make = |emitter, context: &'static [u8], subscriber| {
            let mut request = event_request(emitter, SubscriptionGeneration::Classic, context);
            request.subscriber.as_mut().unwrap().o_no = subscriber;
            request
        };
        let first = make(SWITCH, b"first", 6000);
        let collision = make(other, b"different emitter", 6001);
        let last = make(SWITCH, b"last", 6002);
        registry.add_event_subscription(A, &first).unwrap();
        registry.add_event_subscription(A, &collision).unwrap();
        registry.add_event_subscription(A, &last).unwrap();
        registry.remove_event_subscription(A, &first).unwrap();
        registry.remove_event_subscription(A, &collision).unwrap();
        let fresh = make(SWITCH, b"fresh", 6003);
        registry.add_event_subscription(A, &fresh).unwrap();

        let mut order = [0; 2];
        let mut next = 0;
        registry.for_each_subscriber(SWITCH, PROPERTY_CHANGED, None, &mut |delivery| {
            order[next] = delivery.subscriber.unwrap().o_no;
            next += 1;
        });
        assert_eq!(order, [6003, 6002]);

        let wildcard = event_request(SWITCH, SubscriptionGeneration::Ev2, &[]);
        registry.remove_event_subscription(A, &wildcard).unwrap();
        let mut remaining = None;
        registry.for_each_subscriber(SWITCH, PROPERTY_CHANGED, None, &mut |delivery| {
            remaining = delivery.subscriber.map(|subscriber| subscriber.o_no);
        });
        assert_eq!(remaining, Some(6002));
        assert_eq!(targets(&registry, other), 0);
    }

    #[test]
    fn ev2_add_is_idempotent_and_removable() {
        let registry: SubscriptionRegistry = SubscriptionRegistry::new();
        let request = event_request(SWITCH, SubscriptionGeneration::Ev2, &[]);
        registry.add_event_subscription(A, &request).unwrap();
        registry.add_event_subscription(A, &request).unwrap();
        assert_eq!(registry.subscription_count(), 1);
        assert_eq!(targets(&registry, SWITCH), 1);
        assert_eq!(targets(&registry, ONo::new(100)), 0);

        registry.remove_event_subscription(A, &request).unwrap();
        assert_eq!(registry.subscription_count(), 0);
        // Removing something that was never there is not an error.
        registry.remove_event_subscription(A, &request).unwrap();
        assert!(registry.is_empty());
    }

    #[test]
    fn the_ev1_context_blob_is_copied_not_borrowed() {
        let registry: SubscriptionRegistry = SubscriptionRegistry::new();
        let mut buffer = [0xAAu8; 4];
        registry
            .add_event_subscription(
                A,
                &event_request(SWITCH, SubscriptionGeneration::Classic, &buffer),
            )
            .unwrap();
        // Simulate the frame buffer being reused by the next command.
        buffer = [0x00; 4];
        assert_eq!(buffer, [0, 0, 0, 0]);

        let mut seen: Option<[u8; 4]> = None;
        registry.for_each_subscriber(SWITCH, PROPERTY_CHANGED, None, &mut |delivery| {
            assert_eq!(delivery.generation, SubscriptionGeneration::Classic);
            assert!(delivery.subscriber.is_some());
            seen = delivery.context.try_into().ok();
        });
        assert_eq!(seen, Some([0xAA; 4]));
    }

    #[test]
    fn an_oversized_context_is_refused_at_the_advertised_limit() {
        let registry: SubscriptionRegistry<8, 4> = SubscriptionRegistry::new();
        assert_eq!(registry.max_subscriber_context_length(), 4);
        assert_eq!(
            registry.add_event_subscription(
                A,
                &event_request(SWITCH, SubscriptionGeneration::Classic, &[0; 5])
            ),
            Err(OcaStatus::ParameterOutOfRange)
        );
        assert!(registry.is_empty());
    }

    #[test]
    fn a_property_subscription_fires_only_for_its_property() {
        let registry: SubscriptionRegistry = SubscriptionRegistry::new();
        let position = PropertyId::new(4, 1);
        registry
            .add_property_subscription(
                A,
                &PropertySubscription {
                    generation: SubscriptionGeneration::Ev2,
                    emitter: SWITCH,
                    property: position,
                    subscriber: None,
                    subscriber_context: OcaBlob(&[]),
                    delivery_mode: Some(OcaNotificationDeliveryMode::Normal),
                    destination_information: OcaBlob(&[]),
                },
            )
            .unwrap();

        let mut hits = 0;
        registry.for_each_subscriber(SWITCH, PROPERTY_CHANGED, Some(position), &mut |_| hits += 1);
        assert_eq!(hits, 1);
        registry.for_each_subscriber(
            SWITCH,
            PROPERTY_CHANGED,
            Some(PropertyId::new(4, 2)),
            &mut |_| hits += 1,
        );
        assert_eq!(hits, 1);
        // A bare event with no property id never matches a narrow subscription.
        registry.for_each_subscriber(SWITCH, PROPERTY_CHANGED, None, &mut |_| hits += 1);
        assert_eq!(hits, 1);
    }

    #[test]
    fn a_full_table_reports_buffer_overflow_and_evicts_nothing() {
        let registry: SubscriptionRegistry<2, 4> = SubscriptionRegistry::new();
        registry
            .add_event_subscription(
                A,
                &event_request(ONo::new(4096), SubscriptionGeneration::Ev2, &[]),
            )
            .unwrap();
        registry
            .add_event_subscription(
                B,
                &event_request(ONo::new(4097), SubscriptionGeneration::Ev2, &[]),
            )
            .unwrap();
        assert_eq!(
            registry.add_event_subscription(
                A,
                &event_request(ONo::new(4098), SubscriptionGeneration::Ev2, &[])
            ),
            Err(OcaStatus::BufferOverflow)
        );
        assert_eq!(registry.subscription_count(), 2);
        assert_eq!(registry.count_for(A), 1);
        assert_eq!(registry.count_for(B), 1);
    }

    #[test]
    fn a_per_session_limit_stops_one_session_starving_another() {
        let registry: SubscriptionRegistry<8, 4> = SubscriptionRegistry::with_session_limit(1);
        registry
            .add_event_subscription(
                A,
                &event_request(ONo::new(4096), SubscriptionGeneration::Ev2, &[]),
            )
            .unwrap();
        assert_eq!(
            registry.add_event_subscription(
                A,
                &event_request(ONo::new(4097), SubscriptionGeneration::Ev2, &[])
            ),
            Err(OcaStatus::BufferOverflow)
        );
        // B is unaffected.
        registry
            .add_event_subscription(
                B,
                &event_request(ONo::new(4097), SubscriptionGeneration::Ev2, &[]),
            )
            .unwrap();
        assert_eq!(registry.subscription_count(), 2);
    }

    #[test]
    fn quota_survives_slot_reuse_and_session_release() {
        let registry: SubscriptionRegistry<64, 4> = SubscriptionRegistry::with_session_limit(2);
        let first = event_request(ONo::new(4096), SubscriptionGeneration::Ev2, &[]);
        let second = event_request(ONo::new(4097), SubscriptionGeneration::Ev2, &[]);
        let third = event_request(ONo::new(4098), SubscriptionGeneration::Ev2, &[]);
        for id in 1..=17 {
            registry
                .add_event_subscription(SessionId::new(id), &first)
                .unwrap();
        }
        let session = SessionId::new(17);
        registry.add_event_subscription(session, &second).unwrap();
        assert_eq!(registry.release_session(SessionId::new(1)), 1);
        registry.remove_event_subscription(session, &first).unwrap();
        registry.add_event_subscription(session, &third).unwrap();
        registry.add_event_subscription(session, &third).unwrap();
        assert_eq!(
            registry.add_event_subscription(session, &first),
            Err(OcaStatus::BufferOverflow)
        );
        assert_eq!(registry.release_session(session), 2);
        registry.add_event_subscription(session, &first).unwrap();
        assert_eq!(registry.count_for(session), 1);
    }

    #[test]
    fn disabling_notifications_suspends_delivery_without_dropping_subscriptions() {
        let registry: SubscriptionRegistry = SubscriptionRegistry::new();
        registry
            .add_event_subscription(A, &event_request(SWITCH, SubscriptionGeneration::Ev2, &[]))
            .unwrap();
        assert_eq!(targets(&registry, SWITCH), 1);

        registry.set_notifications_enabled(A, false).unwrap();
        assert!(!registry.notifications_enabled(A));
        assert!(registry.notifications_enabled(B));
        assert_eq!(targets(&registry, SWITCH), 0);
        assert_eq!(registry.subscription_count(), 1);

        registry.set_notifications_enabled(A, true).unwrap();
        assert_eq!(targets(&registry, SWITCH), 1);
        // Redundant in both directions.
        registry.set_notifications_enabled(A, true).unwrap();
        assert!(registry.notifications_enabled(A));
    }

    #[test]
    fn releasing_a_session_drops_its_subscriptions_and_its_suspension() {
        let registry: SubscriptionRegistry = SubscriptionRegistry::new();
        registry
            .add_event_subscription(A, &event_request(SWITCH, SubscriptionGeneration::Ev2, &[]))
            .unwrap();
        registry
            .add_event_subscription(B, &event_request(SWITCH, SubscriptionGeneration::Ev2, &[]))
            .unwrap();
        registry.set_notifications_enabled(A, false).unwrap();

        assert_eq!(registry.release_session(A), 1);
        assert!(registry.notifications_enabled(A));
        assert_eq!(registry.subscription_count(), 1);
        assert_eq!(targets(&registry, SWITCH), 1);
        // Idempotent.
        assert_eq!(registry.release_session(A), 0);
    }

    #[test]
    fn too_many_suspended_sessions_is_reported_not_ignored() {
        let registry: SubscriptionRegistry<4, 4> = SubscriptionRegistry::new();
        for id in 1..=MAX_SUSPENDED_SESSIONS {
            registry
                .set_notifications_enabled(SessionId::new(id as u32), false)
                .unwrap();
        }
        assert_eq!(
            registry.set_notifications_enabled(SessionId::new(99), false),
            Err(OcaStatus::BufferOverflow)
        );
    }
}
