//! OCP.1 message bodies: command, response, keep-alive and the two notification forms.
//!
//! Each body is self-delimiting — it starts with its own `u32` size field (keep-alive
//! excepted, see [`Ocp1KeepAlive`]) — so a body can be decoded from a bounded reader
//! without help from the PDU header beyond the message count.

use oca_types::{EventId, Handle, MethodId, ONo, OcaStatus};

use crate::error::CodecError;
use crate::reader::Reader;
use crate::traits::{Decode, Encode};
use crate::writer::Writer;

/// `Ocp1MessageType` — the `PduType` byte at offset 7 of every OCP.1 header.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(u8)]
pub enum MessageType {
    /// Command, no response required.
    Command = 0,
    /// Command, response required. The device must answer with the same `Handle`.
    CommandRrq = 1,
    /// Notification, EV1 format. Deprecated as of AES70-2023.
    Notification1 = 2,
    /// Response to a command.
    Response = 3,
    /// Keep-alive. `MessageCount` must be exactly 1.
    KeepAlive = 4,
    /// Notification, EV2 format. The current form.
    Notification2 = 5,
}

impl MessageType {
    /// The wire byte.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Converts a wire byte, or `None` if it names no defined type.
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<MessageType> {
        Some(match value {
            0 => MessageType::Command,
            1 => MessageType::CommandRrq,
            2 => MessageType::Notification1,
            3 => MessageType::Response,
            4 => MessageType::KeepAlive,
            5 => MessageType::Notification2,
            _ => return None,
        })
    }

    /// Smallest legal size for one message body of this type, in bytes.
    ///
    /// Keep-alive has no size field of its own; its body is 2 or 4 bytes.
    #[must_use]
    pub const fn min_body_len(self) -> usize {
        match self {
            MessageType::Command | MessageType::CommandRrq => Ocp1Command::PREFIX_LEN,
            MessageType::Notification1 => 23,
            MessageType::Response => Ocp1Response::PREFIX_LEN,
            MessageType::KeepAlive => 2,
            MessageType::Notification2 => Ocp1Notification2::PREFIX_LEN,
        }
    }
}

impl TryFrom<u8> for MessageType {
    type Error = CodecError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        MessageType::from_u8(value).ok_or(CodecError::UnknownMessageType(value))
    }
}

/// A message body that knows which `PduType` it belongs under.
///
/// All sub-messages in one PDU must share a type (AES70-3 §6.2.1.1); this trait is what
/// lets [`PduRef`](crate::PduRef) check that at encode time.
pub trait Ocp1Body: Encode {
    /// The `PduType` a PDU carrying this body must declare.
    fn message_type(&self) -> MessageType;
}

/// `Ocp1Parameters` — a `u8` parameter *count* followed by the marshalled parameter bytes.
///
/// The count counts **parameters, not bytes**, and cannot be used to find parameter
/// boundaries: those come from the method signature in `[AES70-2]`. The byte length is
/// derived from the enclosing `CommandSize`/`ResponseSize`. The struct is always present,
/// even for a method with no parameters (AES70-3 §6.2.2.3).
///
/// AES70.js rejects a count of zero paired with a non-empty payload
/// (`command.js:71`, `response.js:36-40`), so [`Ocp1Parameters::new`] enforces the
/// invariant in both directions.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Ocp1Parameters<'a> {
    count: u8,
    data: &'a [u8],
}

impl<'a> Ocp1Parameters<'a> {
    /// No parameters: count `0`, empty payload.
    pub const EMPTY: Ocp1Parameters<'static> = Ocp1Parameters {
        count: 0,
        data: &[],
    };

    /// Pairs a parameter count with its marshalled bytes.
    ///
    /// # Errors
    ///
    /// [`CodecError::ParameterCountMismatch`] if exactly one of `count` and `data` is
    /// empty.
    pub fn new(count: u8, data: &'a [u8]) -> Result<Self, CodecError> {
        if (count == 0) != data.is_empty() {
            return Err(CodecError::ParameterCountMismatch {
                count,
                bytes: data.len(),
            });
        }
        Ok(Ocp1Parameters { count, data })
    }

    /// Number of parameters.
    #[must_use]
    pub const fn count(&self) -> u8 {
        self.count
    }

    /// The marshalled parameter bytes.
    #[must_use]
    pub const fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Length of the parameter block in bytes, excluding the count byte.
    #[must_use]
    pub const fn byte_len(&self) -> usize {
        self.data.len()
    }

    /// A [`Reader`] bounded to the parameter bytes.
    #[must_use]
    pub fn reader(&self) -> Reader<'a> {
        Reader::new(self.data)
    }
}

/// `Ocp1Command` — a method invocation, 17-byte fixed prefix (AES70-3 §6.2.2).
///
/// `u32 CommandSize ‖ u32 Handle ‖ u32 TargetONo ‖ u16 DefLevel ‖ u16 MethodIndex ‖
/// u8 ParameterCount ‖ parameters`, where `CommandSize` **includes itself**.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ocp1Command<'a> {
    /// Whether the PDU carrying this command was `Ocp1CmdRrq` (1) rather than
    /// `Ocp1Cmd` (0).
    ///
    /// Not a wire field of the command itself — it lives in the enclosing header's
    /// `PduType`. [`Decode`] cannot see it and leaves it `false`;
    /// [`Pdu::messages`](crate::Pdu::messages) fills it in from the header.
    pub response_required: bool,
    /// Opaque handle chosen by the controller; the response must echo it exactly.
    pub handle: Handle,
    /// The object the method is invoked on.
    pub target: ONo,
    /// Which method.
    pub method: MethodId,
    /// Input parameters.
    pub parameters: Ocp1Parameters<'a>,
}

impl<'a> Ocp1Command<'a> {
    /// Bytes before the parameter payload: `4 + 4 + 4 + 2 + 2 + 1`.
    pub const PREFIX_LEN: usize = 17;

    /// Builds a command.
    #[must_use]
    pub const fn new(
        response_required: bool,
        handle: Handle,
        target: ONo,
        method: MethodId,
        parameters: Ocp1Parameters<'a>,
    ) -> Self {
        Ocp1Command {
            response_required,
            handle,
            target,
            method,
            parameters,
        }
    }

    /// The value of the `CommandSize` field: `17 + parameter bytes`.
    #[must_use]
    pub const fn command_size(&self) -> usize {
        Self::PREFIX_LEN + self.parameters.byte_len()
    }
}

impl Ocp1Body for Ocp1Command<'_> {
    fn message_type(&self) -> MessageType {
        if self.response_required {
            MessageType::CommandRrq
        } else {
            MessageType::Command
        }
    }
}

impl Encode for Ocp1Command<'_> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        let size = size_field(self.command_size())?;
        w.write_u32(size)?;
        self.handle.encode(w)?;
        self.target.encode(w)?;
        self.method.encode(w)?;
        w.write_u8(self.parameters.count())?;
        w.write_bytes(self.parameters.data())
    }

    fn encoded_len(&self) -> usize {
        self.command_size()
    }
}

impl<'de> Decode<'de> for Ocp1Command<'de> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let size = read_size_field(r, Self::PREFIX_LEN)?;
        let handle = Handle::decode(r)?;
        let target = ONo::decode(r)?;
        let method = MethodId::decode(r)?;
        let count = r.read_u8()?;
        let data = r.read_bytes(size - Self::PREFIX_LEN)?;
        Ok(Ocp1Command {
            response_required: false,
            handle,
            target,
            method,
            parameters: Ocp1Parameters::new(count, data)?,
        })
    }
}

/// `Ocp1Response` — the answer to a command, 10-byte fixed prefix (AES70-3 §6.2.3).
///
/// `u32 ResponseSize ‖ u32 Handle ‖ u8 StatusCode ‖ u8 ParameterCount ‖ parameters`.
///
/// The handle **must** equal the triggering command's. AES70.js tears down the connection
/// on an unrecognised handle (`client_connection.js:280-286`), so a device must never
/// invent one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ocp1Response<'a> {
    /// Echo of the command's handle.
    pub handle: Handle,
    /// Result of the invocation.
    pub status: OcaStatus,
    /// Output parameters.
    pub parameters: Ocp1Parameters<'a>,
}

impl<'a> Ocp1Response<'a> {
    /// Bytes before the parameter payload: `4 + 4 + 1 + 1`.
    pub const PREFIX_LEN: usize = 10;

    /// Builds a response.
    #[must_use]
    pub const fn new(handle: Handle, status: OcaStatus, parameters: Ocp1Parameters<'a>) -> Self {
        Ocp1Response {
            handle,
            status,
            parameters,
        }
    }

    /// A response carrying a status and no output parameters.
    #[must_use]
    pub const fn status_only(handle: Handle, status: OcaStatus) -> Ocp1Response<'static> {
        Ocp1Response {
            handle,
            status,
            parameters: Ocp1Parameters::EMPTY,
        }
    }

    /// The value of the `ResponseSize` field: `10 + parameter bytes`.
    #[must_use]
    pub const fn response_size(&self) -> usize {
        Self::PREFIX_LEN + self.parameters.byte_len()
    }
}

impl Ocp1Body for Ocp1Response<'_> {
    fn message_type(&self) -> MessageType {
        MessageType::Response
    }
}

impl Encode for Ocp1Response<'_> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        let size = size_field(self.response_size())?;
        w.write_u32(size)?;
        self.handle.encode(w)?;
        self.status.encode(w)?;
        w.write_u8(self.parameters.count())?;
        w.write_bytes(self.parameters.data())
    }

    fn encoded_len(&self) -> usize {
        self.response_size()
    }
}

impl<'de> Decode<'de> for Ocp1Response<'de> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let size = read_size_field(r, Self::PREFIX_LEN)?;
        let handle = Handle::decode(r)?;
        let status = OcaStatus::decode(r)?;
        let count = r.read_u8()?;
        let data = r.read_bytes(size - Self::PREFIX_LEN)?;
        Ok(Ocp1Response {
            handle,
            status,
            parameters: Ocp1Parameters::new(count, data)?,
        })
    }
}

/// `Ocp1KeepAlive` — the heartbeat, in one of two mutually exclusive forms.
///
/// # The length is the only discriminator
///
/// AES70-3 §6.2.5.1: *"Devices shall distinguish between Option 1 and Option 2 by testing
/// message length."* There is no unit flag anywhere on the wire:
///
/// | `PduSize` | wire bytes | payload | units |
/// |---|---|---|---|
/// | 11 | 12 | `u16` | seconds |
/// | 13 | 14 | `u32` | milliseconds |
///
/// A device that always writes a `u32` of *seconds* will be read as milliseconds and the
/// controller will conclude it must heartbeat sub-millisecond. AES70.js picks the form the
/// same way [`Ocp1KeepAlive::from_millis`] does: seconds when the value is a whole number
/// of them, milliseconds otherwise (`src/OCP1/keepalive.js:29-44`).
///
/// A keep-alive PDU must carry `MessageCount == 1`; AES70.js throws
/// `'Bad KeepAlive message count.'` otherwise.
///
/// The device must answer the controller's first keep-alive with one of its own before
/// AES70 Explorer will send any command at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ocp1KeepAlive {
    /// Option 1: heartbeat timeout in seconds, `u16`, `PduSize` 11.
    Seconds(u16),
    /// Option 2: heartbeat timeout in milliseconds, `u32`, `PduSize` 13.
    Milliseconds(u32),
}

impl Ocp1KeepAlive {
    /// Chooses the wire form the way AES70.js does: seconds when `millis` is an exact
    /// multiple of 1000 **and** fits a `u16`, milliseconds otherwise.
    #[must_use]
    pub const fn from_millis(millis: u32) -> Self {
        if millis % 1000 == 0 && millis / 1000 <= u16::MAX as u32 {
            Ocp1KeepAlive::Seconds((millis / 1000) as u16)
        } else {
            Ocp1KeepAlive::Milliseconds(millis)
        }
    }

    /// The timeout in milliseconds, whichever form it arrived in.
    #[must_use]
    pub const fn as_millis(self) -> u32 {
        match self {
            Ocp1KeepAlive::Seconds(s) => s as u32 * 1000,
            Ocp1KeepAlive::Milliseconds(ms) => ms,
        }
    }

    /// The `PduSize` a PDU carrying this keep-alive will declare: 11 or 13.
    #[must_use]
    pub const fn pdu_size(self) -> u32 {
        match self {
            Ocp1KeepAlive::Seconds(_) => 11,
            Ocp1KeepAlive::Milliseconds(_) => 13,
        }
    }
}

impl Ocp1Body for Ocp1KeepAlive {
    fn message_type(&self) -> MessageType {
        MessageType::KeepAlive
    }
}

impl Encode for Ocp1KeepAlive {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        match *self {
            Ocp1KeepAlive::Seconds(s) => w.write_u16(s),
            Ocp1KeepAlive::Milliseconds(ms) => w.write_u32(ms),
        }
    }

    fn encoded_len(&self) -> usize {
        match self {
            Ocp1KeepAlive::Seconds(_) => 2,
            Ocp1KeepAlive::Milliseconds(_) => 4,
        }
    }
}

impl<'de> Decode<'de> for Ocp1KeepAlive {
    /// Reads the units from `r.remaining()`, so `r` **must** be bounded to exactly the
    /// keep-alive payload — which is what [`Pdu`](crate::Pdu) hands it.
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        match r.remaining() {
            2 => Ok(Ocp1KeepAlive::Seconds(r.read_u16()?)),
            4 => Ok(Ocp1KeepAlive::Milliseconds(r.read_u32()?)),
            other => Err(CodecError::BadKeepAliveLength(other)),
        }
    }
}

/// `Ocp1Notification2Type` — whether an EV2 notification reports an event or a failure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Notification2Type {
    /// A normal notification. `Data` holds the event parameters, marshalled directly with
    /// **no** `ParameterCount` byte (AES70-3 §6.3.2.2 rule 5).
    Event = 0,
    /// A failure notification. `Data` is an [`Ocp1Notification2ExceptionData`].
    Exception = 1,
}

impl Notification2Type {
    /// The wire byte.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Converts a wire byte.
    ///
    /// Zero is `Event` and **any** non-zero value is `Exception`, matching AES70.js's
    /// `data.getUint8(pos) ? true : false` (`notification2.js:57`). Being stricter here
    /// would reject peers the reference implementation accepts.
    #[must_use]
    pub const fn from_u8(value: u8) -> Notification2Type {
        if value == 0 {
            Notification2Type::Event
        } else {
            Notification2Type::Exception
        }
    }
}

/// `Ocp1Notification2` — an EV2 notification, 13-byte fixed prefix (AES70-3 §6.2.4).
///
/// `u32 NotificationSize ‖ u32 EmitterONo ‖ u16 DefLevel ‖ u16 EventIndex ‖
/// u8 NotificationType ‖ data`.
///
/// Note the field order: the `OcaEvent` block comes **before** `NotificationType`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ocp1Notification2<'a> {
    /// Object that emitted the event.
    pub emitter: ONo,
    /// Which event.
    pub event: EventId,
    /// Event or exception.
    pub kind: Notification2Type,
    /// Event parameters, or the marshalled exception data. No length prefix; the extent
    /// comes from `NotificationSize`.
    pub data: &'a [u8],
}

impl<'a> Ocp1Notification2<'a> {
    /// Bytes before the data payload: `4 + 4 + 2 + 2 + 1`.
    pub const PREFIX_LEN: usize = 13;

    /// Builds an event notification.
    #[must_use]
    pub const fn event(emitter: ONo, event: EventId, data: &'a [u8]) -> Self {
        Ocp1Notification2 {
            emitter,
            event,
            kind: Notification2Type::Event,
            data,
        }
    }

    /// Builds an exception notification. `data` must be a marshalled
    /// [`Ocp1Notification2ExceptionData`].
    #[must_use]
    pub const fn exception(emitter: ONo, event: EventId, data: &'a [u8]) -> Self {
        Ocp1Notification2 {
            emitter,
            event,
            kind: Notification2Type::Exception,
            data,
        }
    }

    /// The value of the `NotificationSize` field: `13 + data bytes`.
    #[must_use]
    pub const fn notification_size(&self) -> usize {
        Self::PREFIX_LEN + self.data.len()
    }
}

impl Ocp1Body for Ocp1Notification2<'_> {
    fn message_type(&self) -> MessageType {
        MessageType::Notification2
    }
}

impl Encode for Ocp1Notification2<'_> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        let size = size_field(self.notification_size())?;
        w.write_u32(size)?;
        self.emitter.encode(w)?;
        self.event.encode(w)?;
        w.write_u8(self.kind.as_u8())?;
        w.write_bytes(self.data)
    }

    fn encoded_len(&self) -> usize {
        self.notification_size()
    }
}

impl<'de> Decode<'de> for Ocp1Notification2<'de> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let size = read_size_field(r, Self::PREFIX_LEN)?;
        let emitter = ONo::decode(r)?;
        let event = EventId::decode(r)?;
        let kind = Notification2Type::from_u8(r.read_u8()?);
        let data = r.read_bytes(size - Self::PREFIX_LEN)?;
        Ok(Ocp1Notification2 {
            emitter,
            event,
            kind,
            data,
        })
    }
}

/// `Ocp1Notification2ExceptionType` — why a subscription was terminated (§6.2.4.7).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Notification2ExceptionType {
    /// Unspecified reason.
    Unspecified = 0,
    /// The device cancelled the subscription.
    CancelledByDevice = 1,
    /// The emitting object was deleted.
    ObjectDeleted = 2,
    /// Something went wrong inside the device.
    DeviceError = 3,
}

impl Notification2ExceptionType {
    /// The wire byte.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Converts a wire byte, or `None` if it names no defined value.
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<Notification2ExceptionType> {
        Some(match value {
            0 => Notification2ExceptionType::Unspecified,
            1 => Notification2ExceptionType::CancelledByDevice,
            2 => Notification2ExceptionType::ObjectDeleted,
            3 => Notification2ExceptionType::DeviceError,
            _ => return None,
        })
    }
}

/// `Ocp1Notification2ExceptionData` — the payload of an exception notification.
///
/// `u8 ExceptionType ‖ OcaBoolean TryAgain ‖ OcaBlob Data` (AES70-3 §6.2.4.7). A device
/// must emit one whenever a subscription ends for any reason other than explicit
/// cancellation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ocp1Notification2ExceptionData<'a> {
    /// Why the subscription ended.
    pub exception_type: Notification2ExceptionType,
    /// True when the controller may re-attempt the subscription.
    pub try_again: bool,
    /// Device-specific detail.
    pub data: &'a [u8],
}

impl Encode for Ocp1Notification2ExceptionData<'_> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u8(self.exception_type.as_u8())?;
        w.write_bool(self.try_again)?;
        crate::base_types::OcaBlob(self.data).encode(w)
    }

    fn encoded_len(&self) -> usize {
        2 + 2 + self.data.len()
    }
}

impl<'de> Decode<'de> for Ocp1Notification2ExceptionData<'de> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let raw = r.read_u8()?;
        let exception_type =
            Notification2ExceptionType::from_u8(raw).ok_or(CodecError::InvalidEnumValue {
                type_name: "Ocp1Notification2ExceptionType",
                value: u32::from(raw),
            })?;
        let try_again = r.read_bool()?;
        let data = crate::base_types::OcaBlob::decode(r)?;
        Ok(Ocp1Notification2ExceptionData {
            exception_type,
            try_again,
            data: data.as_bytes(),
        })
    }
}

/// `Ocp1Notification1` — the **deprecated** EV1 notification (AES70-3 Annex C).
///
/// `u32 NotificationSize ‖ u32 TargetONo ‖ u16 DefLevel ‖ u16 MethodIndex ‖
/// u8 ParameterCount ‖ OcaBlob Context ‖ u32 EmitterONo ‖ u16 DefLevel ‖ u16 EventIndex ‖
/// parameters`.
///
/// Two traps carried over from AES70.js (`src/OCP1/notification.js`):
///
/// * `ParameterCount` is **always 2** — Context plus EventData — and is not a real
///   parameter count (§C.4).
/// * The event parameters are written **only when `ParameterCount > 1`**, because the
///   event itself counts as parameter 1 (`notification.js:66,83`).
///
/// Implemented for completeness; use [`Ocp1Notification2`] for anything new.
#[deprecated(
    since = "0.1.0",
    note = "EV1 notifications are deprecated as of AES70-2023; use Ocp1Notification2"
)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ocp1Notification1<'a> {
    /// ONo of the *controller's* event-handler object.
    pub target: ONo,
    /// Callback method to invoke in the controller.
    pub method: MethodId,
    /// Always 2 in practice; see the type docs.
    pub parameter_count: u8,
    /// Opaque context supplied at subscribe time, echoed unchanged.
    pub context: &'a [u8],
    /// Object that emitted the event.
    pub emitter: ONo,
    /// Which event.
    pub event: EventId,
    /// Event parameters. Written only when `parameter_count > 1`.
    pub parameters: &'a [u8],
}

#[allow(deprecated)]
impl<'a> Ocp1Notification1<'a> {
    /// Bytes before the context payload and event parameters:
    /// `4 + 4 + 2 + 2 + 1 + 2 + 4 + 2 + 2`.
    pub const PREFIX_LEN: usize = 23;

    /// The value of the `NotificationSize` field.
    #[must_use]
    pub const fn notification_size(&self) -> usize {
        Self::PREFIX_LEN
            + self.context.len()
            + if self.parameter_count > 1 {
                self.parameters.len()
            } else {
                0
            }
    }
}

#[allow(deprecated)]
impl Ocp1Body for Ocp1Notification1<'_> {
    fn message_type(&self) -> MessageType {
        MessageType::Notification1
    }
}

#[allow(deprecated)]
impl Encode for Ocp1Notification1<'_> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        let size = size_field(self.notification_size())?;
        w.write_u32(size)?;
        self.target.encode(w)?;
        self.method.encode(w)?;
        w.write_u8(self.parameter_count)?;
        crate::base_types::OcaBlob(self.context).encode(w)?;
        self.emitter.encode(w)?;
        self.event.encode(w)?;
        if self.parameter_count > 1 {
            w.write_bytes(self.parameters)?;
        }
        Ok(())
    }

    fn encoded_len(&self) -> usize {
        self.notification_size()
    }
}

#[allow(deprecated)]
impl<'de> Decode<'de> for Ocp1Notification1<'de> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let size = read_size_field(r, Self::PREFIX_LEN)?;
        let target = ONo::decode(r)?;
        let method = MethodId::decode(r)?;
        let parameter_count = r.read_u8()?;
        let context = crate::base_types::OcaBlob::decode(r)?;
        let emitter = ONo::decode(r)?;
        let event = EventId::decode(r)?;
        let fixed = Ocp1Notification1::PREFIX_LEN + context.len();
        let param_len = size.checked_sub(fixed).ok_or(CodecError::SizeMismatch {
            declared: size,
            actual: fixed,
        })?;
        let parameters = r.read_bytes(param_len)?;
        Ok(Ocp1Notification1 {
            target,
            method,
            parameter_count,
            context: context.as_bytes(),
            emitter,
            event,
            parameters,
        })
    }
}

/// Any one OCP.1 message body, tagged by the PDU type it came from.
#[allow(deprecated)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Message<'a> {
    /// A command. Check [`Ocp1Command::response_required`] to see whether the PDU was
    /// `Ocp1Cmd` or `Ocp1CmdRrq`.
    Command(Ocp1Command<'a>),
    /// A deprecated EV1 notification.
    Notification1(Ocp1Notification1<'a>),
    /// A response.
    Response(Ocp1Response<'a>),
    /// A keep-alive.
    KeepAlive(Ocp1KeepAlive),
    /// An EV2 notification.
    Notification2(Ocp1Notification2<'a>),
}

#[allow(deprecated)]
impl Ocp1Body for Message<'_> {
    fn message_type(&self) -> MessageType {
        match self {
            Message::Command(c) => c.message_type(),
            Message::Notification1(_) => MessageType::Notification1,
            Message::Response(_) => MessageType::Response,
            Message::KeepAlive(_) => MessageType::KeepAlive,
            Message::Notification2(_) => MessageType::Notification2,
        }
    }
}

#[allow(deprecated)]
impl Encode for Message<'_> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        match self {
            Message::Command(m) => m.encode(w),
            Message::Notification1(m) => m.encode(w),
            Message::Response(m) => m.encode(w),
            Message::KeepAlive(m) => m.encode(w),
            Message::Notification2(m) => m.encode(w),
        }
    }

    fn encoded_len(&self) -> usize {
        match self {
            Message::Command(m) => m.encoded_len(),
            Message::Notification1(m) => m.encoded_len(),
            Message::Response(m) => m.encoded_len(),
            Message::KeepAlive(m) => m.encoded_len(),
            Message::Notification2(m) => m.encoded_len(),
        }
    }
}

/// Narrows a body length to the `u32` its size field must hold.
fn size_field(len: usize) -> Result<u32, CodecError> {
    u32::try_from(len).map_err(|_| CodecError::LengthOverflow {
        count: len,
        limit: u32::MAX as usize,
    })
}

/// Reads a leading `u32` size field and checks it against the body's fixed prefix and the
/// bytes actually available.
///
/// Both checks matter: AES70.js rejects `size < prefix` (`'Bad Command Length.'`), and a
/// size larger than the enclosing PDU body is how a hostile peer would try to make a
/// decoder read into the next message.
fn read_size_field(r: &mut Reader<'_>, prefix_len: usize) -> Result<usize, CodecError> {
    let declared = r.read_u32()?;
    let size = usize::try_from(declared).map_err(|_| CodecError::SizeMismatch {
        declared: usize::MAX,
        actual: r.remaining(),
    })?;
    if size < prefix_len {
        return Err(CodecError::SizeMismatch {
            declared: size,
            actual: prefix_len,
        });
    }
    // The size field counts itself, and we have already consumed those 4 bytes.
    let body_left = size - 4;
    if body_left > r.remaining() {
        return Err(CodecError::SizeMismatch {
            declared: size,
            actual: r.remaining() + 4,
        });
    }
    Ok(size)
}
