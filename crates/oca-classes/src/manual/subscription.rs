//! `OcaSubscriptionManager`'s hand-written bodies, and the [`SubscriptionStore`] seam.
//!
//! # Why this is not generated
//!
//! Every other method in this crate is either "read a field" or "write a field and raise
//! `PropertyChanged`". None of these are. They decode a five- or three-parameter request,
//! normalise two protocol generations onto one shape, and hand the result to a registry
//! that lives in another crate. That is behaviour, not marshalling, so it is written once,
//! by hand, and the generator only emits the `match` arms that call in here.
//!
//! # Both generations, always
//!
//! AES70-1 §9.2.3 defines EV1 (`AddSubscription`, `RemoveSubscription`,
//! `AddPropertyChangeSubscription`, `RemovePropertyChangeSubscription`) and AES70-1 §9.2.4
//! defines EV2 (`…2`, method indices `3.8`–`3.11`). AES70.js's conformance suite probes
//! EV2 first and **falls back to** EV1 when it answers anything other than `Ok`, so a
//! device that implements only one of them still passes half the suite and then fails
//! notification delivery in a way that looks like a transport bug. Both are implemented,
//! and both funnel into the same two store calls.
//!
//! The generations differ in exactly two ways, and [`EventSubscription`] and
//! [`PropertySubscription`] carry both as `Option`s rather than duplicating the trait:
//!
//! | | EV1 | EV2 |
//! |---|---|---|
//! | `subscriber` | an `OcaMethod` the device is told to invoke | absent — the notification goes back on the control session |
//! | `subscriber_context` | an `OcaBlob` echoed in every notification | absent |
//! | delivery mode on *removal* | absent | present |
//!
//! # Where the registry is
//!
//! In `oca-device`, per ADR-0004: a subscription is bound to the control session it
//! arrived on and dies with it, and sessions are the runtime's vocabulary. This crate owns
//! the *object* at ONo 4 and the wire format of its methods; the runtime owns the table.

use oca_codec::{Decode, Encode, OcaBlob, OcaEvent, OcaMethod, Reader, Writer};
use oca_core::{Invoked, MethodError, MethodResult, SessionId};
use oca_types::{ONo, OcaStatus, PropertyId};

use crate::generated::objects::OcaSubscriptionManager;

/// Which of AES70's two subscription generations a request arrived on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SubscriptionGeneration {
    /// `AddSubscription` / `RemoveSubscription` / `AddPropertyChangeSubscription` /
    /// `RemovePropertyChangeSubscription` — AES70-1 §9.2.3. Carries a subscriber method
    /// and a subscriber context.
    Classic,
    /// `AddSubscription2` and friends — AES70-1 §9.2.4. Notifications go back on the
    /// control session, so there is no subscriber method.
    Ev2,
}

impl SubscriptionGeneration {
    /// Returns `true` for [`SubscriptionGeneration::Ev2`].
    #[must_use]
    pub const fn is_ev2(self) -> bool {
        matches!(self, SubscriptionGeneration::Ev2)
    }
}

/// A request to start or stop observing an event.
///
/// Produced by this module from either generation's parameter block and passed to
/// [`SubscriptionStore`] by reference. The two blobs **borrow the command's parameter
/// bytes**, so a store that wants to keep them must copy them before returning.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct EventSubscription<'a> {
    /// Which generation the request arrived on.
    pub generation: SubscriptionGeneration,
    /// The event being observed: emitter object number plus `EventID`.
    pub event: OcaEvent,
    /// EV1's subscriber method. `None` for EV2, where the control session is the
    /// destination.
    pub subscriber: Option<OcaMethod>,
    /// EV1's opaque context, echoed back in every notification. Empty for EV2.
    pub subscriber_context: OcaBlob<'a>,
    /// Requested delivery mode. `None` only for EV1 `RemoveSubscription`, whose signature
    /// omits it.
    pub delivery_mode: Option<oca_types::OcaNotificationDeliveryMode>,
    /// Transport-specific destination. Empty in every OCP.1 exchange observed so far.
    pub destination_information: OcaBlob<'a>,
}

/// A request to start or stop observing one property of one object.
///
/// The narrow counterpart of [`EventSubscription`]: instead of `PropertyChanged` on the
/// whole object, the controller names a single [`PropertyId`]. Same borrowing rules.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PropertySubscription<'a> {
    /// Which generation the request arrived on.
    pub generation: SubscriptionGeneration,
    /// The object whose property is being observed.
    pub emitter: ONo,
    /// The property being observed.
    pub property: PropertyId,
    /// EV1's subscriber method. `None` for EV2.
    pub subscriber: Option<OcaMethod>,
    /// EV1's opaque context. Empty for EV2.
    pub subscriber_context: OcaBlob<'a>,
    /// Requested delivery mode. `None` only for EV1
    /// `RemovePropertyChangeSubscription`.
    pub delivery_mode: Option<oca_types::OcaNotificationDeliveryMode>,
    /// Transport-specific destination.
    pub destination_information: OcaBlob<'a>,
}

/// The registry `OcaSubscriptionManager` writes into — implemented in `oca-device`.
///
/// # The `&self` contract
///
/// Every method takes `&self`, so an implementor **must** use interior mutability
/// (`RefCell`, `Cell`, an atomic, or a lock). That is not an accident and it is not
/// negotiable:
///
/// * The manager object is moved into `ObjectTree`'s object array at construction and is
///   mutably borrowed for the duration of a dispatch. If the store were reached through
///   `&mut self`, the runtime would have to give up its own handle on the registry for as
///   long as the tree exists — and the notification fan-out, which runs *outside*
///   dispatch, needs to read that registry on every emitted event.
/// * Sharing a `&'a dyn SubscriptionStore` between the manager and the runtime is
///   therefore the only shape that lets both reach it, and `&`-sharing forces interior
///   mutability.
///
/// # The borrowing contract
///
/// `subscriber_context` and `destination_information` borrow the command's parameter
/// buffer, which is reused for the next command. **Copy anything you intend to keep before
/// returning.** Nothing in either request struct is valid after the call.
///
/// # The session contract
///
/// `session` is the control session the command arrived on. AES70-1 §26 rule 9 and
/// AES70-3 §6.4.2 require every subscription to die with its session, so the store must
/// key on it and the runtime must sweep on disconnect — the same discipline
/// [`ObjectTree::release_session`](oca_core::ObjectTree::release_session) applies to locks.
///
/// # Errors
///
/// Return the `OcaStatus` the controller should see. The manager passes it through
/// untouched. Conventionally: [`OcaStatus::BadONo`] for an emitter that is not in the
/// tree, [`OcaStatus::ParameterError`] for a property the emitter's class does not
/// declare, [`OcaStatus::BufferOverflow`] when the table is full, and
/// [`OcaStatus::InvalidRequest`] when removing something that was never added — though
/// answering `Ok` to a redundant removal is also defensible and is what a defensive
/// controller expects.
pub trait SubscriptionStore {
    /// Records an event subscription for `session`.
    ///
    /// # Errors
    ///
    /// The `OcaStatus` to report; see the trait docs.
    fn add_event_subscription(
        &self,
        session: SessionId,
        request: &EventSubscription<'_>,
    ) -> Result<(), OcaStatus>;

    /// Drops the event subscription `request` identifies, if `session` holds it.
    ///
    /// # Errors
    ///
    /// The `OcaStatus` to report; see the trait docs.
    fn remove_event_subscription(
        &self,
        session: SessionId,
        request: &EventSubscription<'_>,
    ) -> Result<(), OcaStatus>;

    /// Records a property-change subscription for `session`.
    ///
    /// # Errors
    ///
    /// The `OcaStatus` to report; see the trait docs.
    fn add_property_subscription(
        &self,
        session: SessionId,
        request: &PropertySubscription<'_>,
    ) -> Result<(), OcaStatus>;

    /// Drops the property-change subscription `request` identifies.
    ///
    /// # Errors
    ///
    /// The `OcaStatus` to report; see the trait docs.
    fn remove_property_subscription(
        &self,
        session: SessionId,
        request: &PropertySubscription<'_>,
    ) -> Result<(), OcaStatus>;

    /// Suspends (`false`) or resumes (`true`) notification delivery to `session`.
    ///
    /// Backs `DisableNotifications` (`3.3`) and `ReEnableNotifications` (`3.4`). AES70-1
    /// §9.2.5: the subscriptions survive, only delivery stops, and re-enabling makes the
    /// manager emit `SynchronizeState` so the controller can re-read what it missed.
    ///
    /// # Errors
    ///
    /// The `OcaStatus` to report; see the trait docs.
    fn set_notifications_enabled(&self, session: SessionId, enabled: bool)
        -> Result<(), OcaStatus>;

    /// The value `GetMaximumSubscriberContextLength` (`3.7`) reports, in bytes.
    ///
    /// Defaults to zero, which is the honest answer for a store that keeps no EV1
    /// subscriber context.
    fn max_subscriber_context_length(&self) -> u16 {
        0
    }
}

/// Holds the borrowed store, and is the `OcaSubscriptionManager`'s only extra state.
///
/// A separate type rather than a bare field so the generated struct definition does not
/// have to know about lifetimes beyond naming this one.
#[derive(Clone, Copy)]
pub struct Subscriptions<'a> {
    store: &'a dyn SubscriptionStore,
}

impl<'a> Subscriptions<'a> {
    /// Binds a manager to the runtime's registry.
    #[must_use]
    pub const fn new(store: &'a dyn SubscriptionStore) -> Subscriptions<'a> {
        Subscriptions { store }
    }

    /// The registry.
    #[must_use]
    pub const fn store(&self) -> &'a dyn SubscriptionStore {
        self.store
    }
}

impl core::fmt::Debug for Subscriptions<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Subscriptions")
    }
}

/// A store that accepts nothing, for a device with no notification support yet.
///
/// Every call answers [`OcaStatus::NotImplemented`], which AES70.js swallows silently, so
/// a device wired to this one still enumerates and controls correctly — it just never
/// notifies.
#[derive(Clone, Copy, Default, Debug)]
pub struct NoSubscriptions;

impl SubscriptionStore for NoSubscriptions {
    fn add_event_subscription(
        &self,
        _session: SessionId,
        _request: &EventSubscription<'_>,
    ) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    fn remove_event_subscription(
        &self,
        _session: SessionId,
        _request: &EventSubscription<'_>,
    ) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    fn add_property_subscription(
        &self,
        _session: SessionId,
        _request: &PropertySubscription<'_>,
    ) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    fn remove_property_subscription(
        &self,
        _session: SessionId,
        _request: &PropertySubscription<'_>,
    ) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    fn set_notifications_enabled(
        &self,
        _session: SessionId,
        _enabled: bool,
    ) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }
}

// ---------------------------------------------------------------------------------
// Method bodies. One per declared method the generated cascade routes here.
// ---------------------------------------------------------------------------------

fn done(result: Result<(), OcaStatus>) -> MethodResult {
    match result {
        Ok(()) => Ok(Invoked::NONE),
        Err(status) => Err(MethodError::new(status)),
    }
}

/// `AddSubscription` — method `3.1`, EV1.
///
/// `(OcaEvent, OcaMethod subscriber, OcaBlob context, OcaNotificationDeliveryMode, OcaBlob
/// destination)`.
///
/// # Errors
///
/// A marshalling status, or whatever the store reports.
pub fn add_subscription(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let request = EventSubscription {
        generation: SubscriptionGeneration::Classic,
        event: OcaEvent::decode(params)?,
        subscriber: Some(OcaMethod::decode(params)?),
        subscriber_context: OcaBlob::decode(params)?,
        delivery_mode: Some(Decode::decode(params)?),
        destination_information: OcaBlob::decode(params)?,
    };
    done(
        object
            .subscriptions
            .store()
            .add_event_subscription(cx.session(), &request),
    )
}

/// `RemoveSubscription` — method `3.2`, EV1. `(OcaEvent, OcaMethod subscriber)`.
///
/// # Errors
///
/// A marshalling status, or whatever the store reports.
pub fn remove_subscription(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let request = EventSubscription {
        generation: SubscriptionGeneration::Classic,
        event: OcaEvent::decode(params)?,
        subscriber: Some(OcaMethod::decode(params)?),
        subscriber_context: OcaBlob(&[]),
        delivery_mode: None,
        destination_information: OcaBlob(&[]),
    };
    done(
        object
            .subscriptions
            .store()
            .remove_event_subscription(cx.session(), &request),
    )
}

/// `DisableNotifications` — method `3.3`.
///
/// # Errors
///
/// Whatever the store reports.
pub fn disable_notifications(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    _params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let result = object
        .subscriptions
        .store()
        .set_notifications_enabled(cx.session(), false);
    if result.is_ok() {
        object.state = oca_types::OcaSubscriptionManagerState::EventsDisabled;
    }
    done(result)
}

/// `ReEnableNotifications` — method `3.4`.
///
/// # Errors
///
/// Whatever the store reports.
pub fn re_enable_notifications(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    _params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let result = object
        .subscriptions
        .store()
        .set_notifications_enabled(cx.session(), true);
    if result.is_ok() {
        object.state = oca_types::OcaSubscriptionManagerState::Normal;
    }
    done(result)
}

/// `AddPropertyChangeSubscription` — method `3.5`, EV1.
///
/// `(OcaONo emitter, OcaPropertyID, OcaMethod subscriber, OcaBlob context,
/// OcaNotificationDeliveryMode, OcaBlob destination)`.
///
/// # Errors
///
/// A marshalling status, or whatever the store reports.
pub fn add_property_change_subscription(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let request = PropertySubscription {
        generation: SubscriptionGeneration::Classic,
        emitter: ONo::new(u32::decode(params)?),
        property: PropertyId::decode(params)?,
        subscriber: Some(OcaMethod::decode(params)?),
        subscriber_context: OcaBlob::decode(params)?,
        delivery_mode: Some(Decode::decode(params)?),
        destination_information: OcaBlob::decode(params)?,
    };
    done(
        object
            .subscriptions
            .store()
            .add_property_subscription(cx.session(), &request),
    )
}

/// `RemovePropertyChangeSubscription` — method `3.6`, EV1.
///
/// # Errors
///
/// A marshalling status, or whatever the store reports.
pub fn remove_property_change_subscription(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let request = PropertySubscription {
        generation: SubscriptionGeneration::Classic,
        emitter: ONo::new(u32::decode(params)?),
        property: PropertyId::decode(params)?,
        subscriber: Some(OcaMethod::decode(params)?),
        subscriber_context: OcaBlob(&[]),
        delivery_mode: None,
        destination_information: OcaBlob(&[]),
    };
    done(
        object
            .subscriptions
            .store()
            .remove_property_subscription(cx.session(), &request),
    )
}

/// `GetMaximumSubscriberContextLength` — method `3.7`.
///
/// # Errors
///
/// A marshalling status.
pub fn get_maximum_subscriber_context_length(
    object: &mut OcaSubscriptionManager<'_>,
    _cx: &mut oca_core::CallContext<'_>,
    _params: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    object
        .subscriptions
        .store()
        .max_subscriber_context_length()
        .encode(&mut *out)?;
    Ok(Invoked::ok(1))
}

/// `AddSubscription2` — method `3.8`, EV2.
///
/// `(OcaEvent, OcaNotificationDeliveryMode, OcaBlob destination)`.
///
/// # Errors
///
/// A marshalling status, or whatever the store reports.
pub fn add_subscription2(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let request = EventSubscription {
        generation: SubscriptionGeneration::Ev2,
        event: OcaEvent::decode(params)?,
        subscriber: None,
        subscriber_context: OcaBlob(&[]),
        delivery_mode: Some(Decode::decode(params)?),
        destination_information: OcaBlob::decode(params)?,
    };
    done(
        object
            .subscriptions
            .store()
            .add_event_subscription(cx.session(), &request),
    )
}

/// `RemoveSubscription2` — method `3.9`, EV2.
///
/// # Errors
///
/// A marshalling status, or whatever the store reports.
pub fn remove_subscription2(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let request = EventSubscription {
        generation: SubscriptionGeneration::Ev2,
        event: OcaEvent::decode(params)?,
        subscriber: None,
        subscriber_context: OcaBlob(&[]),
        delivery_mode: Some(Decode::decode(params)?),
        destination_information: OcaBlob::decode(params)?,
    };
    done(
        object
            .subscriptions
            .store()
            .remove_event_subscription(cx.session(), &request),
    )
}

/// `AddPropertyChangeSubscription2` — method `3.10`, EV2.
///
/// `(OcaONo emitter, OcaPropertyID, OcaNotificationDeliveryMode, OcaBlob destination)`.
///
/// # Errors
///
/// A marshalling status, or whatever the store reports.
pub fn add_property_change_subscription2(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let request = PropertySubscription {
        generation: SubscriptionGeneration::Ev2,
        emitter: ONo::new(u32::decode(params)?),
        property: PropertyId::decode(params)?,
        subscriber: None,
        subscriber_context: OcaBlob(&[]),
        delivery_mode: Some(Decode::decode(params)?),
        destination_information: OcaBlob::decode(params)?,
    };
    done(
        object
            .subscriptions
            .store()
            .add_property_subscription(cx.session(), &request),
    )
}

/// `RemovePropertyChangeSubscription2` — method `3.11`, EV2.
///
/// # Errors
///
/// A marshalling status, or whatever the store reports.
pub fn remove_property_change_subscription2(
    object: &mut OcaSubscriptionManager<'_>,
    cx: &mut oca_core::CallContext<'_>,
    params: &mut Reader<'_>,
    _out: &mut dyn Writer,
) -> MethodResult {
    let request = PropertySubscription {
        generation: SubscriptionGeneration::Ev2,
        emitter: ONo::new(u32::decode(params)?),
        property: PropertyId::decode(params)?,
        subscriber: None,
        subscriber_context: OcaBlob(&[]),
        delivery_mode: Some(Decode::decode(params)?),
        destination_information: OcaBlob::decode(params)?,
    };
    done(
        object
            .subscriptions
            .store()
            .remove_property_subscription(cx.session(), &request),
    )
}

/// The object number the manager must occupy, for callers assembling a tree.
///
/// AES70-1 §10.1 fixes it at 4; `ObjectTree::build` rejects a manager anywhere else.
#[must_use]
pub const fn manager_object_number() -> ONo {
    oca_types::ONO_SUBSCRIPTION_MANAGER
}
