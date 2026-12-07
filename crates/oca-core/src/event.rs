//! Outbound events: the [`EventSink`] seam and the `PropertyChanged` payload.
//!
//! # Where the subscription registry is *not*
//!
//! An object raises an event by calling [`CallContext::property_changed`] and knows
//! nothing else: not who is subscribed, not which connection they are on, not whether
//! notifications are currently suppressed. All of that is
//! [`EventSink`]'s problem, and `EventSink` is implemented in `oca-device`.
//!
//! That is deliberate. A subscription is `(event | emitter + property,
//! NotificationDeliveryMode, DestinationInformation)` bound to *the control session the
//! `AddSubscription2` command arrived on* (AES70-1 §9.2.3), and it dies with that session
//! (AES70-3 §6.4.2). Sessions and connections are the device runtime's vocabulary, not the
//! object model's. Keeping the registry out of `oca-core` also keeps this crate a pure
//! function of `(tree, session, command) -> (response, events)`, which is exactly what
//! makes it testable with a recording sink and no I/O.
//!
//! [`CallContext::property_changed`]: crate::CallContext::property_changed

use core::fmt;

use oca_codec::{CodecError, Decode, Encode, Reader, Writer};
use oca_types::{EventId, ONo, PropertyId};

/// `PropertyChanged`, event `1.1` — defined on `OcaRoot` and therefore raised by every
/// AES70 object (AES70-1 §9.4).
///
/// This is the only event a controller subscribes to for property observation: AES70
/// Explorer never calls `AddPropertyChangeSubscription`, it subscribes to this event on
/// the object and filters by [`PropertyId`] client-side.
pub const EVENT_PROPERTY_CHANGED: EventId = EventId::new(1, 1);

/// `OcaPropertyChangeType` — what kind of change a `PropertyChanged` event reports.
///
/// Marshalled as a single byte. Note the enumeration starts at **1**; zero is not a
/// defined value.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(u8)]
pub enum PropertyChangeType {
    /// The property's current value changed. This is the one a setter raises, and the only
    /// one AES70.js's conformance suite checks for.
    CurrentChanged = 1,
    /// The property's minimum changed.
    MinChanged = 2,
    /// The property's maximum changed.
    MaxChanged = 3,
    /// Items were added to a collection property.
    ///
    /// AES70-1 §9.4: the payload carries the **whole** property value, not a delta.
    ItemAdded = 4,
    /// Items in a collection property changed. Payload is the whole property.
    ItemChanged = 5,
    /// Items were deleted from a collection property. Payload is the whole property.
    ItemDeleted = 6,
}

impl PropertyChangeType {
    /// The wire byte.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Converts a wire byte, or `None` if it names no defined value.
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<PropertyChangeType> {
        Some(match value {
            1 => PropertyChangeType::CurrentChanged,
            2 => PropertyChangeType::MinChanged,
            3 => PropertyChangeType::MaxChanged,
            4 => PropertyChangeType::ItemAdded,
            5 => PropertyChangeType::ItemChanged,
            6 => PropertyChangeType::ItemDeleted,
            _ => return None,
        })
    }
}

impl Encode for PropertyChangeType {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u8(self.as_u8())
    }

    fn encoded_len(&self) -> usize {
        1
    }
}

impl<'de> Decode<'de> for PropertyChangeType {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let byte = r.read_u8()?;
        PropertyChangeType::from_u8(byte).ok_or(CodecError::InvalidEnumValue {
            type_name: "OcaPropertyChangeType",
            value: u32::from(byte),
        })
    }
}

/// Marshals an `OcaPropertyChangedEventData` payload.
///
/// # The layout trap
///
/// The payload is a *positional tuple*, not a named struct, and the value in the middle
/// carries **no length prefix**:
///
/// ```text
/// u16 DefLevel | u16 PropertyIndex | ...value bytes... | u8 ChangeType
/// ```
///
/// A decoder recovers the value's extent as "everything between the four-byte property id
/// and the final byte", derived from the enclosing `NotificationSize`. One stray padding
/// byte and the controller decodes the change type out of the value. AES70.js models this
/// as `Tuple(OcaPropertyID, RestWithOffset(1), OcaPropertyChangeType)`.
///
/// Setting `OcaGain.Gain` to −6 dB produces exactly `0004 0001 c0c00000 01`.
///
/// # Errors
///
/// Whatever `w` or the value's own [`Encode`] implementation reports.
pub fn encode_property_changed<T, W>(
    property: PropertyId,
    value: &T,
    change: PropertyChangeType,
    w: &mut W,
) -> Result<(), CodecError>
where
    T: Encode + ?Sized,
    W: Writer + ?Sized,
{
    encode_property_changed_with(property, change, w, |out| value.encode(out))
}

pub(crate) fn encode_property_changed_with<W, E>(
    property: PropertyId,
    change: PropertyChangeType,
    w: &mut W,
    encode_value: impl FnOnce(&mut W) -> Result<(), E>,
) -> Result<(), E>
where
    W: Writer + ?Sized,
    E: From<CodecError>,
{
    property.encode(w)?;
    encode_value(w)?;
    change.encode(w).map_err(E::from)
}

/// Byte length [`encode_property_changed`] will write for `value`.
#[must_use]
pub fn property_changed_len<T: Encode + ?Sized>(value: &T) -> usize {
    4 + value.encoded_len() + 1
}

/// Where an object's outbound events go.
///
/// The device runtime supplies one to every dispatch call. `oca-core` never inspects a
/// sink; it only hands it fully marshalled payloads.
///
/// # Why `emit` cannot fail
///
/// An object raising `PropertyChanged` has already changed its state; there is nothing
/// useful it could do with a delivery error, and failing the method after the write would
/// leave the controller with a wrong picture. Back-pressure and overflow are the runtime's
/// to handle — AES70-1 §9.2.3 requires it to send an `EXCEPTION` notification and drop the
/// subscription rather than to fail the command that triggered it.
pub trait EventSink {
    /// Delivers one event to every session subscribed to it.
    ///
    /// `data` is the marshalled event payload with no framing: for
    /// [`EVENT_PROPERTY_CHANGED`] it is exactly what [`encode_property_changed`] wrote,
    /// and it becomes the `Ocp1Notification2.data` field verbatim.
    fn emit(&mut self, emitter: ONo, event: EventId, data: &[u8]);
}

impl<T: EventSink + ?Sized> EventSink for &mut T {
    fn emit(&mut self, emitter: ONo, event: EventId, data: &[u8]) {
        (**self).emit(emitter, event, data);
    }
}

/// An [`EventSink`] that throws everything away.
///
/// For device-internal calls made before any controller can be listening, and for tests
/// that only care about the response.
#[derive(Clone, Copy, Default)]
pub struct DiscardEvents;

impl EventSink for DiscardEvents {
    fn emit(&mut self, _emitter: ONo, _event: EventId, _data: &[u8]) {}
}

impl fmt::Debug for DiscardEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DiscardEvents")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_matches_the_captured_gain_notification() {
        let mut buf = [0u8; 16];
        let mut w = oca_codec::SliceWriter::new(&mut buf);
        encode_property_changed(
            PropertyId::new(4, 1),
            &-6.0f32,
            PropertyChangeType::CurrentChanged,
            &mut w,
        )
        .unwrap();
        assert_eq!(
            w.written(),
            &[0x00, 0x04, 0x00, 0x01, 0xc0, 0xc0, 0x00, 0x00, 0x01]
        );
        assert_eq!(property_changed_len(&-6.0f32), w.written().len());
    }

    #[test]
    fn change_type_round_trips() {
        for byte in 1u8..=6 {
            let change = PropertyChangeType::from_u8(byte).unwrap();
            assert_eq!(change.as_u8(), byte);
            assert_eq!(PropertyChangeType::decode_exact(&[byte]).unwrap(), change);
        }
        assert!(PropertyChangeType::from_u8(0).is_none());
        assert!(PropertyChangeType::from_u8(7).is_none());
    }
}
