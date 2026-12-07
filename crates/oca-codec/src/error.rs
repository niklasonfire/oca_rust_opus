//! The single error type produced by every encode and decode path.

use core::fmt;

/// Everything that can go wrong marshalling or unmarshalling OCP.1.
///
/// The decoder is written to be total over hostile input: every path that could index,
/// slice, cast or subtract on attacker-controlled numbers returns one of these variants
/// instead. No decode path panics, unwraps or allocates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum CodecError {
    /// The reader ran out of input before the value was complete.
    ///
    /// For a streaming transport this is "need more bytes", not necessarily corruption —
    /// but the [`crate::FrameReader`] resolves that distinction before decoding, so a
    /// `Truncated` out of a `decode` call means the *declared* sizes lied.
    Truncated {
        /// Bytes the decoder still needed.
        needed: usize,
        /// Bytes actually remaining in the reader.
        available: usize,
    },
    /// A writer could not accept more bytes: the caller's fixed buffer is full.
    BufferFull {
        /// Bytes the encoder tried to write.
        needed: usize,
        /// Bytes of space left in the writer.
        available: usize,
    },
    /// The first byte of a PDU was not [`crate::SYNC_VAL`].
    ///
    /// AES70-3 §6.2.1.1 requires the receiver to close the connection when this happens.
    BadSync(u8),
    /// `Ocp1Header.PduType` was not one of the six defined message types.
    UnknownMessageType(u8),
    /// `PduSize` was smaller than the 9-byte header it must include.
    PduTooShort(u32),
    /// `PduSize` exceeded the reader's or frame buffer's capacity.
    PduTooLarge {
        /// The declared `PduSize`.
        declared: u32,
        /// The largest `PduSize` this buffer can hold.
        limit: usize,
    },
    /// `MessageCount` was invalid for the PDU type.
    ///
    /// AES70-3 §6.2.1.2 requires `MessageCount == 1` for `Ocp1KeepAlive`; AES70.js throws
    /// `'Bad KeepAlive message count.'` otherwise and drops the connection.
    BadMessageCount(u16),
    /// A `CommandSize` / `ResponseSize` / `NotificationSize` field disagreed with the
    /// bytes actually present, or the sub-messages did not exactly fill the PDU body.
    SizeMismatch {
        /// The size the wire declared.
        declared: usize,
        /// The size the content actually implies.
        actual: usize,
    },
    /// A `ParameterCount` of zero was paired with a non-empty parameter block, or vice
    /// versa.
    ///
    /// AES70.js rejects both directions (`command.js:71`, `response.js:36-40`).
    ParameterCountMismatch {
        /// The declared parameter count.
        count: u8,
        /// The number of parameter bytes present.
        bytes: usize,
    },
    /// A keep-alive payload was neither 2 bytes (seconds) nor 4 bytes (milliseconds).
    ///
    /// The payload width is the *only* discriminator of the units; see
    /// [`crate::Ocp1KeepAlive`].
    BadKeepAliveLength(usize),
    /// A string payload was not well-formed UTF-8, or its codepoint count ran off the end
    /// of the available bytes.
    InvalidUtf8,
    /// A length or count prefix could not represent the value being encoded.
    LengthOverflow {
        /// The count that did not fit.
        count: usize,
        /// The largest count the prefix can express.
        limit: usize,
    },
    /// A fixed-length field was handed a payload of the wrong length.
    FixedLengthMismatch {
        /// The length the field requires.
        expected: usize,
        /// The length supplied.
        actual: usize,
    },
    /// A byte on the wire was not a defined value of its enumeration.
    InvalidEnumValue {
        /// Name of the enumeration.
        type_name: &'static str,
        /// The offending value.
        value: u32,
    },
    /// Decoding finished with bytes left over that nothing accounts for.
    TrailingBytes(usize),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecError::Truncated { needed, available } => {
                write!(f, "truncated input: needed {needed} bytes, had {available}")
            }
            CodecError::BufferFull { needed, available } => {
                write!(f, "buffer full: needed {needed} bytes, had {available}")
            }
            CodecError::BadSync(byte) => {
                write!(f, "bad OCP.1 sync value {byte:#04x}, expected 0x3b")
            }
            CodecError::UnknownMessageType(ty) => write!(f, "unknown OCP.1 message type {ty}"),
            CodecError::PduTooShort(size) => {
                write!(f, "PduSize {size} is shorter than the 9-byte header")
            }
            CodecError::PduTooLarge { declared, limit } => {
                write!(f, "PduSize {declared} exceeds the {limit}-byte limit")
            }
            CodecError::BadMessageCount(count) => write!(f, "invalid MessageCount {count}"),
            CodecError::SizeMismatch { declared, actual } => {
                write!(f, "size field says {declared} but content is {actual}")
            }
            CodecError::ParameterCountMismatch { count, bytes } => {
                write!(f, "ParameterCount {count} but {bytes} parameter bytes")
            }
            CodecError::BadKeepAliveLength(len) => {
                write!(f, "keep-alive payload is {len} bytes, expected 2 or 4")
            }
            CodecError::InvalidUtf8 => f.write_str("invalid UTF-8 in OcaString"),
            CodecError::LengthOverflow { count, limit } => {
                write!(f, "count {count} exceeds the encodable maximum {limit}")
            }
            CodecError::FixedLengthMismatch { expected, actual } => {
                write!(f, "fixed-length field wants {expected} bytes, got {actual}")
            }
            CodecError::InvalidEnumValue { type_name, value } => {
                write!(f, "{value} is not a valid {type_name}")
            }
            CodecError::TrailingBytes(n) => write!(f, "{n} trailing bytes after decode"),
        }
    }
}

impl core::error::Error for CodecError {}
