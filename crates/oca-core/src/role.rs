//! [`Role`] — an object's name within its containing block.

use core::fmt;

use oca_codec::{CodecError, Encode, OcaString, Writer};

/// Longest role name a [`Role`] can hold, in UTF-8 bytes.
///
/// Chosen so a `Role` is exactly 48 bytes and stays `Copy`. AES70 places no limit on role
/// length; roles in practice are short human labels ("Preamp Gain", "Input 3").
pub const MAX_ROLE_LEN: usize = 47;

/// Why a role name could not be stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RoleError {
    /// The name needed more than [`MAX_ROLE_LEN`] UTF-8 bytes.
    TooLong {
        /// Bytes the name needed.
        len: usize,
        /// Bytes available.
        max: usize,
    },
}

impl fmt::Display for RoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RoleError::TooLong { len, max } => {
                write!(f, "role name is {len} bytes, maximum is {max}")
            }
        }
    }
}

impl core::error::Error for RoleError {}

/// An object's `Role` (`OcaRoot` property `1.5`): its name within its containing block.
///
/// AES70-1 §8.3.1: a role is set at creation and never changed, should be unique among the
/// members of one block, and **the empty role is reserved for the root block**.
/// [`ObjectTree::build`](crate::ObjectTree::build) enforces all three.
///
/// # Why an inline buffer
///
/// `Role` stores its bytes inline rather than borrowing a `&'static str`. That keeps the
/// type `Copy` and lifetime-free — so [`OcaRoot`](crate::OcaRoot), every generated class
/// and [`Node`](crate::Node) stay lifetime-free too — and it lets the YAML device factory
/// build roles from parsed input without leaking or allocating. The cost is 48 bytes per
/// object and a length ceiling; see [`MAX_ROLE_LEN`].
///
/// ```
/// use oca_core::Role;
/// const GAIN: Role = Role::new("Preamp Gain");
/// assert_eq!(GAIN.as_str(), "Preamp Gain");
/// assert!(Role::EMPTY.is_empty());
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Role {
    bytes: [u8; MAX_ROLE_LEN],
    len: u8,
}

/// The empty role — see [`Role::EMPTY`].
impl Default for Role {
    fn default() -> Self {
        Role::EMPTY
    }
}

impl Role {
    /// The empty role. Reserved for the root block; invalid on any other object.
    pub const EMPTY: Role = Role {
        bytes: [0u8; MAX_ROLE_LEN],
        len: 0,
    };

    /// Creates a role from a string literal, for use in `const` context.
    ///
    /// # Panics
    ///
    /// Panics if `name` is longer than [`MAX_ROLE_LEN`] bytes. Because this is a `const
    /// fn`, an over-long literal is a compile error rather than a runtime one. Use
    /// [`Role::try_new`] for input whose length is not known statically.
    #[must_use]
    pub const fn new(name: &str) -> Role {
        match Role::try_new(name) {
            Ok(role) => role,
            Err(_) => panic!("role name exceeds MAX_ROLE_LEN"),
        }
    }

    /// Creates a role from runtime input.
    ///
    /// # Errors
    ///
    /// [`RoleError::TooLong`] if `name` needs more than [`MAX_ROLE_LEN`] UTF-8 bytes.
    pub const fn try_new(name: &str) -> Result<Role, RoleError> {
        let src = name.as_bytes();
        if src.len() > MAX_ROLE_LEN {
            return Err(RoleError::TooLong {
                len: src.len(),
                max: MAX_ROLE_LEN,
            });
        }
        let mut bytes = [0u8; MAX_ROLE_LEN];
        let mut i = 0;
        while i < src.len() {
            bytes[i] = src[i];
            i += 1;
        }
        // `i <= MAX_ROLE_LEN <= u8::MAX`, so the cast cannot truncate.
        Ok(Role {
            bytes,
            len: i as u8,
        })
    }

    /// The role name.
    ///
    /// Always valid UTF-8: the buffer is only ever filled from a `&str`, whole.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // The `unwrap_or_default` arm is unreachable: the buffer is only ever written
        // from a whole `&str`. It is here so `as_str` cannot panic even if that ever
        // stops being true.
        core::str::from_utf8(self.bytes.split_at(self.len as usize).0).unwrap_or_default()
    }

    /// Length of the role name in UTF-8 bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Returns `true` for the empty role, which is reserved for the root block.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrows the role as an [`OcaString`] ready to marshal.
    #[must_use]
    pub fn as_oca_string(&self) -> OcaString<'_> {
        OcaString::new(self.as_str())
    }
}

impl Encode for Role {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        self.as_oca_string().encode(w)
    }

    fn encoded_len(&self) -> usize {
        self.as_oca_string().encoded_len()
    }
}

impl fmt::Debug for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Role({:?})", self.as_str())
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<&str> for Role {
    type Error = RoleError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Role::try_new(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_utf8() {
        let role = Role::new("Ünïcödé Gain");
        assert_eq!(role.as_str(), "Ünïcödé Gain");
        assert_eq!(role.len(), "Ünïcödé Gain".len());
        assert!(!role.is_empty());
    }

    #[test]
    fn empty_is_default() {
        assert_eq!(Role::default(), Role::EMPTY);
        assert!(Role::default().is_empty());
        assert_eq!(Role::EMPTY.as_str(), "");
    }

    #[test]
    fn rejects_over_long_names() {
        // Built from a byte array so the unit tests stay allocation-free.
        let filler = [b'x'; MAX_ROLE_LEN + 1];
        let too_long = core::str::from_utf8(&filler).unwrap();
        assert_eq!(
            Role::try_new(too_long),
            Err(RoleError::TooLong {
                len: MAX_ROLE_LEN + 1,
                max: MAX_ROLE_LEN
            })
        );
        assert!(Role::try_new(&too_long[..MAX_ROLE_LEN]).is_ok());
    }

    #[test]
    fn encodes_as_oca_string() {
        let mut buf = [0u8; 16];
        let bytes = Role::new("Gain").encode_to_slice(&mut buf).unwrap();
        assert_eq!(bytes, b"\x00\x04Gain");
    }

    #[test]
    fn distinct_roles_compare_unequal() {
        assert_ne!(Role::new("a"), Role::new("b"));
        assert_eq!(Role::new("a"), Role::new("a"));
        // Padding must not leak into equality.
        assert_ne!(Role::new("ab"), Role::new("a"));
    }
}
