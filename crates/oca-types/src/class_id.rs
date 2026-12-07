//! The AES70 class identifier — a class-tree lineage key such as `1.1.1.4`.

use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::str::FromStr;

/// Maximum number of levels a [`ClassId`] can hold.
///
/// The deepest class in the standard AES70 tree is six levels; proprietary subclasses
/// extend that. Sixteen is chosen so a `ClassId` stays a 34-byte `Copy` value — small
/// enough to keep in a `static` class registry on an embedded target, deep enough that
/// no realistic device hits the limit.
pub const MAX_CLASS_ID_LEVELS: usize = 16;

/// The AES70 class identifier (`OcaClassID`): a lineage key encoding the inheritance path.
///
/// `1` is `OcaRoot`, `1.1` is `OcaWorker`, `1.1.1` is `OcaActuator`, `1.1.1.4` is
/// `OcaSwitch`. Every valid class id therefore begins with level `1`; AES70.js's
/// `find_best_class` returns `null` otherwise and the controller aborts object allocation.
///
/// # Representation
///
/// A fixed inline `[u16; MAX_CLASS_ID_LEVELS]` plus a length, so the type is `Copy`,
/// `no_std`, allocation-free and constructible in a `const` context:
///
/// ```
/// use oca_types::ClassId;
/// const OCA_SWITCH: ClassId = ClassId::new(&[1, 1, 1, 4]);
/// assert_eq!(OCA_SWITCH.levels(), &[1, 1, 1, 4]);
/// ```
///
/// A borrowed `&'static [u16]` was considered and rejected: it would infect every type
/// that stores a class id with a lifetime parameter (objects, the class registry, decoded
/// `OcaClassIdentification` values), for a saving of a few bytes per class.
///
/// # Wire format
///
/// **Not** a dotted ASCII string. AES70.js marshals `OcaClassID` as `String16`
/// (`src/OCP1/String16.js`): a big-endian `u16` level count followed by that many
/// big-endian `u16` levels. `OcaDeviceManager` (`1.3.1`) is therefore
/// `0003 0001 0003 0001`. (Note `OcaBlock` is `1.1.3`, not `1.3.1`.)
/// The encoding itself lives in `oca-codec`.
#[derive(Clone, Copy)]
pub struct ClassId {
    levels: [u16; MAX_CLASS_ID_LEVELS],
    len: u8,
}

/// Why a [`ClassId`] could not be constructed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClassIdError {
    /// The lineage had no levels at all.
    Empty,
    /// The lineage had more than [`MAX_CLASS_ID_LEVELS`] levels.
    TooDeep,
    /// A level could not be parsed as a `u16` (`FromStr` only).
    BadLevel,
}

impl fmt::Display for ClassIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClassIdError::Empty => f.write_str("class id has no levels"),
            ClassIdError::TooDeep => f.write_str("class id has too many levels"),
            ClassIdError::BadLevel => f.write_str("class id level is not a u16"),
        }
    }
}

impl core::error::Error for ClassIdError {}

impl ClassId {
    /// Creates a class id from its levels, for use in `const` context.
    ///
    /// # Panics
    ///
    /// Panics if `levels` is empty or longer than [`MAX_CLASS_ID_LEVELS`]. Because this
    /// is a `const fn`, a bad literal is caught at compile time. Use [`ClassId::try_new`]
    /// for runtime input.
    #[must_use]
    pub const fn new(levels: &[u16]) -> Self {
        assert!(!levels.is_empty(), "class id must have at least one level");
        assert!(
            levels.len() <= MAX_CLASS_ID_LEVELS,
            "class id exceeds MAX_CLASS_ID_LEVELS"
        );
        let mut storage = [0u16; MAX_CLASS_ID_LEVELS];
        let mut i = 0;
        while i < levels.len() {
            storage[i] = levels[i];
            i += 1;
        }
        // `i <= MAX_CLASS_ID_LEVELS <= u8::MAX`, so the cast cannot truncate.
        let len = i as u8;
        ClassId {
            levels: storage,
            len,
        }
    }

    /// Creates a class id from runtime input, rejecting empty and over-deep lineages.
    ///
    /// # Errors
    ///
    /// Returns [`ClassIdError::Empty`] or [`ClassIdError::TooDeep`].
    pub const fn try_new(levels: &[u16]) -> Result<Self, ClassIdError> {
        if levels.is_empty() {
            return Err(ClassIdError::Empty);
        }
        if levels.len() > MAX_CLASS_ID_LEVELS {
            return Err(ClassIdError::TooDeep);
        }
        Ok(ClassId::new(levels))
    }

    /// The lineage levels, outermost (`OcaRoot`) first.
    #[must_use]
    pub const fn levels(&self) -> &[u16] {
        // `split_at` is const-stable; slice indexing is not.
        self.levels.split_at(self.len as usize).0
    }

    /// Number of levels in the lineage. Always at least 1.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Always `false`; a `ClassId` cannot be constructed empty.
    ///
    /// Present only so `len()` does not trip `clippy::len_without_is_empty`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The definition level of the most-derived class, i.e. [`ClassId::len`] as a `u16`.
    ///
    /// This is the `DefLevel` a member introduced by this class would carry.
    #[must_use]
    pub const fn def_level(&self) -> u16 {
        self.len as u16
    }

    /// Returns `true` if `self` is `other` or an ancestor of it.
    ///
    /// ```
    /// use oca_types::ClassId;
    /// let worker = ClassId::new(&[1, 1]);
    /// let switch = ClassId::new(&[1, 1, 1, 4]);
    /// assert!(worker.is_ancestor_of(&switch));
    /// assert!(!switch.is_ancestor_of(&worker));
    /// ```
    #[must_use]
    pub fn is_ancestor_of(&self, other: &ClassId) -> bool {
        let (a, b) = (self.levels(), other.levels());
        a.len() <= b.len() && b[..a.len()] == *a
    }

    /// Returns `true` if this lineage is rooted at `OcaRoot` (level `1`).
    ///
    /// Controllers reject any other root; see `docs/spec/controller-expectations.md` §4.12.
    #[must_use]
    pub fn is_rooted(&self) -> bool {
        self.levels().first() == Some(&1)
    }
}

impl PartialEq for ClassId {
    fn eq(&self, other: &Self) -> bool {
        self.levels() == other.levels()
    }
}

impl Eq for ClassId {}

impl PartialOrd for ClassId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ClassId {
    fn cmp(&self, other: &Self) -> Ordering {
        self.levels().cmp(other.levels())
    }
}

impl Hash for ClassId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.levels().hash(state);
    }
}

impl fmt::Display for ClassId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, level) in self.levels().iter().enumerate() {
            if i > 0 {
                f.write_str(".")?;
            }
            write!(f, "{level}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for ClassId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClassId({self})")
    }
}

impl FromStr for ClassId {
    type Err = ClassIdError;

    /// Parses the human-readable dotted form, e.g. `"1.1.1.4"`.
    ///
    /// This is *not* the wire format; it exists for configuration files and diagnostics.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut storage = [0u16; MAX_CLASS_ID_LEVELS];
        let mut len = 0usize;
        for part in s.split('.') {
            if len == MAX_CLASS_ID_LEVELS {
                return Err(ClassIdError::TooDeep);
            }
            storage[len] = part.parse::<u16>().map_err(|_| ClassIdError::BadLevel)?;
            len += 1;
        }
        if len == 0 {
            return Err(ClassIdError::Empty);
        }
        ClassId::try_new(&storage[..len])
    }
}

/// The AES70 class version number (`OcaClassVersionNumber`).
///
/// Reported alongside the class id in `OcaClassIdentification`; marshalled as a
/// big-endian `u16`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ClassVersion(pub u16);

impl ClassVersion {
    /// Creates a class version from its raw `u16` value.
    #[must_use]
    pub const fn new(value: u16) -> Self {
        ClassVersion(value)
    }

    /// Returns the raw `u16` value.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl From<u16> for ClassVersion {
    fn from(value: u16) -> Self {
        ClassVersion(value)
    }
}

impl From<ClassVersion> for u16 {
    fn from(value: ClassVersion) -> Self {
        value.0
    }
}

impl fmt::Debug for ClassVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClassVersion({})", self.0)
    }
}

impl fmt::Display for ClassVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OCA_SWITCH: ClassId = ClassId::new(&[1, 1, 1, 4]);
    const OCA_DEVICE_MANAGER: ClassId = ClassId::new(&[1, 3, 1]);

    #[test]
    fn const_construction() {
        assert_eq!(OCA_SWITCH.levels(), &[1, 1, 1, 4]);
        assert_eq!(OCA_SWITCH.len(), 4);
        assert_eq!(OCA_SWITCH.def_level(), 4);
        assert!(!OCA_SWITCH.is_empty());
    }

    #[test]
    fn lineage() {
        assert!(ClassId::new(&[1]).is_ancestor_of(&OCA_SWITCH));
        assert!(ClassId::new(&[1, 1, 1]).is_ancestor_of(&OCA_SWITCH));
        assert!(OCA_SWITCH.is_ancestor_of(&OCA_SWITCH));
        assert!(!OCA_DEVICE_MANAGER.is_ancestor_of(&OCA_SWITCH));
        assert!(!OCA_SWITCH.is_ancestor_of(&ClassId::new(&[1, 1, 1])));
        assert!(OCA_SWITCH.is_rooted());
        assert!(!ClassId::new(&[2, 1]).is_rooted());
    }

    #[test]
    fn equality_ignores_padding() {
        let a = ClassId::new(&[1, 1]);
        let b = ClassId::try_new(&[1, 1]).unwrap();
        assert_eq!(a, b);
        assert_ne!(a, ClassId::new(&[1, 1, 0]));
        assert!(ClassId::new(&[1, 1]) < ClassId::new(&[1, 2]));
    }

    #[test]
    fn parse_and_display() {
        use core::fmt::Write as _;
        let mut s = heapless_fmt();
        write!(s, "{OCA_SWITCH}").unwrap();
        assert_eq!(s.as_str(), "1.1.1.4");
        assert_eq!("1.1.1.4".parse::<ClassId>().unwrap(), OCA_SWITCH);
        assert_eq!("".parse::<ClassId>(), Err(ClassIdError::BadLevel));
        assert_eq!("1.x".parse::<ClassId>(), Err(ClassIdError::BadLevel));
        assert_eq!(
            "1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1".parse::<ClassId>(),
            Err(ClassIdError::TooDeep)
        );
        assert_eq!("70000".parse::<ClassId>(), Err(ClassIdError::BadLevel));
    }

    #[test]
    fn try_new_rejects_bad_input() {
        assert_eq!(ClassId::try_new(&[]), Err(ClassIdError::Empty));
        assert_eq!(
            ClassId::try_new(&[1u16; MAX_CLASS_ID_LEVELS + 1]),
            Err(ClassIdError::TooDeep)
        );
        assert!(ClassId::try_new(&[1u16; MAX_CLASS_ID_LEVELS]).is_ok());
    }

    /// Tiny `core::fmt::Write` sink so these tests stay `no_std`/alloc-free.
    fn heapless_fmt() -> FixedString {
        FixedString::default()
    }

    #[derive(Default)]
    struct FixedString {
        buf: [u8; 32],
        len: usize,
    }

    impl FixedString {
        fn as_str(&self) -> &str {
            core::str::from_utf8(&self.buf[..self.len]).unwrap()
        }
    }

    impl core::fmt::Write for FixedString {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let bytes = s.as_bytes();
            if self.len + bytes.len() > self.buf.len() {
                return Err(core::fmt::Error);
            }
            self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
            self.len += bytes.len();
            Ok(())
        }
    }
}
