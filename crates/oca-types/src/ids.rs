//! Object, member and command identity newtypes.

use core::fmt;

/// An AES70 object number (`OcaONo`).
///
/// A `u32` that is unique within a device. Zero is not a valid object number and
/// 1..=4095 are reserved for managers; see [`crate::ONO_FIRST_APPLICATION`].
/// On the wire this is a big-endian `u32` (AES70-3 §6.3.2.3).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ONo(pub u32);

impl ONo {
    /// The reserved "no object" value. Never valid as a target.
    pub const NONE: ONo = ONo(0);

    /// Creates an object number from its raw `u32` value.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        ONo(value)
    }

    /// Returns the raw `u32` value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns `true` unless this is the reserved zero value.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns `true` if this ONo lies in the AES70-reserved range 1..=4095.
    #[must_use]
    pub const fn is_reserved(self) -> bool {
        self.0 != 0 && self.0 < 4096
    }
}

impl From<u32> for ONo {
    fn from(value: u32) -> Self {
        ONo(value)
    }
}

impl From<ONo> for u32 {
    fn from(value: ONo) -> Self {
        value.0
    }
}

impl fmt::Debug for ONo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ONo({})", self.0)
    }
}

impl fmt::Display for ONo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// An opaque command handle (`Ocp1Command.Handle`).
///
/// Chosen by the controller and echoed verbatim by the device in the matching response.
/// AES70.js drops a connection that receives a response carrying an unknown handle, so a
/// device must never invent one. Treated as opaque bits: no ordering is implied.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Handle(pub u32);

impl Handle {
    /// Creates a handle from its raw `u32` value.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Handle(value)
    }

    /// Returns the raw `u32` value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl From<u32> for Handle {
    fn from(value: u32) -> Self {
        Handle(value)
    }
}

impl From<Handle> for u32 {
    fn from(value: Handle) -> Self {
        value.0
    }
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Handle({})", self.0)
    }
}

macro_rules! member_id {
    ($name:ident, $index_field:ident, $index_doc:literal, $doc:literal) => {
        #[doc = $doc]
        ///
        /// Marshalled as `u16 DefLevel` followed by `u16` index, both big-endian —
        /// four bytes total, no padding (AES70-3 §6.3.2.3).
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
        pub struct $name {
            /// Depth in the class tree at which the member is *defined*.
            ///
            /// Level 1 is `OcaRoot`; each subclass that introduces new members adds a
            /// level. A member is addressed by the level that defined it, not by the
            /// level of the concrete object.
            pub def_level: u16,
            #[doc = $index_doc]
            pub $index_field: u16,
        }

        impl $name {
            /// Creates an identifier from its definition level and index.
            #[must_use]
            pub const fn new(def_level: u16, $index_field: u16) -> Self {
                Self {
                    def_level,
                    $index_field,
                }
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(
                    f,
                    concat!(stringify!($name), "({}.{})"),
                    self.def_level, self.$index_field
                )
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}.{}", self.def_level, self.$index_field)
            }
        }
    };
}

member_id!(
    PropertyId,
    index,
    "1-based index of the property within its definition level.",
    "Identity of a property on the wire (`OcaPropertyID`)."
);
member_id!(
    MethodId,
    index,
    "1-based index of the method within its definition level.",
    "Identity of a method on the wire (`OcaMethodID`)."
);
member_id!(
    EventId,
    index,
    "1-based index of the event within its definition level.",
    "Identity of an event on the wire (`OcaEventID`)."
);

/// The width of the length prefix that precedes a variable-length byte payload.
///
/// OCP.1 has exactly two: `OcaBlob`/`OcaString`/`OcaList` use a 16-bit prefix and
/// `OcaLongBlob`/`OcaList32` use a 32-bit prefix (AES70-3 §6.3.2.1). `OcaBlobFixedLen`
/// and `OcaArray1D` have no prefix at all and so are not representable here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlobLen {
    /// `u16` big-endian count. Maximum payload 65_535.
    U16,
    /// `u32` big-endian count. Maximum payload 4_294_967_295.
    U32,
}

impl BlobLen {
    /// Number of bytes the prefix itself occupies on the wire.
    #[must_use]
    pub const fn prefix_bytes(self) -> usize {
        match self {
            BlobLen::U16 => 2,
            BlobLen::U32 => 4,
        }
    }

    /// Largest count this prefix can express.
    #[must_use]
    pub const fn max_count(self) -> usize {
        match self {
            BlobLen::U16 => u16::MAX as usize,
            BlobLen::U32 => u32::MAX as usize,
        }
    }

    /// Returns `true` if `count` fits in this prefix width.
    #[must_use]
    pub const fn fits(self, count: usize) -> bool {
        count <= self.max_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ono_ranges() {
        assert!(!ONo::NONE.is_valid());
        assert!(ONo::new(1).is_reserved());
        assert!(ONo::new(4095).is_reserved());
        assert!(!ONo::new(4096).is_reserved());
        assert!(!ONo::NONE.is_reserved());
    }

    #[test]
    fn member_ids_are_const_constructible() {
        const GET_ROLE: MethodId = MethodId::new(1, 5);
        assert_eq!(GET_ROLE.def_level, 1);
        assert_eq!(GET_ROLE.index, 5);
        const PROPERTY_CHANGED: EventId = EventId::new(1, 1);
        assert_eq!(PROPERTY_CHANGED, EventId::new(1, 1));
        const GAIN: PropertyId = PropertyId::new(4, 1);
        assert_ne!(GAIN, PropertyId::new(4, 2));
    }

    #[test]
    fn blob_len_bounds() {
        assert_eq!(BlobLen::U16.prefix_bytes(), 2);
        assert_eq!(BlobLen::U32.prefix_bytes(), 4);
        assert!(BlobLen::U16.fits(65_535));
        assert!(!BlobLen::U16.fits(65_536));
        assert!(BlobLen::U32.fits(65_536));
    }
}
