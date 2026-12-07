//! Static class metadata: [`ClassDef`] and the member tables hanging off it.
//!
//! Every AES70 class contributes one `&'static ClassDef` linked to its parent's. Together
//! they form the same single-rooted tree the `ClassID` lineage key describes, which is why
//! member lookup is so cheap: a `DefLevel` *is* a depth in this chain, so resolving
//! `MethodID {def_level, index}` is "walk up `self.def_level - def_level` links, then index
//! a slice".
//!
//! These tables carry no behaviour — no function pointers, no `dyn` — only the facts a
//! device needs about a member that it may or may not implement. See
//! [`crate::OcaObject::call`] for where the behaviour lives and `docs/adr/0004` for why
//! the two are separate.

use core::fmt;

use oca_types::{ClassId, ClassVersion, EventId, MethodId, PropertyId};

use crate::lock::Access;

/// Whether a property may be written over the network.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PropertyAccess {
    /// Read-only (`RO` in AES70-1 Annex A).
    ReadOnly,
    /// Readable and writable (`RW`).
    ReadWrite,
}

impl PropertyAccess {
    /// Returns `true` for [`PropertyAccess::ReadWrite`].
    #[must_use]
    pub const fn is_writable(self) -> bool {
        matches!(self, PropertyAccess::ReadWrite)
    }
}

/// One method introduced at a class's own definition level.
///
/// The position in [`ClassDef::methods`] is the method's index minus one: AES70 member
/// indices are 1-based and restart at 1 for each (level, kind) pair
/// (AES70-1 §6.2.2.6.1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MethodDef {
    /// Canonical name, e.g. `"SetLockNoReadWrite"`.
    pub name: &'static str,
    /// Historical names for the same method ID, e.g. `["LockTotal"]`.
    ///
    /// AES70.js treats `LockTotal`/`LockReadOnly` and `GetMembers`/`GetMembersRecursive`
    /// as aliases of the 2024 names rather than separate methods; the ID is unchanged, so
    /// aliases are documentation only and never affect dispatch.
    pub aliases: &'static [&'static str],
    /// Whether invoking this method counts as a write for lock purposes.
    pub access: Access,
    /// Number of input parameters the method signature declares.
    pub params: u8,
    /// Number of output parameters a successful invocation returns.
    pub returns: u8,
}

impl MethodDef {
    /// A read-only method (a getter or a search).
    #[must_use]
    pub const fn read(name: &'static str, params: u8, returns: u8) -> MethodDef {
        MethodDef {
            name,
            aliases: &[],
            access: Access::Read,
            params,
            returns,
        }
    }

    /// A state-changing method.
    #[must_use]
    pub const fn write(name: &'static str, params: u8, returns: u8) -> MethodDef {
        MethodDef {
            name,
            aliases: &[],
            access: Access::Write,
            params,
            returns,
        }
    }

    /// Returns a copy carrying `aliases`.
    #[must_use]
    pub const fn with_aliases(mut self, aliases: &'static [&'static str]) -> MethodDef {
        self.aliases = aliases;
        self
    }
}

/// One property introduced at a class's own definition level.
///
/// Position in [`ClassDef::properties`] is the property index minus one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PropertyDef {
    /// Canonical name, e.g. `"LockState"`.
    pub name: &'static str,
    /// The AES70 datatype name, e.g. `"OcaLockState"`. Documentation and tooling only.
    pub type_name: &'static str,
    /// Whether a controller may write it.
    pub access: PropertyAccess,
    /// The generated getter, if the class defines one.
    pub getter: Option<MethodId>,
    /// The generated setter, if the class defines one.
    pub setter: Option<MethodId>,
    /// Whether the implementation exposes this property through the backing seam.
    pub supports_backing: bool,
}

impl PropertyDef {
    /// A read-only property with the given getter.
    #[must_use]
    pub const fn read_only(
        name: &'static str,
        type_name: &'static str,
        getter: Option<MethodId>,
    ) -> PropertyDef {
        PropertyDef {
            name,
            type_name,
            access: PropertyAccess::ReadOnly,
            getter,
            setter: None,
            supports_backing: false,
        }
    }

    /// A read/write property with the given accessors.
    #[must_use]
    pub const fn read_write(
        name: &'static str,
        type_name: &'static str,
        getter: Option<MethodId>,
        setter: Option<MethodId>,
    ) -> PropertyDef {
        PropertyDef {
            name,
            type_name,
            access: PropertyAccess::ReadWrite,
            getter,
            setter,
            supports_backing: false,
        }
    }

    /// Marks a property whose implementation can use a backing.
    #[must_use]
    pub const fn with_backing(mut self) -> Self {
        self.supports_backing = true;
        self
    }
}

/// One event introduced at a class's own definition level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct EventDef {
    /// Canonical name, e.g. `"PropertyChanged"`.
    pub name: &'static str,
    /// The AES70 datatype of the event payload, e.g. `"OcaPropertyChangedEventData"`.
    pub payload: &'static str,
}

impl EventDef {
    /// Describes an event.
    #[must_use]
    pub const fn new(name: &'static str, payload: &'static str) -> EventDef {
        EventDef { name, payload }
    }
}

/// The static description of one AES70 class.
///
/// # Invariants
///
/// A `ClassDef` is only well-formed if all of the following hold. They are checked by
/// [`ClassDef::validate`], which the test suite runs over every class in the registry.
///
/// * `class_id.len() == def_level as usize`, i.e. the lineage key's depth *is* the
///   definition level (AES70-1 §6.2.2.5.2).
/// * `parent` is `None` exactly when `def_level == 1`, and otherwise names the class whose
///   lineage key is this one with the last level removed.
/// * The member slices list only the members this class *introduces*, in index order
///   starting at index 1. Inherited members are never repeated: AES70-1 §6.2.2.7 rule 4
///   forbids renumbering them.
///
/// # Why a linked chain rather than a flattened table
///
/// Flattening every ancestor's members into each class would make `OcaSwitch` restate all
/// seven `OcaRoot` methods, multiplied across 119 classes, for no lookup benefit: the
/// `DefLevel` in a `MethodID` already says which link to look in, so the chain is walked a
/// known number of times and never searched.
pub struct ClassDef {
    /// The class name, e.g. `"OcaSwitch"`.
    pub name: &'static str,
    /// The lineage key, e.g. `1.1.1.4`.
    pub class_id: ClassId,
    /// The class version reported by `GetClassIdentification`.
    pub class_version: ClassVersion,
    /// Depth of this class in the class tree; `OcaRoot` is 1.
    pub def_level: u16,
    /// The class this one derives from. `None` only for `OcaRoot`.
    pub parent: Option<&'static ClassDef>,
    /// Methods introduced here, index 1 first.
    pub methods: &'static [MethodDef],
    /// Properties introduced here, index 1 first.
    pub properties: &'static [PropertyDef],
    /// Events introduced here, index 1 first.
    pub events: &'static [EventDef],
}

/// A way in which a [`ClassDef`] is malformed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClassDefError {
    /// `class_id.len()` and `def_level` disagree.
    LevelMismatch {
        /// The declared definition level.
        def_level: u16,
        /// The depth of the lineage key.
        class_id_len: usize,
    },
    /// A class at level 1 has a parent, or a class below level 1 has none.
    ParentMismatch {
        /// The declared definition level.
        def_level: u16,
        /// Whether a parent link was present.
        has_parent: bool,
    },
    /// The parent's lineage key is not this one with the last level removed.
    LineageBroken,
    /// The lineage key does not start at `OcaRoot` (level `1`).
    ///
    /// AES70.js's `find_best_class` returns `null` for such a class id and the controller
    /// abandons the object.
    NotRooted,
    /// The class introduces more than 65 535 members of one kind, so an index would not
    /// fit the `u16` on the wire.
    TooManyMembers,
}

impl fmt::Display for ClassDefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClassDefError::LevelMismatch {
                def_level,
                class_id_len,
            } => write!(
                f,
                "def_level {def_level} does not match class id depth {class_id_len}"
            ),
            ClassDefError::ParentMismatch {
                def_level,
                has_parent,
            } => write!(
                f,
                "class at level {def_level} {} a parent",
                if *has_parent {
                    "must not have"
                } else {
                    "needs"
                }
            ),
            ClassDefError::LineageBroken => {
                f.write_str("parent class id is not this class's prefix")
            }
            ClassDefError::NotRooted => f.write_str("class id does not start at OcaRoot (level 1)"),
            ClassDefError::TooManyMembers => f.write_str("more than 65535 members of one kind"),
        }
    }
}

impl core::error::Error for ClassDefError {}

impl ClassDef {
    /// The class identification a controller receives from `GetClassIdentification` (1.1).
    #[must_use]
    pub const fn identification(&self) -> (ClassId, ClassVersion) {
        (self.class_id, self.class_version)
    }

    /// The ancestor that defines members at `def_level`, or `None` if there is none.
    ///
    /// Walks at most `self.def_level - def_level` links, so it is `O(1)` for a fixed class
    /// tree and never allocates.
    #[must_use]
    pub fn ancestor_at(&'static self, def_level: u16) -> Option<&'static ClassDef> {
        let mut class = self;
        loop {
            if class.def_level == def_level {
                return Some(class);
            }
            if class.def_level < def_level {
                return None;
            }
            class = class.parent?;
        }
    }

    /// Looks up a method by its wire identity, following the inheritance chain.
    ///
    /// This is what makes `OcaRoot`'s `GetRole` (`1.5`) resolvable on an `OcaSwitch` at
    /// definition level 4. Returns `None` for an index of zero, an index past the end of
    /// the defining class's table, or a definition level no ancestor occupies.
    #[must_use]
    pub fn find_method(&'static self, id: MethodId) -> Option<&'static MethodDef> {
        let index = usize::from(id.index).checked_sub(1)?;
        self.ancestor_at(id.def_level)?.methods.get(index)
    }

    /// Looks up a property by its wire identity, following the inheritance chain.
    #[must_use]
    pub fn find_property(&'static self, id: PropertyId) -> Option<&'static PropertyDef> {
        let index = usize::from(id.index).checked_sub(1)?;
        self.ancestor_at(id.def_level)?.properties.get(index)
    }

    /// Looks up an event by its wire identity, following the inheritance chain.
    #[must_use]
    pub fn find_event(&'static self, id: EventId) -> Option<&'static EventDef> {
        let index = usize::from(id.index).checked_sub(1)?;
        self.ancestor_at(id.def_level)?.events.get(index)
    }

    /// Returns `true` if this class or an ancestor declares `id`.
    ///
    /// The dispatcher uses this to tell
    /// [`NotImplemented`](oca_types::OcaStatus::NotImplemented) (declared but stubbed —
    /// AES70-2 §B.3.0 requires exactly this for every non-mandatory method) from
    /// [`BadMethod`](oca_types::OcaStatus::BadMethod) (no such method at all).
    #[must_use]
    pub fn declares_method(&'static self, id: MethodId) -> bool {
        self.find_method(id).is_some()
    }

    /// Returns `true` if this class or an ancestor declares `id`.
    #[must_use]
    pub fn declares_property(&'static self, id: PropertyId) -> bool {
        self.find_property(id).is_some()
    }

    /// Returns `true` if `other` is this class or one of its ancestors.
    #[must_use]
    pub fn is_a(&self, other: &ClassId) -> bool {
        other.is_ancestor_of(&self.class_id)
    }

    /// Total number of methods reachable on this class, inherited ones included.
    #[must_use]
    pub fn total_methods(&'static self) -> usize {
        let mut total = 0;
        let mut class = Some(self);
        while let Some(c) = class {
            total += c.methods.len();
            class = c.parent;
        }
        total
    }

    /// Checks the invariants documented on [`ClassDef`].
    ///
    /// Cheap enough to call from a generated test for all 119 classes; not called on the
    /// dispatch path.
    ///
    /// # Errors
    ///
    /// A [`ClassDefError`] naming the first violation found.
    pub fn validate(&'static self) -> Result<(), ClassDefError> {
        if !self.class_id.is_rooted() {
            return Err(ClassDefError::NotRooted);
        }
        if self.class_id.len() != usize::from(self.def_level) {
            return Err(ClassDefError::LevelMismatch {
                def_level: self.def_level,
                class_id_len: self.class_id.len(),
            });
        }
        match self.parent {
            None if self.def_level != 1 => {
                return Err(ClassDefError::ParentMismatch {
                    def_level: self.def_level,
                    has_parent: false,
                })
            }
            Some(_) if self.def_level == 1 => {
                return Err(ClassDefError::ParentMismatch {
                    def_level: self.def_level,
                    has_parent: true,
                })
            }
            Some(parent) => {
                let levels = self.class_id.levels();
                let prefix = levels.split_at(levels.len() - 1).0;
                if parent.class_id.levels() != prefix || parent.def_level + 1 != self.def_level {
                    return Err(ClassDefError::LineageBroken);
                }
            }
            None => {}
        }
        if self.methods.len() > usize::from(u16::MAX)
            || self.properties.len() > usize::from(u16::MAX)
            || self.events.len() > usize::from(u16::MAX)
        {
            return Err(ClassDefError::TooManyMembers);
        }
        Ok(())
    }

    /// Iterates this class and its ancestors, most-derived first.
    pub fn lineage(&'static self) -> Lineage {
        Lineage { next: Some(self) }
    }
}

/// Iterator over a class and its ancestors, produced by [`ClassDef::lineage`].
#[derive(Clone, Copy, Debug)]
pub struct Lineage {
    next: Option<&'static ClassDef>,
}

impl Iterator for Lineage {
    type Item = &'static ClassDef;

    fn next(&mut self) -> Option<Self::Item> {
        let current = self.next?;
        self.next = current.parent;
        Some(current)
    }
}

/// Prints the class name and lineage key rather than recursing through the whole chain.
impl fmt::Debug for ClassDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClassDef({} {})", self.name, self.class_id)
    }
}

/// Two `ClassDef`s are the same class when their lineage keys and versions agree.
impl PartialEq for ClassDef {
    fn eq(&self, other: &Self) -> bool {
        self.class_id == other.class_id && self.class_version == other.class_version
    }
}

impl Eq for ClassDef {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::OCA_ROOT;

    static FAKE_LEVEL_2: ClassDef = ClassDef {
        name: "FakeWorker",
        class_id: ClassId::new(&[1, 90]),
        class_version: ClassVersion::new(1),
        def_level: 2,
        parent: Some(&OCA_ROOT),
        methods: &[MethodDef::read("GetThing", 0, 1)],
        properties: &[PropertyDef::read_only(
            "Thing",
            "OcaUint16",
            Some(MethodId::new(2, 1)),
        )],
        events: &[],
    };

    #[test]
    fn resolves_inherited_members_by_def_level() {
        assert_eq!(
            FAKE_LEVEL_2.find_method(MethodId::new(2, 1)).unwrap().name,
            "GetThing"
        );
        assert_eq!(
            FAKE_LEVEL_2.find_method(MethodId::new(1, 5)).unwrap().name,
            "GetRole"
        );
        assert_eq!(
            FAKE_LEVEL_2
                .find_property(PropertyId::new(1, 3))
                .unwrap()
                .name,
            "ObjectNumber"
        );
        assert_eq!(
            FAKE_LEVEL_2.find_event(EventId::new(1, 1)).unwrap().name,
            "PropertyChanged"
        );
    }

    #[test]
    fn rejects_indices_outside_a_level() {
        assert!(FAKE_LEVEL_2.find_method(MethodId::new(2, 0)).is_none());
        assert!(FAKE_LEVEL_2.find_method(MethodId::new(2, 2)).is_none());
        assert!(FAKE_LEVEL_2.find_method(MethodId::new(1, 8)).is_none());
        // A level below this class's own is not part of its lineage.
        assert!(FAKE_LEVEL_2.find_method(MethodId::new(3, 1)).is_none());
        assert!(FAKE_LEVEL_2.find_method(MethodId::new(0, 1)).is_none());
    }

    #[test]
    fn lineage_walks_to_the_root() {
        let names: [&str; 2] = [FAKE_LEVEL_2.name, OCA_ROOT.name];
        for (i, class) in FAKE_LEVEL_2.lineage().enumerate() {
            assert_eq!(class.name, names[i]);
        }
        assert_eq!(FAKE_LEVEL_2.lineage().count(), 2);
        assert_eq!(FAKE_LEVEL_2.total_methods(), 8);
        assert_eq!(FAKE_LEVEL_2.ancestor_at(1).unwrap().name, "OcaRoot");
        assert!(FAKE_LEVEL_2.ancestor_at(3).is_none());
    }

    #[test]
    fn validates_well_formed_classes() {
        OCA_ROOT.validate().unwrap();
        FAKE_LEVEL_2.validate().unwrap();
        assert!(FAKE_LEVEL_2.is_a(&ClassId::new(&[1])));
        assert!(!FAKE_LEVEL_2.is_a(&ClassId::new(&[1, 1])));
    }

    #[test]
    fn detects_broken_lineage() {
        static BAD: ClassDef = ClassDef {
            name: "Bad",
            class_id: ClassId::new(&[1, 1, 9]),
            class_version: ClassVersion::new(1),
            def_level: 3,
            parent: Some(&OCA_ROOT),
            methods: &[],
            properties: &[],
            events: &[],
        };
        assert_eq!(BAD.validate(), Err(ClassDefError::LineageBroken));

        static WRONG_LEVEL: ClassDef = ClassDef {
            name: "WrongLevel",
            class_id: ClassId::new(&[1, 1]),
            class_version: ClassVersion::new(1),
            def_level: 3,
            parent: Some(&OCA_ROOT),
            methods: &[],
            properties: &[],
            events: &[],
        };
        assert!(matches!(
            WRONG_LEVEL.validate(),
            Err(ClassDefError::LevelMismatch { .. })
        ));

        static UNROOTED: ClassDef = ClassDef {
            name: "Unrooted",
            class_id: ClassId::new(&[2]),
            class_version: ClassVersion::new(1),
            def_level: 1,
            parent: None,
            methods: &[],
            properties: &[],
            events: &[],
        };
        assert_eq!(UNROOTED.validate(), Err(ClassDefError::NotRooted));
    }
}
