//! Comparing and replacing externally supplied property values.

#[cfg(feature = "alloc")]
use alloc::boxed::Box;

use oca_codec::{CodecError, Encode, SliceWriter, Writer};
use oca_types::{ONo, PropertyId};

use crate::MethodError;

/// Encodes the new local value into the event buffer and stores it if its wire value changed.
///
/// Generated object implementations use this after validating the property type and bounds.
/// Without a local writer, returns false. A marshalling error leaves the field untouched.
///
/// # Errors
///
/// A value or buffer encoding error.
#[doc(hidden)]
pub fn replace_property_value<T: Encode>(
    field: &mut T,
    value: T,
    local: Option<&mut SliceWriter<'_>>,
) -> Result<bool, MethodError> {
    let Some(out) = local else { return Ok(false) };
    let start = out.len();
    value.encode(out)?;
    if encoding_matches(&out.written()[start..], |out| field.encode(out))? {
        return Ok(false);
    }
    *field = value;
    Ok(true)
}

pub(crate) fn encoding_matches<E>(
    value: &[u8],
    encode: impl FnOnce(&mut dyn Writer) -> Result<(), E>,
) -> Result<bool, E> {
    struct Compare<'a>(Option<&'a [u8]>);

    impl Writer for Compare<'_> {
        fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError> {
            self.0 = self.0.and_then(|rest| rest.strip_prefix(bytes));
            Ok(())
        }
    }

    let mut compare = Compare(Some(value));
    encode(&mut compare)?;
    Ok(compare.0.is_some_and(<[u8]>::is_empty))
}

// Packed so scalar values leave room for larger collections. Values are kept exactly,
// since a hash collision would silently suppress a real change.
const MAX_BACKED_VALUES: usize = 32;
const MAX_BACKED_BYTES: usize = 2048;

type PropertyKey = (ONo, PropertyId);

#[derive(Clone, Copy, Debug)]
struct Entry {
    key: PropertyKey,
    len: u16,
}

/// Optional storage for suppressing duplicate external changes to backed properties.
///
/// Supply it to [`ObjectTree::set_backings_with_cache`](crate::ObjectTree::set_backings_with_cache).
/// It holds up to 32 entries sharing 2,048 encoded bytes. Changes are still
/// published when there is no room to retain their values. With `alloc`, a
/// caller can opt in to a larger shared pool.
#[derive(Debug)]
pub struct BackingValueCache {
    entries: [Entry; MAX_BACKED_VALUES],
    bytes: [u8; MAX_BACKED_BYTES],
    #[cfg(feature = "alloc")]
    heap: Option<Box<[u8]>>,
    len: u16,
    used: u16,
}

impl Default for BackingValueCache {
    fn default() -> Self {
        Self::new()
    }
}

impl BackingValueCache {
    /// Creates an empty cache, including in static initializers.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: [Entry {
                key: (ONo::NONE, PropertyId::new(0, 0)),
                len: 0,
            }; MAX_BACKED_VALUES],
            bytes: [0; MAX_BACKED_BYTES],
            #[cfg(feature = "alloc")]
            heap: None,
            len: 0,
            used: 0,
        }
    }

    /// Creates a cache with a shared pool of at least `capacity` encoded bytes.
    ///
    /// The capacity is bounded by the range of the cache's byte offsets.
    #[cfg(feature = "alloc")]
    #[must_use]
    pub fn with_byte_capacity(capacity: u16) -> Self {
        let mut cache = Self::new();
        if usize::from(capacity) > MAX_BACKED_BYTES {
            cache.heap = Some(alloc::vec![0; usize::from(capacity)].into_boxed_slice());
        }
        cache
    }

    fn pool(&self) -> &[u8] {
        #[cfg(feature = "alloc")]
        if let Some(bytes) = &self.heap {
            return bytes;
        }
        &self.bytes
    }

    fn pool_mut(&mut self) -> &mut [u8] {
        #[cfg(feature = "alloc")]
        if let Some(bytes) = &mut self.heap {
            return bytes;
        }
        &mut self.bytes
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
        self.used = 0;
    }

    pub(crate) fn seed(
        &mut self,
        key: PropertyKey,
        read: impl FnOnce(&mut dyn Writer) -> Result<(), MethodError>,
    ) {
        let index = usize::from(self.len);
        if index == self.entries.len() {
            return;
        }
        let used = usize::from(self.used);
        let mut out = SliceWriter::new(&mut self.pool_mut()[used..]);
        if read(&mut out).is_ok() {
            // The byte pool is bounded by u16::MAX.
            let len = out.len() as u16;
            self.entries[index] = Entry { key, len };
            self.len += 1;
            self.used += len;
        }
    }

    fn find(&self, key: PropertyKey) -> Option<(usize, usize)> {
        let mut offset = 0;
        for (index, entry) in self.entries[..usize::from(self.len)].iter().enumerate() {
            if entry.key == key {
                return Some((index, offset));
            }
            offset += usize::from(entry.len);
        }
        None
    }

    pub(crate) fn forget(&mut self, key: PropertyKey) {
        if let Some((index, start)) = self.find(key) {
            let len = self.entries[index].len;
            let used = usize::from(self.used);
            self.pool_mut()
                .copy_within(start + usize::from(len)..used, start);
            self.entries
                .copy_within(index + 1..usize::from(self.len), index);
            self.used -= len;
            self.len -= 1;
        }
    }

    /// Records a value and reports a change against the last published value.
    /// A value that cannot be retained still counts as a change.
    pub(crate) fn record(&mut self, key: PropertyKey, value: &[u8]) -> bool {
        let count = usize::from(self.len);
        let used = usize::from(self.used);
        let (index, start) = self.find(key).unwrap_or((count, used));
        let old_len = if index < count {
            usize::from(self.entries[index].len)
        } else {
            0
        };
        let end = start + old_len;
        if index < count && self.pool()[start..end] == *value {
            return false;
        }
        if index == self.entries.len() || value.len() > self.pool().len() - used + old_len {
            // Once the new value is published, an older baseline could hide a reversion.
            self.forget(key);
            return true;
        }
        let new_end = start + value.len();
        let pool = self.pool_mut();
        pool.copy_within(end..used, new_end);
        pool[start..new_end].copy_from_slice(value);
        self.entries[index] = Entry {
            key,
            len: value.len() as u16,
        };
        self.used = (used - old_len + value.len()) as u16;
        if index == count {
            self.len += 1;
        }
        true
    }
}
