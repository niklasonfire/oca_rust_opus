//! Notification fan-out: turning one emitted event into PDUs on the right sessions.
//!
//! # The payload is already marshalled
//!
//! `oca-core` hands [`EventSink::emit`] the finished `OcaPropertyChangedEventData` —
//! `PropertyID ‖ value ‖ ChangeType`, written by
//! [`encode_property_changed`](oca_core::encode_property_changed) into the dispatcher's
//! scratch buffer. It becomes `Ocp1Notification2.data` **verbatim**: no re-encoding, no
//! parameter count, no length prefix on the value. AES70.js models the type as
//! `Tuple(OcaPropertyID, RestWithOffset(1), OcaPropertyChangeType)`, so the value's extent
//! is recovered as "everything between the four-byte property id and the final byte" — one
//! stray padding byte and the controller decodes the change type out of the value.
//!
//! The generator skipped `OcaPropertyChangedEventData` (a positional tuple needing a
//! `RestWithOffset` the codec does not expose) and nothing here needs it: this module
//! *reads* the first four bytes of that payload to recover the [`PropertyId`], which is
//! what lets a narrow `AddPropertyChangeSubscription` fire for one property and stay
//! silent for the rest. `tests/notification_bytes.rs` pins the whole PDU byte for byte.
//!
//! # Both generations
//!
//! EV2 subscribers get an [`Ocp1Notification2`] (PDU type 5) on their own control session.
//! EV1 subscribers get an `Ocp1Notification1` (type 2) addressed to the subscriber method
//! they supplied, carrying their opaque Context blob. AES70.js's conformance suite probes
//! EV2 and falls back to EV1, so a device that delivers only one of them fails
//! notification tests in a way that looks like a transport bug.

use core::fmt;

use oca_codec::{Encode, Ocp1Notification2, PduRef};
use oca_core::{EventSink, EVENT_PROPERTY_CHANGED};
use oca_types::{EventId, ONo, PropertyId};

use crate::registry::{Delivery, SubscriptionTable};
use crate::transport::Transmit;

/// Recovers the [`PropertyId`] from the front of a `PropertyChanged` payload.
///
/// `None` for any other event, and for a payload too short to be one — the change type
/// occupies the last byte, so the shortest legal payload is the four id bytes plus it.
#[must_use]
pub fn property_of(event: EventId, data: &[u8]) -> Option<PropertyId> {
    if event != EVENT_PROPERTY_CHANGED || data.len() < 5 {
        return None;
    }
    let id: [u8; 4] = data.get(..4)?.try_into().ok()?;
    Some(PropertyId::new(
        u16::from_be_bytes([id[0], id[1]]),
        u16::from_be_bytes([id[2], id[3]]),
    ))
}

/// Encodes the notification PDU one subscriber should receive.
///
/// Returns the encoded prefix of `buf`, or `None` if the PDU does not fit — a payload
/// larger than the outbound buffer is dropped rather than truncated, because a truncated
/// notification would decode as a *different* value on the controller.
#[allow(deprecated)] // Ocp1Notification1 is the EV1 wire form; delivering it is the point.
#[must_use]
pub fn encode_notification<'b>(
    delivery: &Delivery<'_>,
    emitter: ONo,
    event: EventId,
    data: &[u8],
    buf: &'b mut [u8],
) -> Option<&'b [u8]> {
    use oca_classes::manual::subscription::SubscriptionGeneration;

    match delivery.generation {
        SubscriptionGeneration::Ev2 => {
            let body = Ocp1Notification2::event(emitter, event, data);
            PduRef::single(&body).encode_to_slice(buf).ok()
        }
        SubscriptionGeneration::Classic => {
            let subscriber = delivery.subscriber?;
            let body = oca_codec::Ocp1Notification1 {
                target: ONo::new(subscriber.o_no),
                method: subscriber.method_id,
                // Always 2 — Context plus EventData — and not a real parameter count
                // (AES70-3 §C.4). The event parameters are written only because it is > 1.
                parameter_count: 2,
                context: delivery.context,
                emitter,
                event,
                parameters: data,
            };
            PduRef::single(&body).encode_to_slice(buf).ok()
        }
    }
}

/// The [`EventSink`] the dispatcher writes into: matches events against the registry and
/// puts notification PDUs on the wire.
///
/// Lives for exactly one `dispatch` call, borrowing the device's outbound buffer and the
/// transport. Counters are reported back through [`Fanout::into_counts`] so the runtime
/// can see delivery failures without `emit` being fallible.
pub struct Fanout<'a, T: Transmit + ?Sized> {
    registry: &'a dyn SubscriptionTable,
    buf: &'a mut [u8],
    out: &'a mut T,
    delivered: u32,
    dropped: u32,
}

/// What one dispatch's fan-out did.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FanoutCounts {
    /// Notification PDUs handed to the transport.
    pub delivered: u32,
    /// Notifications dropped because the PDU did not fit the outbound buffer, or because
    /// an EV1 subscription had no subscriber method to address.
    pub dropped: u32,
}

impl<'a, T: Transmit + ?Sized> Fanout<'a, T> {
    /// Binds a registry, an outbound scratch buffer and a transport.
    pub fn new(
        registry: &'a dyn SubscriptionTable,
        buf: &'a mut [u8],
        out: &'a mut T,
    ) -> Fanout<'a, T> {
        Fanout {
            registry,
            buf,
            out,
            delivered: 0,
            dropped: 0,
        }
    }

    /// Consumes the sink and reports what it did.
    #[must_use]
    pub const fn into_counts(self) -> FanoutCounts {
        FanoutCounts {
            delivered: self.delivered,
            dropped: self.dropped,
        }
    }
}

impl<T: Transmit + ?Sized> EventSink for Fanout<'_, T> {
    fn emit(&mut self, emitter: ONo, event: EventId, data: &[u8]) {
        let property = property_of(event, data);
        let Fanout {
            registry,
            buf,
            out,
            delivered,
            dropped,
        } = self;
        registry.for_each_subscriber(emitter, event, property, &mut |delivery| {
            match encode_notification(&delivery, emitter, event, data, buf) {
                Some(pdu) => {
                    out.transmit(delivery.session, pdu);
                    *delivered += 1;
                }
                None => *dropped += 1,
            }
        });
    }
}

impl<T: Transmit + ?Sized> fmt::Debug for Fanout<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fanout")
            .field("delivered", &self.delivered)
            .field("dropped", &self.dropped)
            .field("buffer", &self.buf.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oca_classes::manual::subscription::SubscriptionGeneration;
    use oca_codec::OcaMethod;
    use oca_core::SessionId;
    use oca_types::{MethodId, OcaNotificationDeliveryMode};

    const SWITCH: ONo = ONo::new(4096);

    /// `Position = 2` on ONo 4096: `PropertyID(4.1) ‖ u16 value ‖ CurrentChanged`.
    const PAYLOAD: [u8; 7] = [0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x01];

    fn ev2(session: SessionId) -> Delivery<'static> {
        Delivery {
            session,
            generation: SubscriptionGeneration::Ev2,
            subscriber: None,
            context: &[],
            delivery_mode: OcaNotificationDeliveryMode::Normal,
        }
    }

    #[test]
    fn the_property_id_is_read_back_out_of_the_payload() {
        assert_eq!(
            property_of(EVENT_PROPERTY_CHANGED, &PAYLOAD),
            Some(PropertyId::new(4, 1))
        );
        // Not PropertyChanged.
        assert_eq!(property_of(EventId::new(3, 2), &PAYLOAD), None);
        // Too short to hold an id and a change type.
        assert_eq!(property_of(EVENT_PROPERTY_CHANGED, &PAYLOAD[..4]), None);
        assert_eq!(property_of(EVENT_PROPERTY_CHANGED, &[]), None);
    }

    #[test]
    fn ev2_notification_is_byte_exact() {
        let mut buf = [0u8; 64];
        let pdu = encode_notification(
            &ev2(SessionId::new(1)),
            SWITCH,
            EVENT_PROPERTY_CHANGED,
            &PAYLOAD,
            &mut buf,
        )
        .unwrap();
        assert_eq!(
            pdu,
            &[
                // SyncVal, ProtocolVersion 4, PduSize 9 + 20 = 29, PduType 5, count 1
                0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1d, 0x05, 0x00, 0x01,
                // NotificationSize 13 + 7 = 20
                0x00, 0x00, 0x00, 0x14, //
                // EmitterONo 4096
                0x00, 0x00, 0x10, 0x00, //
                // EventID 1.1, NotificationType Event
                0x00, 0x01, 0x00, 0x01, 0x00, //
                // OcaPropertyChangedEventData: PropertyID 4.1, u16 2, CurrentChanged
                0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x01,
            ]
        );
    }

    #[test]
    fn ev1_notification_carries_the_context_and_the_subscriber_method() {
        let mut buf = [0u8; 96];
        let delivery = Delivery {
            session: SessionId::new(1),
            generation: SubscriptionGeneration::Classic,
            subscriber: Some(OcaMethod {
                o_no: 1055,
                method_id: MethodId::new(1, 1),
            }),
            context: &[0xDE, 0xAD],
            delivery_mode: OcaNotificationDeliveryMode::Normal,
        };
        let pdu = encode_notification(
            &delivery,
            SWITCH,
            EVENT_PROPERTY_CHANGED,
            &PAYLOAD,
            &mut buf,
        )
        .unwrap();
        assert_eq!(
            pdu,
            &[
                // SyncVal, version 4, PduSize 9 + 32 = 41, PduType 2, count 1
                0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x29, 0x02, 0x00, 0x01,
                // NotificationSize 23 + 2 context + 7 params = 32
                0x00, 0x00, 0x00, 0x20, //
                // TargetONo 1055, MethodID 1.1, ParameterCount 2
                0x00, 0x00, 0x04, 0x1f, 0x00, 0x01, 0x00, 0x01, 0x02, //
                // OcaBlob Context
                0x00, 0x02, 0xde, 0xad, //
                // EmitterONo 4096, EventID 1.1
                0x00, 0x00, 0x10, 0x00, 0x00, 0x01, 0x00, 0x01, //
                // Event parameters, written because ParameterCount > 1
                0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x01,
            ]
        );
    }

    #[test]
    fn a_classic_subscription_with_no_subscriber_method_is_dropped_not_panicked() {
        let mut buf = [0u8; 96];
        let delivery = Delivery {
            session: SessionId::new(1),
            generation: SubscriptionGeneration::Classic,
            subscriber: None,
            context: &[],
            delivery_mode: OcaNotificationDeliveryMode::Normal,
        };
        assert!(encode_notification(
            &delivery,
            SWITCH,
            EVENT_PROPERTY_CHANGED,
            &PAYLOAD,
            &mut buf
        )
        .is_none());
    }

    #[test]
    fn a_notification_that_does_not_fit_is_dropped_never_truncated() {
        let mut buf = [0u8; 8];
        assert!(encode_notification(
            &ev2(SessionId::new(1)),
            SWITCH,
            EVENT_PROPERTY_CHANGED,
            &PAYLOAD,
            &mut buf
        )
        .is_none());
    }
}
