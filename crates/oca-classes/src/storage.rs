//! Owned, allocation-free property storage for generated classes.
//!
//! `oca-codec`'s decoding types *borrow* from the frame buffer ([`OcaString`] is a
//! `&'de str`), which is exactly right for a parameter that lives for one command and
//! wrong for a property that outlives it. A class that stores `Label` needs to own the
//! bytes, and ADR-0001 forbids reaching for `String`.
//!
//! So: two fixed-capacity containers, [`Text`] and [`List`], both `Copy`, both
//! `no_std`-clean, both [`Encode`]d exactly as their AES70 counterparts. Capacity is a
//! const generic, so a device that needs a 200-byte device name and one that needs a
//! 16-byte role pay for what they use and nothing more.
//!
//! The `decode_*` helpers exist because the generated setters want one expression, not a
//! loop, and because collapsing a capacity overflow into
//! [`MethodError::OUT_OF_RANGE`](oca_core::MethodError::OUT_OF_RANGE) in one place keeps
//! that decision reviewable.

use core::fmt;

use oca_codec::{CodecError, Decode, Encode, OcaListRef, OcaString, Reader, Writer};
use oca_core::MethodError;

/// The capacity generated classes use for a general-purpose `OcaString` property.
///
/// `tools/generate_classes.py` emits this path, not the number, wherever a class did
/// not override the capacity — so `crates/oca-classes/src/generated/objects.rs` reads
/// `Text<{ DEFAULT_TEXT_CAPACITY }>` and changing the value here changes every such
/// property. A class that *does* override it (`ClassSpec.capacities`) emits a literal
/// instead, so a deliberate deviation reads as one.
///
/// Downstream code should read the per-class `<PROPERTY>_CAPACITY` associated const
/// (e.g. [`OcaDeviceManager::DEVICE_NAME_CAPACITY`](crate::OcaDeviceManager::DEVICE_NAME_CAPACITY))
/// rather than this default, since only the former survives an override.
pub const DEFAULT_TEXT_CAPACITY: usize = 64;

/// The capacity generated classes use for an element of a string list.
///
/// Substituted by path exactly as [`DEFAULT_TEXT_CAPACITY`]; the per-element const is
/// `<PROPERTY>_ITEM_CAPACITY`.
pub const DEFAULT_ITEM_TEXT_CAPACITY: usize = 32;

/// The element capacity generated classes use for a list property.
///
/// Substituted by path exactly as [`DEFAULT_TEXT_CAPACITY`].
pub const DEFAULT_LIST_CAPACITY: usize = 16;

/// An owned UTF-8 string of at most `N` bytes, marshalled as an `OcaString`.
///
/// Never panics and never truncates mid-codepoint: [`Text::try_from_str`] refuses an
/// oversized input rather than cutting it, because a truncated UTF-8 sequence would make
/// [`Text::as_str`] unrepresentable.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

/// The input did not fit a fixed-capacity container.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CapacityError {
    /// How much the value needed.
    pub needed: usize,
    /// How much the container has.
    pub capacity: usize,
}

impl fmt::Display for CapacityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "needs {} but capacity is {}", self.needed, self.capacity)
    }
}

impl core::error::Error for CapacityError {}

impl<const N: usize> Text<N> {
    /// The empty string.
    pub const EMPTY: Text<N> = Text {
        bytes: [0u8; N],
        len: 0,
    };

    /// Copies `value`, or reports [`CapacityError`] if it needs more than `N` bytes.
    ///
    /// # Errors
    ///
    /// [`CapacityError`] when `value.len() > N`.
    pub const fn try_from_str(value: &str) -> Result<Text<N>, CapacityError> {
        let src = value.as_bytes();
        if src.len() > N {
            return Err(CapacityError {
                needed: src.len(),
                capacity: N,
            });
        }
        let mut bytes = [0u8; N];
        let mut i = 0;
        while i < src.len() {
            bytes[i] = src[i];
            i += 1;
        }
        Ok(Text {
            bytes,
            len: src.len(),
        })
    }

    /// Copies `value`.
    ///
    /// # Panics
    ///
    /// If `value` needs more than `N` bytes. Const-evaluable, so a `const` initialiser
    /// with an oversized literal fails to compile rather than at run time. Use
    /// [`Text::try_from_str`] for anything that came off the wire.
    #[must_use]
    pub const fn new(value: &str) -> Text<N> {
        match Text::try_from_str(value) {
            Ok(text) => text,
            Err(_) => panic!("string exceeds Text capacity"),
        }
    }

    /// The stored string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // The buffer only ever receives whole `&str` values, so this cannot fail; the
        // fallback keeps the method total rather than relying on that invariant.
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    /// Length in UTF-8 bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if the string is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// A borrowed view for marshalling into a struct field that wants an [`OcaString`].
    #[must_use]
    pub fn as_oca_string(&self) -> OcaString<'_> {
        OcaString(self.as_str())
    }
}

impl<const N: usize> Default for Text<N> {
    fn default() -> Self {
        Text::EMPTY
    }
}

impl<const N: usize> fmt::Debug for Text<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl<const N: usize> fmt::Display for Text<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<const N: usize> TryFrom<&str> for Text<N> {
    type Error = CapacityError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Text::try_from_str(value)
    }
}

/// Marshalled exactly as an `OcaString`: a `u16` **codepoint** count, then UTF-8 bytes.
impl<const N: usize> Encode for Text<N> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        self.as_oca_string().encode(w)
    }

    fn encoded_len(&self) -> usize {
        self.as_oca_string().encoded_len()
    }
}

/// A fixed-capacity sequence of `N` `T`s, marshalled as an AES70 `OcaList<T>`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct List<T, const N: usize> {
    items: [T; N],
    len: usize,
}

impl<T: Copy + Default, const N: usize> List<T, N> {
    /// An empty list.
    #[must_use]
    pub fn new() -> List<T, N> {
        List {
            items: [T::default(); N],
            len: 0,
        }
    }

    /// Appends `item`.
    ///
    /// # Errors
    ///
    /// [`CapacityError`] if the list already holds `N` elements.
    pub fn push(&mut self, item: T) -> Result<(), CapacityError> {
        if self.len == N {
            return Err(CapacityError {
                needed: N + 1,
                capacity: N,
            });
        }
        self.items[self.len] = item;
        self.len += 1;
        Ok(())
    }

    /// Empties the list.
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

impl<T, const N: usize> List<T, N> {
    /// The stored elements.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.items[..self.len]
    }

    /// Number of elements.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if the list is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The element at `index`, or `None`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&T> {
        self.as_slice().get(index)
    }
}

impl<T: Copy + Default, const N: usize> Default for List<T, N> {
    fn default() -> Self {
        List::new()
    }
}

impl<T: fmt::Debug, const N: usize> fmt::Debug for List<T, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.as_slice()).finish()
    }
}

/// `u16` element count, then the elements — an AES70 `OcaList<T>`.
impl<T: Encode, const N: usize> Encode for List<T, N> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        let count = u16::try_from(self.len).map_err(|_| CodecError::LengthOverflow {
            count: self.len,
            limit: u16::MAX as usize,
        })?;
        w.write_u16(count)?;
        for item in self.as_slice() {
            item.encode(w)?;
        }
        Ok(())
    }

    fn encoded_len(&self) -> usize {
        2 + self
            .as_slice()
            .iter()
            .map(Encode::encoded_len)
            .sum::<usize>()
    }
}

/// Decodes an `OcaString` parameter into owned storage.
///
/// # Errors
///
/// [`MethodError::PARAMETER_ERROR`] or [`MethodError::BAD_FORMAT`] for a malformed string,
/// [`MethodError::OUT_OF_RANGE`] for one longer than `N` bytes — the property exists, the
/// value does not fit it, which is what `ParameterOutOfRange` (7) means.
pub fn decode_text<const N: usize>(params: &mut Reader<'_>) -> Result<Text<N>, MethodError> {
    let value = OcaString::decode(params)?;
    Text::try_from_str(value.as_str()).map_err(|_| MethodError::OUT_OF_RANGE)
}

/// Decodes an `OcaList<OcaString>` parameter into owned storage.
///
/// # Errors
///
/// As [`decode_text`], plus [`MethodError::OUT_OF_RANGE`] if the list holds more than `M`
/// elements.
pub fn decode_text_list<const N: usize, const M: usize>(
    params: &mut Reader<'_>,
) -> Result<List<Text<N>, M>, MethodError> {
    let seq = OcaListRef::<OcaString<'_>>::decode(params)?;
    let mut out = List::new();
    for item in seq.iter() {
        let text = Text::try_from_str(item?.as_str()).map_err(|_| MethodError::OUT_OF_RANGE)?;
        out.push(text).map_err(|_| MethodError::OUT_OF_RANGE)?;
    }
    Ok(out)
}

/// Decodes an `OcaList<T>` of a `Copy` scalar into owned storage.
///
/// # Errors
///
/// As [`decode_text_list`].
pub fn decode_scalar_list<T, const M: usize>(
    params: &mut Reader<'_>,
) -> Result<List<T, M>, MethodError>
where
    T: Copy + Default + for<'de> Decode<'de>,
{
    let seq = OcaListRef::<T>::decode(params)?;
    let mut out = List::new();
    for item in seq.iter() {
        out.push(item?).map_err(|_| MethodError::OUT_OF_RANGE)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_encodes_as_an_oca_string() {
        let text = Text::<16>::new("Gain");
        let mut buf = [0u8; 16];
        assert_eq!(text.encode_to_slice(&mut buf).unwrap(), b"\x00\x04Gain");
        assert_eq!(text.as_str(), "Gain");
        assert_eq!(text.len(), 4);
        assert!(Text::<3>::try_from_str("Gain").is_err());
        assert!(Text::<16>::EMPTY.is_empty());
    }

    #[test]
    fn text_counts_codepoints_not_bytes() {
        // "Kanäle" is 6 codepoints in 7 UTF-8 bytes; the prefix must say 6.
        let text = Text::<16>::new("Kanäle");
        let mut buf = [0u8; 32];
        let wire = text.encode_to_slice(&mut buf).unwrap();
        assert_eq!(&wire[..2], &[0x00, 0x06]);
        assert_eq!(wire.len(), 2 + 7);
    }

    #[test]
    fn list_encodes_a_count_prefix() {
        let mut list = List::<u16, 4>::new();
        list.push(7).unwrap();
        list.push(9).unwrap();
        let mut buf = [0u8; 16];
        assert_eq!(
            list.encode_to_slice(&mut buf).unwrap(),
            &[0x00, 0x02, 0x00, 0x07, 0x00, 0x09]
        );
        assert_eq!(list.as_slice(), &[7, 9]);
        assert_eq!(list.get(1), Some(&9));
        assert_eq!(list.encoded_len(), 6);
    }

    #[test]
    fn list_refuses_to_overflow() {
        let mut list = List::<bool, 1>::new();
        list.push(true).unwrap();
        assert_eq!(
            list.push(false),
            Err(CapacityError {
                needed: 2,
                capacity: 1
            })
        );
        list.clear();
        assert!(list.is_empty());
    }

    #[test]
    fn decoders_map_overflow_to_out_of_range() {
        let mut r = Reader::new(b"\x00\x04Gain");
        assert_eq!(decode_text::<16>(&mut r).unwrap().as_str(), "Gain");

        let mut r = Reader::new(b"\x00\x04Gain");
        assert_eq!(
            decode_text::<2>(&mut r).unwrap_err(),
            MethodError::OUT_OF_RANGE
        );

        let mut r = Reader::new(b"\x00\x02\x00\x01A\x00\x01B");
        let list = decode_text_list::<4, 4>(&mut r).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list.get(0).unwrap().as_str(), "A");

        let mut r = Reader::new(b"\x00\x02\x01\x00");
        let flags = decode_scalar_list::<bool, 4>(&mut r).unwrap();
        assert_eq!(flags.as_slice(), &[true, false]);

        let mut r = Reader::new(b"\x00\x02\x01\x00");
        assert_eq!(
            decode_scalar_list::<bool, 1>(&mut r).unwrap_err(),
            MethodError::OUT_OF_RANGE
        );
    }
}
