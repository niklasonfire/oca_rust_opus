//! A synthetic class hierarchy, standing in for the generated classes that do not exist
//! yet.
//!
//! It is deliberately shaped like the real thing: composition-as-inheritance, a match
//! cascade per definition level that forwards downwards, and a static [`ClassDef`] chain
//! alongside it. Class indices `90` are used so nothing here can be confused with a real
//! AES70 class.
//!
//! ```text
//! OcaRoot          1              (from oca-core)
//! +- TestWorker    1.90     L2    Label, Owner; declares Nap and never implements it
//! |  +- TestPart   1.90.1   L3    introduces nothing at all
//! |  |  +- TestSwitch 1.90.1.1 L4 Position
//! |  +- TestBlock  1.90.2   L3    GetActionObjects 3.5 / ...Recursive 3.6
//! +- TestManager   1.3.90   L3    via a metadata-only OcaManager at 1.3
//! ```

#![allow(dead_code)]

use oca_codec::{Decode, Encode, OcaString, Reader, SliceWriter, Writer};
use oca_core::{
    CallContext, ClassDef, EventDef, EventSink, Invoked, MethodDef, MethodError, MethodResult,
    ObjectTree, OcaObject, OcaRoot, PropertyDef, PropertyRead, PropertyResult, Role, SessionId,
    OCA_ROOT,
};
use oca_types::{ClassId, ClassVersion, EventId, MethodId, ONo, PropertyId};

// ---------------------------------------------------------------------------------
// Class metadata
// ---------------------------------------------------------------------------------

pub static TEST_WORKER: ClassDef = ClassDef {
    name: "TestWorker",
    class_id: ClassId::new(&[1, 90]),
    class_version: ClassVersion::new(1),
    def_level: 2,
    parent: Some(&OCA_ROOT),
    methods: &[
        MethodDef::read("GetLabel", 0, 1),
        MethodDef::write("SetLabel", 1, 0),
        MethodDef::read("GetOwner", 0, 1),
        // Declared by the class, never implemented: must answer NotImplemented, not
        // BadMethod (AES70-2 §B.3.0).
        MethodDef::write("Nap", 0, 0),
    ],
    properties: &[
        PropertyDef::read_write(
            "Label",
            "OcaString",
            Some(MethodId::new(2, 1)),
            Some(MethodId::new(2, 2)),
        ),
        PropertyDef::read_only("Owner", "OcaONo", Some(MethodId::new(2, 3))),
    ],
    events: &[],
};

/// A level that introduces nothing, so dispatch must skip straight past it.
pub static TEST_PART: ClassDef = ClassDef {
    name: "TestPart",
    class_id: ClassId::new(&[1, 90, 1]),
    class_version: ClassVersion::new(1),
    def_level: 3,
    parent: Some(&TEST_WORKER),
    methods: &[],
    properties: &[],
    events: &[],
};

pub static TEST_SWITCH: ClassDef = ClassDef {
    name: "TestSwitch",
    class_id: ClassId::new(&[1, 90, 1, 1]),
    class_version: ClassVersion::new(2),
    def_level: 4,
    parent: Some(&TEST_PART),
    methods: &[
        MethodDef::read("GetPosition", 0, 1),
        MethodDef::write("SetPosition", 1, 0),
    ],
    properties: &[PropertyDef::read_write(
        "Position",
        "OcaUint16",
        Some(MethodId::new(4, 1)),
        Some(MethodId::new(4, 2)),
    )],
    events: &[],
};

/// Mirrors `OcaBlock`'s real method numbering: enumeration is `3.5` and `3.6`, so indices
/// 1..=4 exist as declared-but-unimplemented stubs.
pub static TEST_BLOCK: ClassDef = ClassDef {
    name: "TestBlock",
    class_id: ClassId::new(&[1, 90, 2]),
    class_version: ClassVersion::new(1),
    def_level: 3,
    parent: Some(&TEST_WORKER),
    methods: &[
        MethodDef::read("GetType", 0, 1),
        MethodDef::write("ConstructActionObject", 2, 1),
        MethodDef::write("ConstructBlockUsingFactory", 1, 1),
        MethodDef::write("DeleteMember", 1, 0),
        MethodDef::read("GetActionObjects", 0, 1).with_aliases(&["GetMembers"]),
        MethodDef::read("GetActionObjectsRecursive", 0, 1).with_aliases(&["GetMembersRecursive"]),
    ],
    properties: &[PropertyDef::read_only(
        "ActionObjects",
        "OcaList<OcaObjectIdentification>",
        Some(MethodId::new(3, 5)),
    )],
    events: &[],
};

/// Metadata-only stand-in for `OcaManager` (`1.3`), so tree validation can recognise
/// managers by lineage.
pub static OCA_MANAGER: ClassDef = ClassDef {
    name: "OcaManager",
    class_id: ClassId::new(&[1, 3]),
    class_version: ClassVersion::new(3),
    def_level: 2,
    parent: Some(&OCA_ROOT),
    methods: &[],
    properties: &[],
    events: &[],
};

pub static TEST_MANAGER: ClassDef = ClassDef {
    name: "TestManager",
    class_id: ClassId::new(&[1, 3, 90]),
    class_version: ClassVersion::new(1),
    def_level: 3,
    parent: Some(&OCA_MANAGER),
    methods: &[MethodDef::read("GetSomething", 0, 1)],
    properties: &[],
    events: &[EventDef::new("SomethingHappened", "OcaEmptyEventData")],
};

pub const PROPERTY_LABEL: PropertyId = PropertyId::new(2, 1);
pub const PROPERTY_POSITION: PropertyId = PropertyId::new(4, 1);
pub const METHOD_GET_LABEL: MethodId = MethodId::new(2, 1);
pub const METHOD_SET_LABEL: MethodId = MethodId::new(2, 2);
pub const METHOD_GET_OWNER: MethodId = MethodId::new(2, 3);
pub const METHOD_NAP: MethodId = MethodId::new(2, 4);
pub const METHOD_GET_POSITION: MethodId = MethodId::new(4, 1);
pub const METHOD_SET_POSITION: MethodId = MethodId::new(4, 2);

// ---------------------------------------------------------------------------------
// Level 2: TestWorker
// ---------------------------------------------------------------------------------

#[derive(Debug)]
pub struct TestWorker {
    pub base: OcaRoot,
    /// Reuses `Role`'s inline string buffer; a generated class would have its own.
    pub label: Role,
}

impl TestWorker {
    pub fn new(base: OcaRoot, label: &str) -> TestWorker {
        TestWorker {
            base,
            label: Role::new(label),
        }
    }

    pub fn dispatch_chain(
        &mut self,
        cx: &mut CallContext<'_>,
        method: MethodId,
        params: &mut Reader<'_>,
        out: &mut dyn Writer,
    ) -> MethodResult {
        if method.def_level == 2 {
            return match method.index {
                1 => {
                    self.label.encode(&mut *out)?;
                    Ok(Invoked::ok(1))
                }
                2 => {
                    let value = OcaString::decode(params)?;
                    self.label =
                        Role::try_new(value.as_str()).map_err(|_| MethodError::OUT_OF_RANGE)?;
                    cx.property_current_changed(
                        self.base.object_number(),
                        PROPERTY_LABEL,
                        &self.label,
                    )?;
                    Ok(Invoked::NONE)
                }
                3 => {
                    self.base.owner().encode(&mut *out)?;
                    Ok(Invoked::ok(1))
                }
                // Index 4 is `Nap`: declared above, deliberately not implemented here.
                _ => Ok(Invoked::Unhandled),
            };
        }
        self.base.call_root(cx, method, params, out)
    }

    pub fn property_chain(&self, id: PropertyId, out: &mut dyn Writer) -> PropertyResult {
        if id.def_level == 2 {
            return match id.index {
                1 => {
                    self.label.encode(out)?;
                    Ok(PropertyRead::Encoded)
                }
                2 => {
                    self.base.owner().encode(out)?;
                    Ok(PropertyRead::Encoded)
                }
                _ => Ok(PropertyRead::Unhandled),
            };
        }
        self.base.get_root_property(id, out)
    }
}

// ---------------------------------------------------------------------------------
// Level 3: TestPart (introduces nothing)
// ---------------------------------------------------------------------------------

#[derive(Debug)]
pub struct TestPart {
    pub base: TestWorker,
}

impl TestPart {
    pub fn dispatch_chain(
        &mut self,
        cx: &mut CallContext<'_>,
        method: MethodId,
        params: &mut Reader<'_>,
        out: &mut dyn Writer,
    ) -> MethodResult {
        // No members at level 3: nothing to match, forward unconditionally.
        self.base.dispatch_chain(cx, method, params, out)
    }

    pub fn property_chain(&self, id: PropertyId, out: &mut dyn Writer) -> PropertyResult {
        self.base.property_chain(id, out)
    }
}

// ---------------------------------------------------------------------------------
// Level 4: TestSwitch
// ---------------------------------------------------------------------------------

#[derive(Debug)]
pub struct TestSwitch {
    pub base: TestPart,
    pub position: u16,
}

impl TestSwitch {
    pub fn new(ono: ONo, role: &str, owner: ONo, lockable: bool) -> TestSwitch {
        TestSwitch {
            base: TestPart {
                base: TestWorker::new(
                    OcaRoot::new(&TEST_SWITCH, ono, Role::new(role), owner, lockable),
                    role,
                ),
            },
            position: 0,
        }
    }
}

impl OcaObject for TestSwitch {
    fn root(&self) -> &OcaRoot {
        &self.base.base.base
    }

    fn root_mut(&mut self) -> &mut OcaRoot {
        &mut self.base.base.base
    }

    fn call(
        &mut self,
        cx: &mut CallContext<'_>,
        method: MethodId,
        params: &mut Reader<'_>,
        out: &mut dyn Writer,
    ) -> MethodResult {
        if method.def_level == 4 {
            return match method.index {
                1 => {
                    self.position.encode(&mut *out)?;
                    Ok(Invoked::ok(1))
                }
                2 => {
                    self.position = u16::decode(params)?;
                    let ono = self.object_number();
                    cx.property_current_changed(ono, PROPERTY_POSITION, &self.position)?;
                    Ok(Invoked::NONE)
                }
                _ => Ok(Invoked::Unhandled),
            };
        }
        self.base.dispatch_chain(cx, method, params, out)
    }

    fn get_property(&self, id: PropertyId, out: &mut dyn Writer) -> PropertyResult {
        if id.def_level == 4 {
            return match id.index {
                1 => {
                    self.position.encode(out)?;
                    Ok(PropertyRead::Encoded)
                }
                _ => Ok(PropertyRead::Unhandled),
            };
        }
        self.base.property_chain(id, out)
    }
}

// ---------------------------------------------------------------------------------
// Level 3: TestBlock
// ---------------------------------------------------------------------------------

#[derive(Debug)]
pub struct TestBlock {
    pub base: TestWorker,
}

impl TestBlock {
    pub fn new(ono: ONo, role: &str, owner: ONo) -> TestBlock {
        TestBlock {
            base: TestWorker::new(
                OcaRoot::new(&TEST_BLOCK, ono, Role::new(role), owner, true),
                role,
            ),
        }
    }

    pub fn root_block() -> TestBlock {
        TestBlock {
            base: TestWorker::new(OcaRoot::root_block(&TEST_BLOCK), ""),
        }
    }
}

impl OcaObject for TestBlock {
    fn root(&self) -> &OcaRoot {
        &self.base.base
    }

    fn root_mut(&mut self) -> &mut OcaRoot {
        &mut self.base.base
    }

    fn call(
        &mut self,
        cx: &mut CallContext<'_>,
        method: MethodId,
        params: &mut Reader<'_>,
        out: &mut dyn Writer,
    ) -> MethodResult {
        if method.def_level == 3 {
            let ono = self.base.base.object_number();
            return match method.index {
                // 3.5 GetActionObjects (GetMembers) -> OcaList<OcaObjectIdentification>
                5 => {
                    cx.topology().encode_members(ono, &mut *out)?;
                    Ok(Invoked::ok(1))
                }
                // 3.6 GetActionObjectsRecursive -> OcaList<OcaBlockMember>
                6 => {
                    cx.topology().encode_members_recursive(ono, &mut *out)?;
                    Ok(Invoked::ok(1))
                }
                // 3.1..3.4 are declared but not implemented.
                _ => Ok(Invoked::Unhandled),
            };
        }
        self.base.dispatch_chain(cx, method, params, out)
    }

    fn get_property(&self, id: PropertyId, out: &mut dyn Writer) -> PropertyResult {
        if id.def_level == 3 {
            return Ok(PropertyRead::Unhandled);
        }
        self.base.property_chain(id, out)
    }
}

// ---------------------------------------------------------------------------------
// Level 3: TestManager
// ---------------------------------------------------------------------------------

#[derive(Debug)]
pub struct TestManager {
    pub base: OcaRoot,
}

impl TestManager {
    pub fn new(ono: ONo, role: &str) -> TestManager {
        TestManager {
            base: OcaRoot::manager(&TEST_MANAGER, ono, Role::new(role)),
        }
    }
}

impl OcaObject for TestManager {
    fn root(&self) -> &OcaRoot {
        &self.base
    }

    fn root_mut(&mut self) -> &mut OcaRoot {
        &mut self.base
    }

    fn call(
        &mut self,
        cx: &mut CallContext<'_>,
        method: MethodId,
        params: &mut Reader<'_>,
        out: &mut dyn Writer,
    ) -> MethodResult {
        if method.def_level == 3 && method.index == 1 {
            42u16.encode(&mut *out)?;
            return Ok(Invoked::ok(1));
        }
        self.base.call_root(cx, method, params, out)
    }

    fn get_property(&self, id: PropertyId, out: &mut dyn Writer) -> PropertyResult {
        self.base.get_root_property(id, out)
    }
}

// ---------------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------------

/// Records everything an object emits, so tests can assert on notifications.
#[derive(Debug, Default)]
pub struct RecordingSink {
    pub events: Vec<(ONo, EventId, Vec<u8>)>,
}

impl RecordingSink {
    pub fn take(&mut self) -> Vec<(ONo, EventId, Vec<u8>)> {
        core::mem::take(&mut self.events)
    }
}

impl EventSink for RecordingSink {
    fn emit(&mut self, emitter: ONo, event: EventId, data: &[u8]) {
        self.events.push((emitter, event, data.to_vec()));
    }
}

/// Sends one command and returns `(status, output parameters)`.
pub fn invoke(
    tree: &mut ObjectTree<'_>,
    sink: &mut RecordingSink,
    session: SessionId,
    target: ONo,
    method: MethodId,
    params: &[u8],
) -> (oca_types::OcaStatus, Vec<u8>) {
    use oca_codec::{Ocp1Command, Ocp1Parameters};
    use oca_types::Handle;

    let parameters = if params.is_empty() {
        Ocp1Parameters::EMPTY
    } else {
        Ocp1Parameters::new(1, params).expect("valid parameter block")
    };
    let command = Ocp1Command::new(true, Handle::new(7), target, method, parameters);

    let mut buf = [0u8; 4096];
    let mut scratch = [0u8; 1024];
    let mut writer = SliceWriter::new(&mut buf);
    let outcome = tree
        .dispatch(session, &command, sink, &mut scratch, &mut writer)
        .completed()
        .unwrap();
    let written = if outcome.is_ok() {
        writer.written().to_vec()
    } else {
        Vec::new()
    };
    (outcome.status, written)
}

/// As [`invoke`], but with an explicit `ParameterCount` for malformed-input tests.
pub fn invoke_raw(
    tree: &mut ObjectTree<'_>,
    sink: &mut RecordingSink,
    session: SessionId,
    target: ONo,
    method: MethodId,
    count: u8,
    params: &[u8],
) -> oca_types::OcaStatus {
    use oca_codec::{Ocp1Command, Ocp1Parameters};
    use oca_types::Handle;

    let parameters = Ocp1Parameters::new(count, params).expect("consistent parameter block");
    let command = Ocp1Command::new(true, Handle::new(7), target, method, parameters);
    let mut buf = [0u8; 4096];
    let mut scratch = [0u8; 1024];
    let mut writer = SliceWriter::new(&mut buf);
    tree.dispatch(session, &command, sink, &mut scratch, &mut writer)
        .completed()
        .unwrap()
        .status
}
