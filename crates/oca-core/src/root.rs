//! [`OcaRoot`] — the universal state and behaviour of every AES70 object.
//!
//! `OcaRoot` is definition level 1, so its seven methods and six properties are reachable
//! on every object in the device. Rather than regenerate them 119 times, every class
//! embeds one of these and terminates its dispatch cascade in [`OcaRoot::call_root`].

use core::fmt;

use oca_codec::{Decode, Encode, Reader, Writer};
use oca_types::{ClassId, ClassVersion, MethodId, ONo, PropertyId};

use crate::class::{ClassDef, EventDef, MethodDef, PropertyDef};
use crate::lock::{LockState, ObjectLock, SessionId};
use crate::object::{
    CallContext, Invoked, MethodError, MethodResult, PropertyRead, PropertyResult,
};
use crate::role::Role;

/// `OcaRoot`'s lineage key: the single level `1`.
pub const CLASS_ID_OCA_ROOT: ClassId = ClassId::new(&[1]);

/// `OcaManager`'s lineage key, `1.3`.
///
/// Used to recognise manager objects during tree validation: managers live at fixed
/// reserved object numbers and belong to no block (AES70-1 §8.4.2, §10.1).
pub const CLASS_ID_OCA_MANAGER: ClassId = ClassId::new(&[1, 3]);

/// `GetClassIdentification` — `OcaRoot` method `1.1`.
pub const METHOD_GET_CLASS_IDENTIFICATION: MethodId = MethodId::new(1, 1);
/// `GetLockable` — `OcaRoot` method `1.2`.
pub const METHOD_GET_LOCKABLE: MethodId = MethodId::new(1, 2);
/// `SetLockNoReadWrite`, historically `LockTotal` — `OcaRoot` method `1.3`.
pub const METHOD_SET_LOCK_NO_READ_WRITE: MethodId = MethodId::new(1, 3);
/// `Unlock` — `OcaRoot` method `1.4`.
pub const METHOD_UNLOCK: MethodId = MethodId::new(1, 4);
/// `GetRole` — `OcaRoot` method `1.5`.
pub const METHOD_GET_ROLE: MethodId = MethodId::new(1, 5);
/// `SetLockNoWrite`, historically `LockReadOnly` — `OcaRoot` method `1.6`.
pub const METHOD_SET_LOCK_NO_WRITE: MethodId = MethodId::new(1, 6);
/// `GetLockState` — `OcaRoot` method `1.7`.
pub const METHOD_GET_LOCK_STATE: MethodId = MethodId::new(1, 7);

/// `ClassID` — `OcaRoot` property `1.1`, read-only.
pub const PROPERTY_CLASS_ID: PropertyId = PropertyId::new(1, 1);
/// `ClassVersion` — `OcaRoot` property `1.2`, read-only.
pub const PROPERTY_CLASS_VERSION: PropertyId = PropertyId::new(1, 2);
/// `ObjectNumber` — `OcaRoot` property `1.3`, read-only.
pub const PROPERTY_OBJECT_NUMBER: PropertyId = PropertyId::new(1, 3);
/// `Lockable` — `OcaRoot` property `1.4`, read-only.
pub const PROPERTY_LOCKABLE: PropertyId = PropertyId::new(1, 4);
/// `Role` — `OcaRoot` property `1.5`, read-only.
pub const PROPERTY_ROLE: PropertyId = PropertyId::new(1, 5);
/// `LockState` — `OcaRoot` property `1.6`.
pub const PROPERTY_LOCK_STATE: PropertyId = PropertyId::new(1, 6);

/// The static description of `OcaRoot` (class `1`, version 3).
///
/// Method and property numbering follows the AES70-2 class definitions recorded in
/// `docs/spec/class-model.json`.
/// Note that the numbering is **not** derivable from the property indices — `GetRole` is
/// method 5 for property 5, but `GetLockState` is method 7 for property 6 — which is why
/// member tables are generated, never computed.
pub static OCA_ROOT: ClassDef = ClassDef {
    name: "OcaRoot",
    class_id: CLASS_ID_OCA_ROOT,
    class_version: ClassVersion::new(3),
    def_level: 1,
    parent: None,
    methods: &[
        MethodDef::read("GetClassIdentification", 0, 1),
        MethodDef::read("GetLockable", 0, 1),
        MethodDef::write("SetLockNoReadWrite", 0, 0).with_aliases(&["LockTotal"]),
        MethodDef::write("Unlock", 0, 0),
        MethodDef::read("GetRole", 0, 1),
        MethodDef::write("SetLockNoWrite", 0, 0).with_aliases(&["LockReadOnly"]),
        MethodDef::read("GetLockState", 0, 1),
    ],
    properties: &[
        PropertyDef::read_only("ClassID", "OcaClassID", None),
        PropertyDef::read_only("ClassVersion", "OcaClassVersionNumber", None),
        PropertyDef::read_only("ObjectNumber", "OcaONo", None),
        PropertyDef::read_only("Lockable", "OcaBoolean", Some(METHOD_GET_LOCKABLE)),
        PropertyDef::read_only("Role", "OcaString", Some(METHOD_GET_ROLE)),
        PropertyDef::read_only("LockState", "OcaLockState", Some(METHOD_GET_LOCK_STATE)),
    ],
    events: &[EventDef::new(
        "PropertyChanged",
        "OcaPropertyChangedEventData",
    )],
};

/// The universal state every AES70 object carries, and the level-1 behaviour over it.
///
/// Every generated class embeds one, transitively: `OcaSwitch` → `OcaActuator` →
/// `OcaWorker` → `OcaRoot`. Identity is bound once, at construction, which is what lets
/// [`OcaObject`](crate::OcaObject)'s identity accessors be provided methods rather than
/// 119 hand-written ones.
///
/// # `class` is the *leaf's* class
///
/// `OcaRoot::new` takes the concrete class's [`ClassDef`], not `&OCA_ROOT`. That is what
/// makes `GetClassIdentification` on an `OcaSwitch` answer `1.1.1.4` rather than `1` —
/// AES70.js's `find_best_class` walks the returned lineage key to pick a control class, so
/// answering the wrong level makes the object unusable to a controller.
///
/// ```
/// # use oca_core::{OcaRoot, Role, OCA_ROOT};
/// # use oca_types::ONo;
/// let root = OcaRoot::new(&OCA_ROOT, ONo::new(4096), Role::new("Gain"), ONo::new(100), true);
/// assert_eq!(root.object_number(), ONo::new(4096));
/// assert!(root.is_lockable());
/// ```
#[derive(Clone, Copy)]
pub struct OcaRoot {
    class: &'static ClassDef,
    ono: ONo,
    role: Role,
    owner: ONo,
    lockable: bool,
    lock: ObjectLock,
}

impl OcaRoot {
    /// Binds an object's identity.
    ///
    /// `class` must be the *concrete* class's definition. `owner` is the containing block,
    /// or [`ONo::NONE`] for a manager or the root block. `lockable` becomes the read-only
    /// `Lockable` property; a non-lockable object answers
    /// [`OcaStatus::NotImplemented`](oca_types::OcaStatus::NotImplemented) to every locking command (AES70-1 §26 rule 2).
    #[must_use]
    pub const fn new(
        class: &'static ClassDef,
        ono: ONo,
        role: Role,
        owner: ONo,
        lockable: bool,
    ) -> OcaRoot {
        OcaRoot {
            class,
            ono,
            role,
            owner,
            lockable,
            lock: ObjectLock::UNLOCKED,
        }
    }

    /// A manager: a fixed reserved object number, no containing block, lockable.
    #[must_use]
    pub const fn manager(class: &'static ClassDef, ono: ONo, role: Role) -> OcaRoot {
        OcaRoot::new(class, ono, role, ONo::NONE, true)
    }

    /// The device's root block: object number 100, the reserved empty role, no owner.
    #[must_use]
    pub const fn root_block(class: &'static ClassDef) -> OcaRoot {
        OcaRoot::new(
            class,
            oca_types::ONO_ROOT_BLOCK,
            Role::EMPTY,
            ONo::NONE,
            true,
        )
    }

    /// The concrete class this object is an instance of.
    #[must_use]
    pub const fn class(&self) -> &'static ClassDef {
        self.class
    }

    /// The object number (`OcaRoot` property `1.3`).
    #[must_use]
    pub const fn object_number(&self) -> ONo {
        self.ono
    }

    /// The role (`OcaRoot` property `1.5`).
    #[must_use]
    pub const fn role(&self) -> Role {
        self.role
    }

    /// The containing block, or [`ONo::NONE`].
    ///
    /// Not an `OcaRoot` property — `Owner` is introduced at level 2 by `OcaWorker` (`2.4`,
    /// getter `GetOwner` = method `2.10`) and `OcaAgent` (`2.2`, getter `2.3`). It lives
    /// here because containment is universal structure that
    /// [`ObjectTree`](crate::ObjectTree) must validate and traverse for every object,
    /// managers included.
    #[must_use]
    pub const fn owner(&self) -> ONo {
        self.owner
    }

    /// Whether this object supports locking (`OcaRoot` property `1.4`).
    #[must_use]
    pub const fn is_lockable(&self) -> bool {
        self.lockable
    }

    /// The current lock.
    #[must_use]
    pub const fn lock(&self) -> ObjectLock {
        self.lock
    }

    /// Mutable access to the lock, for the tree's session-release sweep.
    pub const fn lock_mut(&mut self) -> &mut ObjectLock {
        &mut self.lock
    }

    /// Drops this object's lock if `session` holds it. Returns `true` if one was released.
    pub const fn release_session(&mut self, session: SessionId) -> bool {
        self.lock.release_if_held_by(session)
    }

    /// Handles a method defined at level 1, or reports [`Invoked::Unhandled`].
    ///
    /// The terminus of every class's dispatch cascade.
    ///
    /// # Lock semantics
    ///
    /// The dispatcher has already refused the call if another session's lock forbids it
    /// (see [`ObjectLock::blocks`]), so anything arriving here is either from the lock
    /// holder or from a session facing an unlocked object. That is what makes the rules
    /// below short:
    ///
    /// * A non-lockable object answers [`OcaStatus::NotImplemented`](oca_types::OcaStatus::NotImplemented) to `1.3`, `1.4` and
    ///   `1.6` (AES70-1 §26 rule 2). `GetLockable` and `GetLockState` still work — a
    ///   controller must be able to discover that an object cannot be locked.
    /// * `SetLockNoReadWrite` and `SetLockNoWrite` take the lock when it is free and
    ///   upgrade or downgrade it when the caller already holds it (AES70-1 §26 rule 8).
    /// * `Unlock` is idempotent: unlocking an unlocked object succeeds. A defensive
    ///   `Unlock()` from a controller must not become a protocol error.
    ///
    /// # Errors
    ///
    /// A [`MethodError`] carrying the status for the response.
    pub fn call_root(
        &mut self,
        cx: &mut CallContext<'_>,
        method: MethodId,
        params: &mut Reader<'_>,
        out: &mut dyn Writer,
    ) -> MethodResult {
        if method.def_level != 1 {
            return Ok(Invoked::Unhandled);
        }
        // No `OcaRoot` method takes input parameters. The dispatcher rejects a parameter
        // block nothing consumed, so this level does not have to.
        let _ = params;
        let session = cx.session();
        match method.index {
            // 1.1 GetClassIdentification -> OcaClassIdentification
            1 => {
                self.class.class_id.encode(&mut *out)?;
                self.class.class_version.encode(&mut *out)?;
                Ok(Invoked::ok(1))
            }
            // 1.2 GetLockable -> OcaBoolean
            2 => {
                self.lockable.encode(&mut *out)?;
                Ok(Invoked::ok(1))
            }
            // 1.3 SetLockNoReadWrite (alias LockTotal)
            3 => self.set_lock(LockState::LockNoReadWrite, session),
            // 1.4 Unlock
            4 => {
                if !self.lockable {
                    return Err(MethodError::NOT_IMPLEMENTED);
                }
                self.lock.clear();
                Ok(Invoked::NONE)
            }
            // 1.5 GetRole -> OcaString
            5 => {
                self.role.encode(&mut *out)?;
                Ok(Invoked::ok(1))
            }
            // 1.6 SetLockNoWrite (alias LockReadOnly)
            6 => self.set_lock(LockState::LockNoWrite, session),
            // 1.7 GetLockState -> OcaLockState
            7 => {
                self.lock.state().encode(&mut *out)?;
                Ok(Invoked::ok(1))
            }
            _ => Ok(Invoked::Unhandled),
        }
    }

    fn set_lock(&mut self, state: LockState, session: SessionId) -> MethodResult {
        if !self.lockable {
            return Err(MethodError::NOT_IMPLEMENTED);
        }
        self.lock.acquire(state, session);
        Ok(Invoked::NONE)
    }

    /// Writes a level-1 property's value, or reports [`PropertyRead::Unhandled`].
    ///
    /// The terminus of every class's `get_property` cascade.
    ///
    /// # Errors
    ///
    /// A [`MethodError`] if the value could not be marshalled.
    pub fn get_root_property(&self, id: PropertyId, out: &mut dyn Writer) -> PropertyResult {
        if id.def_level != 1 {
            return Ok(PropertyRead::Unhandled);
        }
        match id.index {
            1 => self.class.class_id.encode(out)?,
            2 => self.class.class_version.encode(out)?,
            3 => self.ono.encode(out)?,
            4 => self.lockable.encode(out)?,
            5 => self.role.encode(out)?,
            6 => self.lock.state().encode(out)?,
            _ => return Ok(PropertyRead::Unhandled),
        }
        Ok(PropertyRead::Encoded)
    }

    /// Decodes an `OcaLockState` from a parameter block.
    ///
    /// Convenience for generated code; kept here so the enum's wire form has exactly one
    /// reader.
    ///
    /// # Errors
    ///
    /// [`MethodError`] carrying [`OcaStatus::BadFormat`](oca_types::OcaStatus::BadFormat) for an undefined value.
    pub fn decode_lock_state(params: &mut Reader<'_>) -> Result<LockState, MethodError> {
        Ok(LockState::decode(params)?)
    }
}

impl fmt::Debug for OcaRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OcaRoot")
            .field("class", &self.class.name)
            .field("ono", &self.ono)
            .field("role", &self.role)
            .field("owner", &self.owner)
            .field("lockable", &self.lockable)
            .field("lock", &self.lock)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::DiscardEvents;
    use crate::tree::Topology;
    use oca_codec::SliceWriter;
    use oca_types::OcaStatus;

    const A: SessionId = SessionId::new(1);
    const B: SessionId = SessionId::new(2);

    fn invoke(
        root: &mut OcaRoot,
        session: SessionId,
        method: MethodId,
        out: &mut [u8],
    ) -> (MethodResult, usize) {
        let mut events = DiscardEvents;
        let mut scratch = [0u8; 64];
        let mut cx = CallContext::new(session, Topology::EMPTY, &mut events, &mut scratch);
        let mut params = Reader::new(&[]);
        let mut w = SliceWriter::new(out);
        let result = root.call_root(&mut cx, method, &mut params, &mut w);
        let len = w.len();
        (result, len)
    }

    fn sample() -> OcaRoot {
        OcaRoot::new(
            &OCA_ROOT,
            ONo::new(4096),
            Role::new("Gain"),
            oca_types::ONO_ROOT_BLOCK,
            true,
        )
    }

    #[test]
    fn class_identification_reports_the_leaf_class() {
        let mut root = sample();
        let mut out = [0u8; 32];
        let (result, len) = invoke(&mut root, A, METHOD_GET_CLASS_IDENTIFICATION, &mut out);
        assert_eq!(result.unwrap(), Invoked::ok(1));
        // String16 count 1, level 1, then version 3.
        assert_eq!(&out[..len], &[0x00, 0x01, 0x00, 0x01, 0x00, 0x03]);
    }

    #[test]
    fn get_role_marshals_an_oca_string() {
        let mut root = sample();
        let mut out = [0u8; 32];
        let (result, len) = invoke(&mut root, A, METHOD_GET_ROLE, &mut out);
        assert_eq!(result.unwrap(), Invoked::ok(1));
        assert_eq!(&out[..len], b"\x00\x04Gain");
    }

    #[test]
    fn lock_is_recorded_against_the_calling_session() {
        let mut root = sample();
        let mut out = [0u8; 8];
        invoke(&mut root, A, METHOD_SET_LOCK_NO_READ_WRITE, &mut out)
            .0
            .unwrap();
        assert_eq!(root.lock().state(), LockState::LockNoReadWrite);
        assert_eq!(root.lock().holder(), Some(A));

        // The holder may downgrade; rule 8.
        invoke(&mut root, A, METHOD_SET_LOCK_NO_WRITE, &mut out)
            .0
            .unwrap();
        assert_eq!(root.lock().state(), LockState::LockNoWrite);

        let (result, len) = invoke(&mut root, A, METHOD_GET_LOCK_STATE, &mut out);
        assert_eq!(result.unwrap(), Invoked::ok(1));
        assert_eq!(&out[..len], &[LockState::LockNoWrite.as_u8()]);

        invoke(&mut root, A, METHOD_UNLOCK, &mut out).0.unwrap();
        assert_eq!(root.lock().state(), LockState::NoLock);
        // Idempotent.
        assert!(invoke(&mut root, B, METHOD_UNLOCK, &mut out).0.is_ok());
    }

    #[test]
    fn non_lockable_objects_refuse_lock_commands() {
        let mut root = OcaRoot::new(
            &OCA_ROOT,
            ONo::new(4097),
            Role::new("Fixed"),
            oca_types::ONO_ROOT_BLOCK,
            false,
        );
        let mut out = [0u8; 8];
        for method in [
            METHOD_SET_LOCK_NO_READ_WRITE,
            METHOD_SET_LOCK_NO_WRITE,
            METHOD_UNLOCK,
        ] {
            let (result, _) = invoke(&mut root, A, method, &mut out);
            assert_eq!(result.unwrap_err().status(), OcaStatus::NotImplemented);
        }
        // But discovery still works.
        let (result, len) = invoke(&mut root, A, METHOD_GET_LOCKABLE, &mut out);
        assert_eq!(result.unwrap(), Invoked::ok(1));
        assert_eq!(&out[..len], &[0]);
        assert!(invoke(&mut root, A, METHOD_GET_LOCK_STATE, &mut out)
            .0
            .is_ok());
    }

    #[test]
    fn unknown_level_one_index_is_unhandled() {
        let mut root = sample();
        let mut out = [0u8; 8];
        let (result, _) = invoke(&mut root, A, MethodId::new(1, 8), &mut out);
        assert_eq!(result.unwrap(), Invoked::Unhandled);
        let (result, _) = invoke(&mut root, A, MethodId::new(1, 0), &mut out);
        assert_eq!(result.unwrap(), Invoked::Unhandled);
        // Another level is not ours to answer.
        let (result, _) = invoke(&mut root, A, MethodId::new(2, 1), &mut out);
        assert_eq!(result.unwrap(), Invoked::Unhandled);
    }

    #[test]
    fn every_level_one_property_is_readable() {
        let root = sample();
        let expected: [(PropertyId, &[u8]); 6] = [
            (PROPERTY_CLASS_ID, &[0x00, 0x01, 0x00, 0x01]),
            (PROPERTY_CLASS_VERSION, &[0x00, 0x03]),
            (PROPERTY_OBJECT_NUMBER, &[0x00, 0x00, 0x10, 0x00]),
            (PROPERTY_LOCKABLE, &[0x01]),
            (PROPERTY_ROLE, b"\x00\x04Gain"),
            (PROPERTY_LOCK_STATE, &[0x00]),
        ];
        for (id, bytes) in expected {
            let mut buf = [0u8; 32];
            let mut w = SliceWriter::new(&mut buf);
            assert_eq!(
                root.get_root_property(id, &mut w).unwrap(),
                PropertyRead::Encoded
            );
            assert_eq!(w.written(), bytes, "property {id}");
        }
        let mut buf = [0u8; 8];
        let mut w = SliceWriter::new(&mut buf);
        assert_eq!(
            root.get_root_property(PropertyId::new(1, 7), &mut w)
                .unwrap(),
            PropertyRead::Unhandled
        );
        assert_eq!(
            root.get_root_property(PropertyId::new(2, 1), &mut w)
                .unwrap(),
            PropertyRead::Unhandled
        );
    }
}
