//! A device tree the behaviour tests drive, plus the two recorders they assert on.
//!
//! Shape (construction order is list order, which is what makes `GetActionObjects`
//! deterministic):
//!
//! ```text
//! ONo 1    OcaDeviceManager        "DeviceManager"
//! ONo 4    OcaSubscriptionManager  "SubscriptionManager"
//! ONo 100  OcaBlock                root block, empty role
//! ONo 4096 OcaBlock                "Inner"   in 100
//! ONo 4097 OcaSwitch               "Switch"  in 4096
//! ONo 4098 OcaTemperatureSensor    "Temp"    in 100
//! ONo 4099 OcaDynamics             "Comp"    in 100
//! ```

#![allow(dead_code)]

use core::cell::RefCell;

use oca_classes::manual::subscription::{
    EventSubscription, PropertySubscription, SubscriptionGeneration, SubscriptionStore,
};
use oca_codec::{Ocp1Command, Ocp1Parameters, SliceWriter};
use oca_core::{EventSink, ObjectTree, SessionId};
use oca_types::{EventId, Handle, MethodId, ONo, OcaStatus};

/// Records everything an object emits, so a test can assert on notifications.
#[derive(Debug, Default)]
pub struct RecordingSink {
    pub events: Vec<(ONo, EventId, Vec<u8>)>,
}

impl RecordingSink {
    pub fn take(&mut self) -> Vec<(ONo, EventId, Vec<u8>)> {
        core::mem::take(&mut self.events)
    }
}

impl EventSink for RecordingSink {
    fn emit(&mut self, emitter: ONo, event: EventId, data: &[u8]) {
        self.events.push((emitter, event, data.to_vec()));
    }
}

/// One thing the subscription manager asked the store to do.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StoreCall {
    AddEvent {
        session: SessionId,
        generation: SubscriptionGeneration,
        emitter: ONo,
        event: EventId,
        has_subscriber: bool,
    },
    RemoveEvent {
        session: SessionId,
        generation: SubscriptionGeneration,
        emitter: ONo,
        event: EventId,
    },
    AddProperty {
        session: SessionId,
        generation: SubscriptionGeneration,
        emitter: ONo,
        property: oca_types::PropertyId,
    },
    RemoveProperty {
        session: SessionId,
        generation: SubscriptionGeneration,
        emitter: ONo,
        property: oca_types::PropertyId,
    },
    Notifications {
        session: SessionId,
        enabled: bool,
    },
}

/// A [`SubscriptionStore`] that records instead of registering.
///
/// Interior mutability is not a testing convenience — the trait requires it, for the
/// reason its docs give.
#[derive(Default, Debug)]
pub struct RecordingStore {
    pub calls: RefCell<Vec<StoreCall>>,
    pub context_length: u16,
}

impl RecordingStore {
    pub fn take(&self) -> Vec<StoreCall> {
        core::mem::take(&mut self.calls.borrow_mut())
    }
}

impl SubscriptionStore for RecordingStore {
    fn add_event_subscription(
        &self,
        session: SessionId,
        request: &EventSubscription<'_>,
    ) -> Result<(), OcaStatus> {
        self.calls.borrow_mut().push(StoreCall::AddEvent {
            session,
            generation: request.generation,
            emitter: ONo::new(request.event.emitter_o_no),
            event: request.event.event_id,
            has_subscriber: request.subscriber.is_some(),
        });
        Ok(())
    }

    fn remove_event_subscription(
        &self,
        session: SessionId,
        request: &EventSubscription<'_>,
    ) -> Result<(), OcaStatus> {
        self.calls.borrow_mut().push(StoreCall::RemoveEvent {
            session,
            generation: request.generation,
            emitter: ONo::new(request.event.emitter_o_no),
            event: request.event.event_id,
        });
        Ok(())
    }

    fn add_property_subscription(
        &self,
        session: SessionId,
        request: &PropertySubscription<'_>,
    ) -> Result<(), OcaStatus> {
        self.calls.borrow_mut().push(StoreCall::AddProperty {
            session,
            generation: request.generation,
            emitter: request.emitter,
            property: request.property,
        });
        Ok(())
    }

    fn remove_property_subscription(
        &self,
        session: SessionId,
        request: &PropertySubscription<'_>,
    ) -> Result<(), OcaStatus> {
        self.calls.borrow_mut().push(StoreCall::RemoveProperty {
            session,
            generation: request.generation,
            emitter: request.emitter,
            property: request.property,
        });
        Ok(())
    }

    fn set_notifications_enabled(
        &self,
        session: SessionId,
        enabled: bool,
    ) -> Result<(), OcaStatus> {
        self.calls
            .borrow_mut()
            .push(StoreCall::Notifications { session, enabled });
        Ok(())
    }

    fn max_subscriber_context_length(&self) -> u16 {
        self.context_length
    }
}

pub const SESSION: SessionId = SessionId::new(1);
pub const ONO_INNER: ONo = ONo::new(4096);
pub const ONO_SWITCH: ONo = ONo::new(4097);
pub const ONO_TEMP: ONo = ONo::new(4098);
pub const ONO_DYNAMICS: ONo = ONo::new(4099);

/// Sends one command and returns `(status, output parameters)`.
pub fn invoke(
    tree: &mut ObjectTree<'_>,
    sink: &mut RecordingSink,
    target: ONo,
    method: MethodId,
    params: &[u8],
) -> (OcaStatus, Vec<u8>) {
    let parameters = if params.is_empty() {
        Ocp1Parameters::EMPTY
    } else {
        Ocp1Parameters::new(1, params).expect("valid parameter block")
    };
    let command = Ocp1Command::new(true, Handle::new(7), target, method, parameters);

    let mut buf = [0u8; 8192];
    let mut scratch = [0u8; 1024];
    let mut writer = SliceWriter::new(&mut buf);
    let outcome = tree
        .dispatch(SESSION, &command, sink, &mut scratch, &mut writer)
        .completed()
        .unwrap();
    let written = if outcome.is_ok() {
        writer.written().to_vec()
    } else {
        Vec::new()
    };
    (outcome.status, written)
}

/// Sends one command and requires it to succeed, returning the output parameters.
pub fn ok(
    tree: &mut ObjectTree<'_>,
    sink: &mut RecordingSink,
    target: ONo,
    method: MethodId,
    params: &[u8],
) -> Vec<u8> {
    let (status, out) = invoke(tree, sink, target, method, params);
    assert_eq!(status, OcaStatus::Ok, "method {method} on {target}");
    out
}
