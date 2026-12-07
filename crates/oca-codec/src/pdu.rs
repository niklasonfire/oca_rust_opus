//! OCP.1 PDU framing: the sync byte, the 9-byte header, and the batch of message bodies.
//!
//! ```text
//! offset  0        1                3          7      8            10
//!        +--------+----------------+----------+------+------------+------------------+
//!        | SyncVal| ProtocolVersion| PduSize  |PduTyp|MessageCount| Data             |
//!        | 0x3B   | u16            | u32      | u8   | u16        | MessageCount msgs|
//!        +--------+----------------+----------+------+------------+------------------+
//!         \_________________________ PduSize counts from here ____________________/
//! ```
//!
//! **`PduSize` excludes the sync byte.** Total bytes on the wire are `1 + PduSize`, and
//! `PduSize == 9 + Σ(message lengths)`. This off-by-one is the most common OCP.1 framing
//! bug; AES70.js's encoder takes `startPos` *after* writing the sync byte
//! (`encode_message.js:33,48`) and the controller's own 12-byte keep-alive declares 11.

use crate::error::CodecError;
use crate::messages::{
    Message, MessageType, Ocp1Body, Ocp1Command, Ocp1KeepAlive, Ocp1Notification2, Ocp1Response,
};
use crate::reader::Reader;
use crate::traits::{Decode, Encode};
use crate::writer::Writer;

/// `SyncVal` — the first byte of every OCP.1 PDU.
///
/// AES70-3 §6.2.1.1 requires a receiver that sees anything else to **close the
/// connection**; there is no resynchronisation.
pub const SYNC_VAL: u8 = 0x3B;

/// Size of `Ocp1Header` in bytes, excluding `SyncVal`.
pub const HEADER_LEN: usize = 9;

/// Bytes before the first message body: `SyncVal` plus the header.
pub const PDU_PREFIX_LEN: usize = 1 + HEADER_LEN;

/// Smallest legal `PduSize`: the header alone.
pub const MIN_PDU_SIZE: u32 = HEADER_LEN as u32;

/// `ProtocolVersion` for AES70-2015.
pub const PROTOCOL_VERSION_2015: u16 = 1;
/// `ProtocolVersion` for AES70-2018.
pub const PROTOCOL_VERSION_2018: u16 = 2;
/// `ProtocolVersion` for AES70-2023.
pub const PROTOCOL_VERSION_2023: u16 = 3;
/// `ProtocolVersion` for AES70-2024.
pub const PROTOCOL_VERSION_2024: u16 = 4;

/// The `ProtocolVersion` this crate writes by default.
///
/// # Which number?
///
/// The AES70-3-2024 PDF says `ProtocolVersion` is `1` for this edition
/// (`docs/spec/ocp1-wire-protocol.md` §2.1). AES70.js says otherwise:
/// `src/OCP1/protocol_version.js` maps 2015→1, 2018→2, 2023→3, **2024→4**, and
/// `encode_message.js` writes `PROTOCOL_VERSION_2024`. The captured controller keep-alive
/// `3b 0004 0000000b 04 0001 0001` confirms `4` is what actually goes out.
///
/// Per CONTEXT.md, where the PDF and AES70.js disagree AES70.js wins, so this crate
/// defaults to `4`. It costs nothing to be wrong here in either direction: AES70.js's
/// decoder skips the two version bytes entirely (`decode_message.js:23`), and this crate
/// likewise records the received version without acting on it. Override with
/// [`PduRef::with_protocol_version`] if a peer ever cares.
pub const DEFAULT_PROTOCOL_VERSION: u16 = PROTOCOL_VERSION_2024;

/// `Ocp1Header` — the 9 bytes that follow `SyncVal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ocp1Header {
    /// Version of OCP.1 in use. Recorded but not enforced; see
    /// [`DEFAULT_PROTOCOL_VERSION`].
    pub protocol_version: u16,
    /// Total PDU length **excluding** `SyncVal`: `9 + Σ(message lengths)`.
    pub pdu_size: u32,
    /// Type of every message in `Data`. A PDU is homogeneous.
    pub message_type: MessageType,
    /// How many messages `Data` holds. At least 1, and exactly 1 for a keep-alive.
    pub message_count: u16,
}

impl Ocp1Header {
    /// Length of the `Data` region: `pdu_size - 9`.
    ///
    /// # Errors
    ///
    /// [`CodecError::PduTooShort`] if `pdu_size` is smaller than the header it must
    /// include.
    pub const fn body_len(&self) -> Result<usize, CodecError> {
        if self.pdu_size < MIN_PDU_SIZE {
            return Err(CodecError::PduTooShort(self.pdu_size));
        }
        Ok((self.pdu_size - MIN_PDU_SIZE) as usize)
    }

    /// Total bytes this PDU occupies on the wire, `SyncVal` included.
    ///
    /// # Errors
    ///
    /// [`CodecError::PduTooShort`] if `pdu_size` is below the minimum.
    pub const fn wire_len(&self) -> Result<usize, CodecError> {
        match self.body_len() {
            Ok(body) => Ok(PDU_PREFIX_LEN + body),
            Err(e) => Err(e),
        }
    }
}

impl Encode for Ocp1Header {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u16(self.protocol_version)?;
        w.write_u32(self.pdu_size)?;
        w.write_u8(self.message_type.as_u8())?;
        w.write_u16(self.message_count)
    }

    fn encoded_len(&self) -> usize {
        HEADER_LEN
    }
}

impl<'de> Decode<'de> for Ocp1Header {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let protocol_version = r.read_u16()?;
        let pdu_size = r.read_u32()?;
        let message_type = MessageType::try_from(r.read_u8()?)?;
        let message_count = r.read_u16()?;
        Ok(Ocp1Header {
            protocol_version,
            pdu_size,
            message_type,
            message_count,
        })
    }
}

/// A decoded, fully validated OCP.1 PDU.
///
/// [`Pdu::decode`] checks sync, header consistency, message count and that the message
/// bodies exactly fill `Data` — the same `if (pos != message_offset) throw` invariant
/// AES70.js enforces (`decode_message.js:51`). Iterating with [`Pdu::messages`] therefore
/// cannot desynchronise, and a `Pdu` value is a promise that the bytes were well-formed.
///
/// A PDU may carry many messages: the AES70 Explorer batches up to 64 KB of commands, and
/// one capture held 21 commands in a single PDU. Handling that is not optional.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pdu<'de> {
    header: Ocp1Header,
    body: &'de [u8],
}

impl<'de> Pdu<'de> {
    /// The decoded header.
    #[must_use]
    pub const fn header(&self) -> &Ocp1Header {
        &self.header
    }

    /// Type shared by every message in this PDU.
    #[must_use]
    pub const fn message_type(&self) -> MessageType {
        self.header.message_type
    }

    /// Number of messages in this PDU.
    #[must_use]
    pub const fn message_count(&self) -> u16 {
        self.header.message_count
    }

    /// The raw `Data` region.
    #[must_use]
    pub const fn body(&self) -> &'de [u8] {
        self.body
    }

    /// Total bytes this PDU occupied on the wire, `SyncVal` included.
    #[must_use]
    pub const fn wire_len(&self) -> usize {
        PDU_PREFIX_LEN + self.body.len()
    }

    /// Iterates the message bodies.
    ///
    /// Every item is `Ok` — [`Pdu::decode`] already walked them — but the `Result` is kept
    /// so the iterator cannot lie by omission if that invariant is ever weakened.
    #[must_use]
    pub fn messages(&self) -> MessageIter<'de> {
        MessageIter {
            reader: Reader::new(self.body),
            message_type: self.header.message_type,
            left: self.header.message_count,
        }
    }

    /// Reads one PDU from `r`, validating it completely.
    ///
    /// `r` may hold more than one PDU; exactly one is consumed. Use
    /// [`FrameReader`](crate::FrameReader) for a fragmented byte stream.
    ///
    /// # Errors
    ///
    /// * [`CodecError::BadSync`] — first byte was not `0x3B`. Close the connection.
    /// * [`CodecError::UnknownMessageType`] — `PduType` was above 5.
    /// * [`CodecError::PduTooShort`] — `PduSize` did not even cover the header.
    /// * [`CodecError::BadMessageCount`] — zero messages, or a keep-alive claiming more
    ///   than one.
    /// * [`CodecError::Truncated`] — `PduSize` promised more bytes than `r` holds.
    /// * [`CodecError::SizeMismatch`] / [`CodecError::TrailingBytes`] — an inner size
    ///   field disagreed with the bytes present.
    pub fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let sync = r.read_u8()?;
        if sync != SYNC_VAL {
            return Err(CodecError::BadSync(sync));
        }
        let header = Ocp1Header::decode(r)?;
        let body = r.read_bytes(header.body_len()?)?;

        // AES70-3 §6.2.1.2: MessageCount is at least 1, and exactly 1 for a keep-alive.
        // AES70.js throws 'Bad KeepAlive message count.' on the latter and drops the link.
        if header.message_count == 0
            || (header.message_type == MessageType::KeepAlive && header.message_count != 1)
        {
            return Err(CodecError::BadMessageCount(header.message_count));
        }

        let pdu = Pdu { header, body };
        // Walk every message so that the `Pdu` handed back is known-good, and so that a
        // size field that disagrees with the content is rejected here rather than
        // surfacing halfway through the caller's iteration.
        let mut walked = pdu.messages();
        for message in &mut walked {
            message?;
        }
        walked.reader.expect_exhausted()?;
        Ok(pdu)
    }
}

/// Iterator over the message bodies of a [`Pdu`].
#[derive(Debug, Clone)]
pub struct MessageIter<'de> {
    reader: Reader<'de>,
    message_type: MessageType,
    left: u16,
}

impl<'de> Iterator for MessageIter<'de> {
    type Item = Result<Message<'de>, CodecError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        Some(self.decode_one())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = usize::from(self.left);
        (left, Some(left))
    }
}

impl ExactSizeIterator for MessageIter<'_> {}

impl<'de> MessageIter<'de> {
    #[allow(deprecated)]
    fn decode_one(&mut self) -> Result<Message<'de>, CodecError> {
        Ok(match self.message_type {
            MessageType::Command | MessageType::CommandRrq => {
                let mut command = Ocp1Command::decode(&mut self.reader)?;
                // `response_required` is a property of the enclosing PduType, not of the
                // command body, so it is filled in here.
                command.response_required = self.message_type == MessageType::CommandRrq;
                Message::Command(command)
            }
            MessageType::Notification1 => Message::Notification1(
                crate::messages::Ocp1Notification1::decode(&mut self.reader)?,
            ),
            MessageType::Response => Message::Response(Ocp1Response::decode(&mut self.reader)?),
            MessageType::KeepAlive => {
                // The units come from the payload width alone, so give the decoder a
                // reader bounded to exactly the rest of the (single-message) body.
                let len = self.reader.remaining();
                let mut body = self.reader.split(len)?;
                let keepalive = Ocp1KeepAlive::decode(&mut body)?;
                body.expect_exhausted()?;
                Message::KeepAlive(keepalive)
            }
            MessageType::Notification2 => {
                Message::Notification2(Ocp1Notification2::decode(&mut self.reader)?)
            }
        })
    }
}

/// An OCP.1 PDU ready to be encoded, borrowing the message bodies from the caller.
///
/// All messages must share a [`MessageType`]; that is checked at encode time.
///
/// ```
/// use oca_codec::{Encode, Ocp1KeepAlive, PduRef};
///
/// let keepalive = Ocp1KeepAlive::from_millis(1000);
/// let mut buf = [0u8; 32];
/// let pdu = PduRef::single(&keepalive);
/// assert_eq!(pdu.encode_to_slice(&mut buf).unwrap(), &[
///     0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b, 0x04, 0x00, 0x01, 0x00, 0x01,
/// ]);
/// ```
#[derive(Clone, Copy, Debug)]
pub struct PduRef<'a, B> {
    /// Version written into the header.
    pub protocol_version: u16,
    /// The message bodies, in wire order.
    pub messages: &'a [B],
}

impl<'a, B: Ocp1Body> PduRef<'a, B> {
    /// Wraps a batch of message bodies, using [`DEFAULT_PROTOCOL_VERSION`].
    #[must_use]
    pub const fn new(messages: &'a [B]) -> Self {
        PduRef {
            protocol_version: DEFAULT_PROTOCOL_VERSION,
            messages,
        }
    }

    /// Wraps a single message body.
    #[must_use]
    pub const fn single(message: &'a B) -> Self {
        PduRef::new(core::slice::from_ref(message))
    }

    /// Wraps a batch with an explicit `ProtocolVersion`.
    #[must_use]
    pub const fn with_protocol_version(protocol_version: u16, messages: &'a [B]) -> Self {
        PduRef {
            protocol_version,
            messages,
        }
    }

    /// The header this PDU will emit.
    ///
    /// # Errors
    ///
    /// As [`PduRef::encode`].
    pub fn header(&self) -> Result<Ocp1Header, CodecError> {
        let first = self
            .messages
            .first()
            .ok_or(CodecError::BadMessageCount(0))?;
        let message_type = first.message_type();
        let count = u16::try_from(self.messages.len()).map_err(|_| CodecError::LengthOverflow {
            count: self.messages.len(),
            limit: u16::MAX as usize,
        })?;
        if message_type == MessageType::KeepAlive && count != 1 {
            return Err(CodecError::BadMessageCount(count));
        }
        let mut body_len = 0usize;
        for message in self.messages {
            if message.message_type() != message_type {
                return Err(CodecError::UnknownMessageType(
                    message.message_type().as_u8(),
                ));
            }
            body_len =
                body_len
                    .checked_add(message.encoded_len())
                    .ok_or(CodecError::LengthOverflow {
                        count: usize::MAX,
                        limit: u32::MAX as usize,
                    })?;
        }
        let pdu_size =
            u32::try_from(HEADER_LEN + body_len).map_err(|_| CodecError::PduTooLarge {
                declared: u32::MAX,
                limit: u32::MAX as usize,
            })?;
        Ok(Ocp1Header {
            protocol_version: self.protocol_version,
            pdu_size,
            message_type,
            message_count: count,
        })
    }
}

impl<B: Ocp1Body> Encode for PduRef<'_, B> {
    /// # Errors
    ///
    /// * [`CodecError::BadMessageCount`] — no messages, or a keep-alive batched with
    ///   anything.
    /// * [`CodecError::UnknownMessageType`] — the batch mixes message types. AES70.js
    ///   refuses the same (`encode_message.js:11-12`).
    /// * [`CodecError::LengthOverflow`] — more than 65 535 messages.
    /// * [`CodecError::BufferFull`] — the sink ran out of room.
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        let header = self.header()?;
        w.write_u8(SYNC_VAL)?;
        header.encode(w)?;
        for message in self.messages {
            message.encode(w)?;
        }
        Ok(())
    }

    /// The total wire length, `SyncVal` included.
    ///
    /// Returns just the prefix length for an empty (unencodable) batch; `encode` is what
    /// reports that error.
    fn encoded_len(&self) -> usize {
        PDU_PREFIX_LEN + self.messages.iter().map(Encode::encoded_len).sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oca_types::{Handle, OcaStatus};

    /// The verified golden vector: a 1-second keep-alive from the controller.
    const KEEPALIVE_1S: [u8; 12] = [
        0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b, 0x04, 0x00, 0x01, 0x00, 0x01,
    ];

    #[test]
    fn keepalive_golden_vector_encodes() {
        let mut buf = [0u8; 32];
        let ka = Ocp1KeepAlive::from_millis(1000);
        assert_eq!(ka, Ocp1KeepAlive::Seconds(1));
        let bytes = PduRef::single(&ka).encode_to_slice(&mut buf).unwrap();
        assert_eq!(bytes, &KEEPALIVE_1S);
        assert_eq!(PduRef::single(&ka).encoded_len(), 12);
    }

    #[test]
    fn keepalive_golden_vector_decodes() {
        let pdu = Pdu::decode(&mut Reader::new(&KEEPALIVE_1S)).unwrap();
        assert_eq!(pdu.header().pdu_size, 11);
        assert_eq!(pdu.header().protocol_version, 4);
        assert_eq!(pdu.message_type(), MessageType::KeepAlive);
        assert_eq!(pdu.message_count(), 1);
        assert_eq!(pdu.wire_len(), 12);
        let mut it = pdu.messages();
        assert_eq!(it.len(), 1);
        match it.next().unwrap().unwrap() {
            Message::KeepAlive(ka) => {
                assert_eq!(ka, Ocp1KeepAlive::Seconds(1));
                assert_eq!(ka.as_millis(), 1000);
            }
            other => panic!("expected keep-alive, got {other:?}"),
        }
        assert!(it.next().is_none());
    }

    #[test]
    fn keepalive_millisecond_form() {
        let ka = Ocp1KeepAlive::from_millis(1500);
        assert_eq!(ka, Ocp1KeepAlive::Milliseconds(1500));
        let mut buf = [0u8; 32];
        let bytes = PduRef::single(&ka).encode_to_slice(&mut buf).unwrap();
        assert_eq!(
            bytes,
            &[0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0d, 0x04, 0x00, 0x01, 0x00, 0x00, 0x05, 0xdc]
        );
    }

    #[test]
    fn keepalive_must_not_be_batched() {
        let batch = [Ocp1KeepAlive::Seconds(1), Ocp1KeepAlive::Seconds(2)];
        let mut buf = [0u8; 64];
        assert_eq!(
            PduRef::new(&batch).encode_to_slice(&mut buf),
            Err(CodecError::BadMessageCount(2))
        );
    }

    #[test]
    fn empty_batch_is_rejected() {
        let empty: [Ocp1KeepAlive; 0] = [];
        let mut buf = [0u8; 16];
        assert_eq!(
            PduRef::new(&empty).encode_to_slice(&mut buf),
            Err(CodecError::BadMessageCount(0))
        );
    }

    #[test]
    fn mixed_types_are_rejected() {
        let batch = [
            Message::Response(Ocp1Response::status_only(Handle::new(1), OcaStatus::Ok)),
            Message::KeepAlive(Ocp1KeepAlive::Seconds(1)),
        ];
        let mut buf = [0u8; 64];
        assert!(matches!(
            PduRef::new(&batch).encode_to_slice(&mut buf),
            Err(CodecError::UnknownMessageType(_))
        ));
    }

    #[test]
    fn batched_responses_round_trip() {
        let batch = [
            Ocp1Response::status_only(Handle::new(0), OcaStatus::Ok),
            Ocp1Response::status_only(Handle::new(1), OcaStatus::BadONo),
            Ocp1Response::status_only(Handle::new(2), OcaStatus::NotImplemented),
        ];
        let mut buf = [0u8; 128];
        let bytes = PduRef::new(&batch).encode_to_slice(&mut buf).unwrap();
        assert_eq!(bytes.len(), PDU_PREFIX_LEN + 3 * 10);
        let pdu = Pdu::decode(&mut Reader::new(bytes)).unwrap();
        assert_eq!(pdu.message_count(), 3);
        let mut seen = 0;
        for (i, message) in pdu.messages().enumerate() {
            match message.unwrap() {
                Message::Response(r) => {
                    assert_eq!(r.handle, batch[i].handle);
                    assert_eq!(r.status, batch[i].status);
                    seen += 1;
                }
                other => panic!("expected response, got {other:?}"),
            }
        }
        assert_eq!(seen, 3);
    }

    #[test]
    fn bad_sync_is_rejected() {
        let mut bad = KEEPALIVE_1S;
        bad[0] = 0x3c;
        assert_eq!(
            Pdu::decode(&mut Reader::new(&bad)),
            Err(CodecError::BadSync(0x3c))
        );
    }

    #[test]
    fn unknown_message_type_is_rejected() {
        let mut bad = KEEPALIVE_1S;
        bad[7] = 6;
        assert_eq!(
            Pdu::decode(&mut Reader::new(&bad)),
            Err(CodecError::UnknownMessageType(6))
        );
    }

    #[test]
    fn pdu_size_below_header_is_rejected() {
        let mut bad = KEEPALIVE_1S;
        bad[3..7].copy_from_slice(&8u32.to_be_bytes());
        assert_eq!(
            Pdu::decode(&mut Reader::new(&bad)),
            Err(CodecError::PduTooShort(8))
        );
    }

    #[test]
    fn absurd_pdu_size_is_truncation_not_panic() {
        let mut bad = KEEPALIVE_1S;
        bad[3..7].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(
            Pdu::decode(&mut Reader::new(&bad)),
            Err(CodecError::Truncated { .. })
        ));
    }

    #[test]
    fn keepalive_with_bad_message_count_is_rejected() {
        let mut bad = KEEPALIVE_1S;
        bad[8..10].copy_from_slice(&2u16.to_be_bytes());
        assert_eq!(
            Pdu::decode(&mut Reader::new(&bad)),
            Err(CodecError::BadMessageCount(2))
        );
    }

    #[test]
    fn zero_message_count_is_rejected() {
        let mut bad = KEEPALIVE_1S;
        bad[7] = MessageType::Response.as_u8();
        bad[8..10].copy_from_slice(&0u16.to_be_bytes());
        assert_eq!(
            Pdu::decode(&mut Reader::new(&bad)),
            Err(CodecError::BadMessageCount(0))
        );
    }

    #[test]
    fn keepalive_of_three_bytes_is_rejected() {
        // PduSize 12 => a 3-byte payload, which is neither seconds nor milliseconds.
        let bytes = [
            0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0c, 0x04, 0x00, 0x01, 0x00, 0x01, 0x00,
        ];
        assert_eq!(
            Pdu::decode(&mut Reader::new(&bytes)),
            Err(CodecError::BadKeepAliveLength(3))
        );
    }

    #[test]
    fn inner_size_field_disagreeing_is_rejected() {
        let batch = [Ocp1Response::status_only(Handle::new(7), OcaStatus::Ok)];
        let mut buf = [0u8; 64];
        let len = PduRef::new(&batch).encode_to_slice(&mut buf).unwrap().len();
        // Shrink the ResponseSize field so the body no longer fills the PDU.
        buf[PDU_PREFIX_LEN..PDU_PREFIX_LEN + 4].copy_from_slice(&11u32.to_be_bytes());
        assert!(Pdu::decode(&mut Reader::new(&buf[..len])).is_err());
    }
}
