//! The [`Encode`] / [`Decode`] traits and their scalar implementations.

use crate::error::CodecError;
use crate::reader::Reader;
use crate::writer::{CountingWriter, SliceWriter, Writer};

/// A value that can be marshalled into OCP.1 wire form.
///
/// # Why `encoded_len` is a required method
///
/// OCP.1 puts sizes *before* the bytes they describe: `Ocp1Header.PduSize` precedes the
/// message bodies, and `CommandSize` / `ResponseSize` / `NotificationSize` each precede
/// their own payload. A single-pass encoder over a non-seekable sink therefore cannot
/// back-patch; it must know the size up front. Making `encoded_len` part of the trait
/// also lets an embedded caller size a stack buffer exactly, with no allocation and no
/// speculative over-provisioning.
///
/// Implementations must satisfy: a successful `encode` writes exactly `encoded_len()`
/// bytes. The test suite enforces this for every type in the crate by encoding into a
/// [`CountingWriter`] and comparing.
pub trait Encode {
    /// Writes the value in OCP.1 wire form.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink runs out of room, or
    /// [`CodecError::LengthOverflow`] / [`CodecError::FixedLengthMismatch`] if the value
    /// cannot be represented on the wire at all.
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError>;

    /// Number of bytes [`Encode::encode`] will write.
    ///
    /// Must be exact, and must not panic. Where a value is unencodable (a string with
    /// more than 65 535 codepoints, say) this returns the length the encoder *would*
    /// need; `encode` is the call that reports the error.
    fn encoded_len(&self) -> usize;

    /// Encodes into a caller-owned buffer, returning the written prefix.
    ///
    /// The allocation-free entry point: pair it with [`Encode::encoded_len`] to size the
    /// buffer.
    ///
    /// # Errors
    ///
    /// As [`Encode::encode`].
    fn encode_to_slice<'b>(&self, buf: &'b mut [u8]) -> Result<&'b [u8], CodecError> {
        let mut w = SliceWriter::new(buf);
        self.encode(&mut w)?;
        Ok(w.into_written())
    }

    /// Encodes into a fresh `Vec<u8>`, sized exactly by [`Encode::encoded_len`].
    ///
    /// # Errors
    ///
    /// As [`Encode::encode`].
    #[cfg(feature = "alloc")]
    fn encode_to_vec(&self) -> Result<alloc::vec::Vec<u8>, CodecError> {
        let mut out = alloc::vec::Vec::with_capacity(self.encoded_len());
        self.encode(&mut out)?;
        Ok(out)
    }

    /// Independently measures the encoding by running it through a [`CountingWriter`].
    ///
    /// Diagnostic helper: this is what a conformance test compares against
    /// [`Encode::encoded_len`].
    ///
    /// # Errors
    ///
    /// As [`Encode::encode`].
    fn measured_len(&self) -> Result<usize, CodecError> {
        let mut w = CountingWriter::new();
        self.encode(&mut w)?;
        Ok(w.len())
    }
}

impl<T: Encode + ?Sized> Encode for &T {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        (**self).encode(w)
    }

    fn encoded_len(&self) -> usize {
        (**self).encoded_len()
    }
}

/// A value that can be unmarshalled from OCP.1 wire form.
///
/// # The zero-copy decision
///
/// `Decode` is parameterised by the lifetime of the input buffer so that string and blob
/// payloads can be **borrowed** (`&'de str`, `&'de [u8]`) instead of copied. This is
/// deliberate, and it is the right trade for this crate:
///
/// * The `no_std`, no-allocator target is a hard requirement of ADR-0001. Without
///   borrowing, decoding an `OcaString` parameter on an embedded device would need a
///   caller-supplied scratch buffer threaded through every call — an API tax paid by
///   every user, on every platform, to serve one.
/// * The device's own consumption pattern is *decode, dispatch, drop*: a command's
///   parameters are read, acted on, and never outlive the frame buffer they came from.
///   Nothing needs ownership.
/// * OCP.1 payloads are contiguous and unescaped. There is no transformation between the
///   wire bytes and the value, so a borrow is always sound — unlike, say, JSON strings
///   with escapes.
///
/// The cost is one lifetime parameter on the trait and on the borrowing types. Callers
/// that do want ownership pay for it explicitly (`OcaString::as_str().into()`, or the
/// `to_vec`/`to_string` helpers behind the `alloc` feature), which keeps the allocation
/// visible at the call site rather than hidden in the codec.
pub trait Decode<'de>: Sized {
    /// Reads one value from `r`, advancing it past the bytes consumed.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] on short input, or a more specific variant when a
    /// declared length, count or enumerant is invalid.
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError>;

    /// Decodes a value from a complete slice, requiring it to be consumed exactly.
    ///
    /// # Errors
    ///
    /// As [`Decode::decode`], plus [`CodecError::TrailingBytes`] if `data` is longer than
    /// the value.
    fn decode_exact(data: &'de [u8]) -> Result<Self, CodecError> {
        let mut r = Reader::new(data);
        let value = Self::decode(&mut r)?;
        r.expect_exhausted()?;
        Ok(value)
    }
}

/// Implements [`Encode`] / [`Decode`] for a fixed-width scalar.
macro_rules! scalar_codec {
    ($ty:ty, $width:expr, $write:ident, $read:ident) => {
        impl Encode for $ty {
            fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
                w.$write(*self)
            }

            fn encoded_len(&self) -> usize {
                $width
            }
        }

        impl<'de> Decode<'de> for $ty {
            fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
                r.$read()
            }
        }
    };
}

// AES70-3 §6.3.2.3 Table 2. Every multi-byte scalar is big-endian; there are no
// exceptions anywhere in OCP.1 (§6.3.1).
scalar_codec!(bool, 1, write_bool, read_bool); // OcaBoolean
scalar_codec!(u8, 1, write_u8, read_u8); // OcaUint8
scalar_codec!(u16, 2, write_u16, read_u16); // OcaUint16
scalar_codec!(u32, 4, write_u32, read_u32); // OcaUint32
scalar_codec!(u64, 8, write_u64, read_u64); // OcaUint64
scalar_codec!(i8, 1, write_i8, read_i8); // OcaInt8
scalar_codec!(i16, 2, write_i16, read_i16); // OcaInt16
scalar_codec!(i32, 4, write_i32, read_i32); // OcaInt32
scalar_codec!(i64, 8, write_i64, read_i64); // OcaInt64
scalar_codec!(f32, 4, write_f32, read_f32); // OcaFloat32
scalar_codec!(f64, 8, write_f64, read_f64); // OcaFloat64

/// A pair marshals as its two members back to back, in declaration order
/// (AES70-3 §6.3.2.2 rule 1). This is the `Ocp1MapItem<K, V>` shape.
impl<A: Encode, B: Encode> Encode for (A, B) {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        self.0.encode(w)?;
        self.1.encode(w)
    }

    fn encoded_len(&self) -> usize {
        self.0.encoded_len() + self.1.encoded_len()
    }
}

impl<'de, A: Decode<'de>, B: Decode<'de>> Decode<'de> for (A, B) {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let a = A::decode(r)?;
        let b = B::decode(r)?;
        Ok((a, b))
    }
}
