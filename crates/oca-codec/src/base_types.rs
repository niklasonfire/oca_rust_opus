//! Blobs, bitstrings, lists, maps and arrays — AES70-3 §6.3.2.3 Table 2.
//!
//! # Two families, one wire format
//!
//! Variable-length containers appear here twice:
//!
//! * an **encoding view** ([`OcaList`], [`OcaMap`], [`OcaArray1D`], …) that borrows a
//!   `&[T]` the caller already has, and
//! * a **decoding view** ([`OcaListRef`], [`OcaMapRef`], [`OcaArray1DRef`], …) that
//!   borrows the *wire bytes* and decodes elements lazily on iteration.
//!
//! The split exists because a `no_std` decoder has nowhere to put `count` decoded `T`s:
//! it cannot build a `&[T]`, and requiring an allocator would break ADR-0001. The
//! decoding views are the honest shape — they cost nothing, validate the whole extent up
//! front, and hand out items one at a time. Both families implement [`Encode`], so a
//! decoded list can be re-emitted verbatim (useful for proxying and for round-trip
//! tests), and under the `alloc` feature the decoding views also offer `to_vec`.

use core::fmt;
use core::marker::PhantomData;

use crate::error::CodecError;
use crate::reader::Reader;
use crate::traits::{Decode, Encode};
use crate::writer::Writer;

// ---------------------------------------------------------------------------------
// Blobs
// ---------------------------------------------------------------------------------

/// An AES70 `OcaBlob`: a `u16` byte count followed by that many raw bytes.
///
/// `OcaNetworkAddress` is an alias of this type (AES70-3 §6.3.2.3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct OcaBlob<'a>(pub &'a [u8]);

/// An AES70 `OcaLongBlob`: a `u32` byte count followed by that many raw bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct OcaLongBlob<'a>(pub &'a [u8]);

macro_rules! blob_type {
    ($name:ident, $prefix:ty, $prefix_bytes:expr, $write:ident, $read:ident) => {
        impl<'a> $name<'a> {
            /// Wraps a byte slice for OCP.1 marshalling.
            #[must_use]
            pub const fn new(bytes: &'a [u8]) -> Self {
                $name(bytes)
            }

            /// The borrowed bytes.
            #[must_use]
            pub const fn as_bytes(&self) -> &'a [u8] {
                self.0
            }

            /// Number of payload bytes.
            #[must_use]
            pub const fn len(&self) -> usize {
                self.0.len()
            }

            /// Returns `true` if the payload is empty.
            #[must_use]
            pub const fn is_empty(&self) -> bool {
                self.0.is_empty()
            }
        }

        impl fmt::Debug for $name<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({} bytes)"), self.0.len())
            }
        }

        impl<'a> From<&'a [u8]> for $name<'a> {
            fn from(value: &'a [u8]) -> Self {
                $name(value)
            }
        }

        impl Encode for $name<'_> {
            fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
                let len =
                    <$prefix>::try_from(self.0.len()).map_err(|_| CodecError::LengthOverflow {
                        count: self.0.len(),
                        limit: <$prefix>::MAX as usize,
                    })?;
                w.$write(len)?;
                w.write_bytes(self.0)
            }

            fn encoded_len(&self) -> usize {
                $prefix_bytes + self.0.len()
            }
        }

        impl<'de> Decode<'de> for $name<'de> {
            fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
                let len = r.$read()? as usize;
                Ok($name(r.read_bytes(len)?))
            }
        }
    };
}

blob_type!(OcaBlob, u16, 2, write_u16, read_u16);
blob_type!(OcaLongBlob, u32, 4, write_u32, read_u32);

/// An AES70 `OcaBlobFixedLen<N>`: exactly `N` raw bytes with **no length prefix**.
///
/// `N` comes from the referencing datatype, never from the wire — `OcaModelGUID`, for
/// instance, is built from `OcaBlobFixedLen(1)`, `(3)` and `(4)`. Owned rather than
/// borrowed, because the length is a compile-time constant and a small `[u8; N]` is
/// cheaper to carry than a slice plus a lifetime.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct OcaBlobFixedLen<const N: usize>(pub [u8; N]);

impl<const N: usize> OcaBlobFixedLen<N> {
    /// Wraps an array for OCP.1 marshalling.
    #[must_use]
    pub const fn new(bytes: [u8; N]) -> Self {
        OcaBlobFixedLen(bytes)
    }

    /// Builds from a slice, which must be exactly `N` bytes long.
    ///
    /// # Errors
    ///
    /// [`CodecError::FixedLengthMismatch`] if `bytes.len() != N`.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, CodecError> {
        let array: [u8; N] = bytes
            .try_into()
            .map_err(|_| CodecError::FixedLengthMismatch {
                expected: N,
                actual: bytes.len(),
            })?;
        Ok(OcaBlobFixedLen(array))
    }

    /// The bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl<const N: usize> Default for OcaBlobFixedLen<N> {
    fn default() -> Self {
        OcaBlobFixedLen([0u8; N])
    }
}

impl<const N: usize> fmt::Debug for OcaBlobFixedLen<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OcaBlobFixedLen<{N}>({:?})", self.0)
    }
}

impl<const N: usize> Encode for OcaBlobFixedLen<N> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_bytes(&self.0)
    }

    fn encoded_len(&self) -> usize {
        N
    }
}

impl<'de, const N: usize> Decode<'de> for OcaBlobFixedLen<N> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        OcaBlobFixedLen::from_slice(r.read_bytes(N)?)
    }
}

// ---------------------------------------------------------------------------------
// Bit containers
// ---------------------------------------------------------------------------------

/// An AES70 `OcaBitstring`: a `u16` **bit** count followed by `ceil(bits / 8)` bytes.
///
/// Bit `i` lives in byte `i / 8` at mask `0x80 >> (i % 8)` — **MSB first**, the opposite
/// of the convention most bitfield libraries use (AES70-3 §6.3.2.3, and
/// `.reference/AES70.js/src/OCP1/OcaBitstring.js`). Trailing bits of the last byte are
/// unused and are written as zero.
///
/// Borrows the packed bytes; use [`BitstringBuf`] to build one without an allocator.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct OcaBitstring<'a> {
    bits: u16,
    data: &'a [u8],
}

/// Number of bytes needed to pack `bits` bits.
#[must_use]
pub const fn bitstring_bytes(bits: u16) -> usize {
    (bits as usize).div_ceil(8)
}

impl<'a> OcaBitstring<'a> {
    /// The empty bitstring.
    pub const EMPTY: OcaBitstring<'static> = OcaBitstring { bits: 0, data: &[] };

    /// Wraps a packed byte buffer holding `bits` bits.
    ///
    /// # Errors
    ///
    /// [`CodecError::FixedLengthMismatch`] unless `data.len() == ceil(bits / 8)`.
    pub fn new(bits: u16, data: &'a [u8]) -> Result<Self, CodecError> {
        let expected = bitstring_bytes(bits);
        if data.len() != expected {
            return Err(CodecError::FixedLengthMismatch {
                expected,
                actual: data.len(),
            });
        }
        Ok(OcaBitstring { bits, data })
    }

    /// Number of bits.
    #[must_use]
    pub const fn bits(&self) -> u16 {
        self.bits
    }

    /// Returns `true` if there are no bits.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.bits == 0
    }

    /// The packed bytes, MSB-first within each byte.
    #[must_use]
    pub const fn as_bytes(&self) -> &'a [u8] {
        self.data
    }

    /// Reads bit `index`, or `None` if it is out of range.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<bool> {
        if index >= usize::from(self.bits) {
            return None;
        }
        let byte = *self.data.get(index / 8)?;
        Some(byte & (0x80u8 >> (index % 8)) != 0)
    }

    /// Iterates the bits from index 0 upwards.
    #[must_use]
    pub fn iter(&self) -> BitstringIter<'a> {
        BitstringIter {
            inner: *self,
            index: 0,
        }
    }
}

impl fmt::Debug for OcaBitstring<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OcaBitstring[")?;
        for bit in self.iter() {
            f.write_str(if bit { "1" } else { "0" })?;
        }
        f.write_str("]")
    }
}

impl<'a> IntoIterator for OcaBitstring<'a> {
    type Item = bool;
    type IntoIter = BitstringIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Iterator over the bits of an [`OcaBitstring`], index 0 first.
#[derive(Debug, Clone)]
pub struct BitstringIter<'a> {
    inner: OcaBitstring<'a>,
    index: usize,
}

impl Iterator for BitstringIter<'_> {
    type Item = bool;

    fn next(&mut self) -> Option<bool> {
        let bit = self.inner.get(self.index)?;
        self.index += 1;
        Some(bit)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = usize::from(self.inner.bits).saturating_sub(self.index);
        (left, Some(left))
    }
}

impl ExactSizeIterator for BitstringIter<'_> {}

impl Encode for OcaBitstring<'_> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u16(self.bits)?;
        w.write_bytes(self.data)
    }

    fn encoded_len(&self) -> usize {
        2 + self.data.len()
    }
}

impl<'de> Decode<'de> for OcaBitstring<'de> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let bits = r.read_u16()?;
        let data = r.read_bytes(bitstring_bytes(bits))?;
        OcaBitstring::new(bits, data)
    }
}

/// A fixed-capacity builder for an [`OcaBitstring`], for use without an allocator.
///
/// `N` is the capacity in **bytes**, so it holds up to `8 * N` bits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BitstringBuf<const N: usize> {
    bits: u16,
    data: [u8; N],
}

impl<const N: usize> Default for BitstringBuf<N> {
    fn default() -> Self {
        BitstringBuf {
            bits: 0,
            data: [0u8; N],
        }
    }
}

impl<const N: usize> BitstringBuf<N> {
    /// Creates a builder holding `bits` bits, all clear.
    ///
    /// # Errors
    ///
    /// [`CodecError::FixedLengthMismatch`] if `bits` needs more than `N` bytes.
    pub fn new(bits: u16) -> Result<Self, CodecError> {
        let needed = bitstring_bytes(bits);
        if needed > N {
            return Err(CodecError::FixedLengthMismatch {
                expected: needed,
                actual: N,
            });
        }
        Ok(BitstringBuf {
            bits,
            data: [0u8; N],
        })
    }

    /// Sets or clears bit `index`.
    ///
    /// # Errors
    ///
    /// [`CodecError::FixedLengthMismatch`] if `index` is beyond the declared bit count.
    pub fn set(&mut self, index: usize, value: bool) -> Result<(), CodecError> {
        if index >= usize::from(self.bits) {
            return Err(CodecError::FixedLengthMismatch {
                expected: usize::from(self.bits),
                actual: index,
            });
        }
        let mask = 0x80u8 >> (index % 8);
        let byte = &mut self.data[index / 8];
        if value {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
        Ok(())
    }

    /// Borrows the contents as an [`OcaBitstring`] ready to encode.
    #[must_use]
    pub fn as_bitstring(&self) -> OcaBitstring<'_> {
        OcaBitstring {
            bits: self.bits,
            data: self.data.split_at(bitstring_bytes(self.bits)).0,
        }
    }
}

/// An AES70 `OcaBitSet16`: sixteen flags marshalled as one big-endian `u16`.
///
/// AES70.js aliases this straight to `OcaUint16` (`src/OCP1/OcaBitSet16.js`), and
/// AES70-3 §6.3.2.3 says only "16-bit unsigned integer". Neither states which end bit 0
/// lives at, so [`OcaBitSet16::get`] is documented as counting from the least-significant
/// bit — the natural reading of "unsigned integer" and what SwiftOCA does. Callers whose
/// datatype numbers bits the other way should use [`OcaBitSet16::bits`] directly.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct OcaBitSet16(pub u16);

impl OcaBitSet16 {
    /// All flags clear.
    pub const EMPTY: OcaBitSet16 = OcaBitSet16(0);

    /// Wraps a raw `u16`.
    #[must_use]
    pub const fn new(bits: u16) -> Self {
        OcaBitSet16(bits)
    }

    /// The raw `u16`.
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// Reads bit `index`, counting from the least-significant bit. `None` if `index > 15`.
    #[must_use]
    pub const fn get(self, index: u32) -> Option<bool> {
        if index > 15 {
            return None;
        }
        Some(self.0 & (1u16 << index) != 0)
    }

    /// Returns a copy with bit `index` set or cleared. No-op if `index > 15`.
    #[must_use]
    pub const fn with(self, index: u32, value: bool) -> Self {
        if index > 15 {
            return self;
        }
        let mask = 1u16 << index;
        OcaBitSet16(if value { self.0 | mask } else { self.0 & !mask })
    }
}

impl fmt::Debug for OcaBitSet16 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OcaBitSet16({:#018b})", self.0)
    }
}

impl Encode for OcaBitSet16 {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u16(self.0)
    }

    fn encoded_len(&self) -> usize {
        2
    }
}

impl<'de> Decode<'de> for OcaBitSet16 {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        Ok(OcaBitSet16(r.read_u16()?))
    }
}

// ---------------------------------------------------------------------------------
// Sequences — encoding views
// ---------------------------------------------------------------------------------

/// A slice marshalled with a count prefix `PREFIX` bytes wide (2 or 4).
///
/// Use the aliases [`OcaList`], [`OcaList32`], [`OcaMap`] and [`OcaMultiMap`] rather than
/// naming this directly.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PrefixedSlice<'a, T, const PREFIX: usize>(pub &'a [T]);

/// An AES70 `OcaList<T>`: a `u16` element count followed by the elements.
///
/// An empty list is a bare `0x0000`, never omitted (AES70-3 §6.3.2.4).
pub type OcaList<'a, T> = PrefixedSlice<'a, T, 2>;

/// An AES70 `OcaList32<T>`: a `u32` element count followed by the elements.
pub type OcaList32<'a, T> = PrefixedSlice<'a, T, 4>;

/// An AES70 `OcaMap<K, V>`: a `u16` pair count followed by `Key‖Value` pairs.
///
/// A slice of pairs rather than a map type, because `no_std` has no map and the wire
/// format is an ordered sequence anyway. AES70.js rejects a decoded map containing a
/// duplicate key; this crate reports pairs in wire order and leaves that policy to the
/// caller, who knows whether `K` is even comparable.
pub type OcaMap<'a, K, V> = PrefixedSlice<'a, (K, V), 2>;

/// An AES70 `OcaMultiMap<K, V>`: **byte-identical** to [`OcaMap`].
///
/// The `u16` counts total pairs, not distinct keys, and duplicate keys are meaningful
/// rather than an error (AES70-3 §6.3.2.3).
pub type OcaMultiMap<'a, K, V> = PrefixedSlice<'a, (K, V), 2>;

impl<'a, T, const PREFIX: usize> PrefixedSlice<'a, T, PREFIX> {
    /// Wraps a slice for OCP.1 marshalling.
    #[must_use]
    pub const fn new(items: &'a [T]) -> Self {
        PrefixedSlice(items)
    }

    /// The borrowed elements.
    #[must_use]
    pub const fn as_slice(&self) -> &'a [T] {
        self.0
    }

    /// Number of elements.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` if there are no elements.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T: fmt::Debug, const PREFIX: usize> fmt::Debug for PrefixedSlice<'_, T, PREFIX> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PrefixedSlice<{PREFIX}>")?;
        f.debug_list().entries(self.0.iter()).finish()
    }
}

/// Writes a count using a 2- or 4-byte big-endian prefix.
fn write_count<W: Writer + ?Sized>(
    w: &mut W,
    count: usize,
    prefix: usize,
) -> Result<(), CodecError> {
    if prefix == 2 {
        let n = u16::try_from(count).map_err(|_| CodecError::LengthOverflow {
            count,
            limit: u16::MAX as usize,
        })?;
        w.write_u16(n)
    } else {
        let n = u32::try_from(count).map_err(|_| CodecError::LengthOverflow {
            count,
            limit: u32::MAX as usize,
        })?;
        w.write_u32(n)
    }
}

/// Reads a count written by [`write_count`].
fn read_count(r: &mut Reader<'_>, prefix: usize) -> Result<usize, CodecError> {
    if prefix == 2 {
        Ok(usize::from(r.read_u16()?))
    } else {
        usize::try_from(r.read_u32()?).map_err(|_| CodecError::Truncated {
            needed: usize::MAX,
            available: r.remaining(),
        })
    }
}

impl<T: Encode, const PREFIX: usize> Encode for PrefixedSlice<'_, T, PREFIX> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        write_count(w, self.0.len(), PREFIX)?;
        for item in self.0 {
            item.encode(w)?;
        }
        Ok(())
    }

    fn encoded_len(&self) -> usize {
        PREFIX + self.0.iter().map(Encode::encoded_len).sum::<usize>()
    }
}

/// An AES70 `OcaArray1D<T>`: `N` elements back to back with **no length prefix**.
///
/// `N` is never on the wire; it comes from the enclosing size field (`PduSize`,
/// `CommandSize`, `NotificationSize`) or from the method signature in `[AES70-2]`.
/// Decoding therefore always happens inside a bounded [`Reader`] — see
/// [`OcaArray1DRef`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct OcaArray1D<'a, T>(pub &'a [T]);

impl<'a, T> OcaArray1D<'a, T> {
    /// Wraps a slice for OCP.1 marshalling.
    #[must_use]
    pub const fn new(items: &'a [T]) -> Self {
        OcaArray1D(items)
    }

    /// The borrowed elements.
    #[must_use]
    pub const fn as_slice(&self) -> &'a [T] {
        self.0
    }

    /// Number of elements.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` if there are no elements.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T: fmt::Debug> fmt::Debug for OcaArray1D<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.iter()).finish()
    }
}

impl<T: Encode> Encode for OcaArray1D<'_, T> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        for item in self.0 {
            item.encode(w)?;
        }
        Ok(())
    }

    fn encoded_len(&self) -> usize {
        self.0.iter().map(Encode::encoded_len).sum()
    }
}

// ---------------------------------------------------------------------------------
// Sequences — decoding views
// ---------------------------------------------------------------------------------

/// A count-prefixed sequence decoded in place: the elements stay as wire bytes and are
/// produced lazily by [`PrefixedSeq::iter`].
///
/// Decoding validates the whole extent — every element is walked once to find where the
/// sequence ends — so iteration cannot desynchronise the outer reader.
#[derive(Clone, Copy)]
pub struct PrefixedSeq<'de, T, const PREFIX: usize> {
    count: usize,
    data: &'de [u8],
    _item: PhantomData<fn() -> T>,
}

/// Decoded form of [`OcaList`].
pub type OcaListRef<'de, T> = PrefixedSeq<'de, T, 2>;
/// Decoded form of [`OcaList32`].
pub type OcaList32Ref<'de, T> = PrefixedSeq<'de, T, 4>;
/// Decoded form of [`OcaMap`]; yields `(K, V)` pairs in wire order.
pub type OcaMapRef<'de, K, V> = PrefixedSeq<'de, (K, V), 2>;
/// Decoded form of [`OcaMultiMap`]; yields `(K, V)` pairs in wire order, keys may repeat.
pub type OcaMultiMapRef<'de, K, V> = PrefixedSeq<'de, (K, V), 2>;

impl<'de, T, const PREFIX: usize> PrefixedSeq<'de, T, PREFIX> {
    /// Number of elements.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Returns `true` if there are no elements.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The element bytes, excluding the count prefix.
    #[must_use]
    pub const fn as_bytes(&self) -> &'de [u8] {
        self.data
    }

    /// Iterates the elements, decoding each on demand.
    #[must_use]
    pub fn iter(&self) -> SeqIter<'de, T> {
        SeqIter {
            reader: Reader::new(self.data),
            left: self.count,
            _item: PhantomData,
        }
    }

    /// Collects the elements into a `Vec`.
    ///
    /// # Errors
    ///
    /// As [`Decode::decode`] for the element type.
    #[cfg(feature = "alloc")]
    pub fn to_vec(&self) -> Result<alloc::vec::Vec<T>, CodecError>
    where
        T: Decode<'de>,
    {
        let mut out = alloc::vec::Vec::with_capacity(self.count);
        for item in self.iter() {
            out.push(item?);
        }
        Ok(out)
    }
}

impl<T, const PREFIX: usize> fmt::Debug for PrefixedSeq<'_, T, PREFIX> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PrefixedSeq<{PREFIX}>({} items, {} bytes)",
            self.count,
            self.data.len()
        )
    }
}

impl<'de, T: Decode<'de>, const PREFIX: usize> Decode<'de> for PrefixedSeq<'de, T, PREFIX> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let count = read_count(r, PREFIX)?;
        // Every OCP.1 element type occupies at least one byte, so a count larger than the
        // bytes remaining is a lie. Rejecting it here bounds the walk below to O(input)
        // and stops a 4-billion-element header from becoming a denial of service.
        if count > r.remaining() {
            return Err(CodecError::Truncated {
                needed: count,
                available: r.remaining(),
            });
        }
        let mut probe = Reader::new(r.peek_rest());
        for _ in 0..count {
            T::decode(&mut probe)?;
        }
        let data = r.read_bytes(probe.position())?;
        Ok(PrefixedSeq {
            count,
            data,
            _item: PhantomData,
        })
    }
}

impl<T, const PREFIX: usize> Encode for PrefixedSeq<'_, T, PREFIX> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        write_count(w, self.count, PREFIX)?;
        w.write_bytes(self.data)
    }

    fn encoded_len(&self) -> usize {
        PREFIX + self.data.len()
    }
}

/// An [`OcaArray1D`] decoded in place: consumes everything left in its reader.
///
/// Because the type carries no count, `decode` takes the reader's *entire* remainder.
/// Always give it a bounded sub-reader ([`Reader::split`]).
#[derive(Clone, Copy)]
pub struct OcaArray1DRef<'de, T> {
    data: &'de [u8],
    _item: PhantomData<fn() -> T>,
}

impl<'de, T> OcaArray1DRef<'de, T> {
    /// Wraps a byte range that holds the array's elements and nothing else.
    #[must_use]
    pub const fn new(data: &'de [u8]) -> Self {
        OcaArray1DRef {
            data,
            _item: PhantomData,
        }
    }

    /// The raw element bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &'de [u8] {
        self.data
    }

    /// Returns `true` if the array occupies no bytes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Iterates the elements, decoding until the bytes run out.
    #[must_use]
    pub fn iter(&self) -> RestIter<'de, T> {
        RestIter {
            reader: Reader::new(self.data),
            _item: PhantomData,
        }
    }
}

impl<T> fmt::Debug for OcaArray1DRef<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OcaArray1DRef({} bytes)", self.data.len())
    }
}

impl<'de, T> Decode<'de> for OcaArray1DRef<'de, T> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        Ok(OcaArray1DRef::new(r.read_rest()))
    }
}

impl<T> Encode for OcaArray1DRef<'_, T> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_bytes(self.data)
    }

    fn encoded_len(&self) -> usize {
        self.data.len()
    }
}

/// Iterator over a [`PrefixedSeq`]'s elements.
#[derive(Debug, Clone)]
pub struct SeqIter<'de, T> {
    reader: Reader<'de>,
    left: usize,
    _item: PhantomData<fn() -> T>,
}

impl<'de, T: Decode<'de>> Iterator for SeqIter<'de, T> {
    type Item = Result<T, CodecError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        Some(T::decode(&mut self.reader))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl<'de, T: Decode<'de>> ExactSizeIterator for SeqIter<'de, T> {}

/// Iterator over an [`OcaArray1DRef`]'s elements. Ends when the bytes are exhausted.
#[derive(Debug, Clone)]
pub struct RestIter<'de, T> {
    reader: Reader<'de>,
    _item: PhantomData<fn() -> T>,
}

impl<'de, T: Decode<'de>> Iterator for RestIter<'de, T> {
    type Item = Result<T, CodecError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.reader.is_empty() {
            return None;
        }
        Some(T::decode(&mut self.reader))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_round_trip() {
        let mut buf = [0u8; 16];
        let bytes = OcaBlob(b"\x01\x02\x03").encode_to_slice(&mut buf).unwrap();
        assert_eq!(bytes, b"\x00\x03\x01\x02\x03");
        assert_eq!(
            OcaBlob::decode_exact(bytes).unwrap().as_bytes(),
            b"\x01\x02\x03"
        );
    }

    #[test]
    fn empty_list_is_two_zero_bytes() {
        let mut buf = [0u8; 8];
        let empty: [u32; 0] = [];
        let bytes = OcaList::new(&empty).encode_to_slice(&mut buf).unwrap();
        assert_eq!(bytes, b"\x00\x00");
        let decoded: OcaListRef<'_, u32> = OcaListRef::decode_exact(bytes).unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn oca_counter_worked_example() {
        // AES70-3 §6.3.2.4: { ID: 3, Value: 100, InitialValue: 0, Role: "Errors",
        // Notifiers: [] } marshals to 28 bytes.
        use crate::string::OcaString;
        let mut buf = [0u8; 64];
        let mut w = crate::writer::SliceWriter::new(&mut buf);
        3u16.encode(&mut w).unwrap();
        100u64.encode(&mut w).unwrap();
        0u64.encode(&mut w).unwrap();
        OcaString("Errors").encode(&mut w).unwrap();
        let empty: [u32; 0] = [];
        OcaList::new(&empty).encode(&mut w).unwrap();
        assert_eq!(
            w.written(),
            b"\x00\x03\x00\x00\x00\x00\x00\x00\x00\x64\
              \x00\x00\x00\x00\x00\x00\x00\x00\
              \x00\x06Errors\x00\x00"
        );
        assert_eq!(w.len(), 28);
    }

    #[test]
    fn map_and_multimap_are_byte_identical() {
        let pairs = [(1u16, 10u32), (2u16, 20u32)];
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        let map = OcaMap::new(&pairs).encode_to_slice(&mut a).unwrap();
        let multi = OcaMultiMap::new(&pairs).encode_to_slice(&mut b).unwrap();
        assert_eq!(map, multi);
        assert_eq!(
            map,
            b"\x00\x02\x00\x01\x00\x00\x00\x0a\x00\x02\x00\x00\x00\x14"
        );
    }

    #[test]
    fn absurd_count_is_rejected_immediately() {
        // u16 count of 0xffff with two bytes of payload.
        let err = OcaListRef::<u32>::decode_exact(&[0xff, 0xff, 0x00, 0x00]).unwrap_err();
        assert!(matches!(err, CodecError::Truncated { .. }));
    }

    #[test]
    fn bitstring_msb_first() {
        // Bit 0 is the MSB of byte 0.
        let bs = OcaBitstring::new(3, &[0b1010_0000]).unwrap();
        assert_eq!(bs.get(0), Some(true));
        assert_eq!(bs.get(1), Some(false));
        assert_eq!(bs.get(2), Some(true));
        assert_eq!(bs.get(3), None);
        let mut buf = [0u8; 8];
        assert_eq!(bs.encode_to_slice(&mut buf).unwrap(), &[0x00, 0x03, 0xa0]);
    }

    #[test]
    fn bitstring_builder() {
        let mut b = BitstringBuf::<2>::new(9).unwrap();
        b.set(0, true).unwrap();
        b.set(8, true).unwrap();
        assert!(b.set(9, true).is_err());
        let bs = b.as_bitstring();
        assert_eq!(bs.as_bytes(), &[0b1000_0000, 0b1000_0000]);
        assert_eq!(bs.bits(), 9);
    }

    #[test]
    fn bitstring_length_is_derived_not_trusted() {
        // 17 bits => 3 bytes.
        assert_eq!(bitstring_bytes(17), 3);
        assert!(OcaBitstring::decode_exact(&[0x00, 0x11, 0x00, 0x00]).is_err());
        assert!(OcaBitstring::decode_exact(&[0x00, 0x11, 0x00, 0x00, 0x00]).is_ok());
    }

    #[test]
    fn fixed_blob_has_no_prefix() {
        let v = OcaBlobFixedLen::<4>::new([1, 2, 3, 4]);
        let mut buf = [0u8; 8];
        assert_eq!(v.encode_to_slice(&mut buf).unwrap(), &[1, 2, 3, 4]);
        assert_eq!(
            OcaBlobFixedLen::<4>::decode_exact(&[1, 2, 3, 4]).unwrap(),
            v
        );
        assert!(OcaBlobFixedLen::<4>::decode_exact(&[1, 2, 3]).is_err());
    }

    #[test]
    fn array1d_has_no_prefix() {
        let items = [1u16, 2, 3];
        let mut buf = [0u8; 16];
        let bytes = OcaArray1D::new(&items).encode_to_slice(&mut buf).unwrap();
        assert_eq!(bytes, &[0, 1, 0, 2, 0, 3]);
        let decoded: OcaArray1DRef<'_, u16> = OcaArray1DRef::decode_exact(bytes).unwrap();
        let mut got = [0u16; 3];
        let mut n = 0;
        for item in decoded.iter() {
            got[n] = item.unwrap();
            n += 1;
        }
        assert_eq!(n, 3);
        assert_eq!(got, [1, 2, 3]);
    }

    #[test]
    fn bitset16_bits() {
        let s = OcaBitSet16::EMPTY.with(0, true).with(15, true);
        assert_eq!(s.bits(), 0x8001);
        assert_eq!(s.get(0), Some(true));
        assert_eq!(s.get(1), Some(false));
        assert_eq!(s.get(15), Some(true));
        assert_eq!(s.get(16), None);
    }
}
