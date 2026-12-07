//! The device's object tree: [`ObjectTree`], its immutable [`Topology`], and dispatch.

use core::fmt;

use oca_codec::{CodecError, Encode, OcaListRef, OcaString, Ocp1Command, SliceWriter, Writer};
use oca_types::{
    ClassId, Handle, MethodId, ONo, OcaStatus, PropertyId, ONO_FIRST_APPLICATION, ONO_ROOT_BLOCK,
};

use crate::backing::{
    emit_backed_change, CommandDeferral, Completion, CompletionError, CompletionTicket,
    DeferredResponse, PendingTable, PropertyBacking,
};
use crate::class::{ClassDef, PropertyAccess};
use crate::event::{
    encode_property_changed_with, EventSink, PropertyChangeType, EVENT_PROPERTY_CHANGED,
};
use crate::injection::{encoding_matches, BackingValueCache};
use crate::lock::{Access, SessionId};
use crate::object::{CallContext, Invoked, MethodError, OcaObject, PropertyRead};
use crate::role::Role;
use crate::root::{CLASS_ID_OCA_MANAGER, OCA_ROOT};

#[cfg(feature = "alloc")]
const MAX_CONFIGURED_PENDING_COMMANDS: usize = u16::MAX as usize;

// Actual Node indices are bounded by isize::MAX / size_of::<Node>().
// The high bit is available for marking validated owner chains during construction.
const ROOTED: usize = 1 << (usize::BITS - 1);
const NO_PARENT: usize = ROOTED - 1;

/// The immutable facts about one object: everything traversal needs, nothing that changes.
///
/// Cached at construction from the object itself. The cache exists for two reasons, both
/// structural rather than performance:
///
/// * **Aliasing.** `GetActionObjects` runs *inside* a block object, so the block is
///   mutably borrowed while it needs to read its members' object numbers and class ids.
///   Splitting the shape out of the behaviour is what makes that expressible without
///   `unsafe`, interior mutability or a second pass.
/// * **Immutability.** ADR-0001 fixes the tree's shape at construction. Copying the shape
///   once, validating it, and then only reading it makes that a property of the type
///   rather than a convention.
#[derive(Clone, Copy)]
pub struct Node {
    ono: ONo,
    owner: ONo,
    role: Role,
    class: &'static ClassDef,
    // At array slot i these index the i-th entry in each sorted order. The
    // rest of the fields describe the i-th object in construction order.
    by_ono: usize,
    by_role: usize,
    parent: usize,
}

impl Node {
    /// The placeholder a caller fills the scratch array with before
    /// [`ObjectTree::build`] overwrites it.
    pub const UNSET: Node = Node {
        ono: ONo::NONE,
        owner: ONo::NONE,
        role: Role::EMPTY,
        class: &OCA_ROOT,
        by_ono: 0,
        by_role: 0,
        parent: NO_PARENT,
    };

    /// The object number.
    #[must_use]
    pub const fn object_number(&self) -> ONo {
        self.ono
    }

    /// The containing block, or [`ONo::NONE`] for a manager or the root block.
    #[must_use]
    pub const fn owner(&self) -> ONo {
        self.owner
    }

    /// The object's role within its block.
    #[must_use]
    pub const fn role(&self) -> Role {
        self.role
    }

    /// The object's class.
    #[must_use]
    pub const fn class(&self) -> &'static ClassDef {
        self.class
    }

    /// Returns `true` if this object is a manager, i.e. derives from `OcaManager` (`1.3`).
    #[must_use]
    pub fn is_manager(&self) -> bool {
        self.class.is_a(&CLASS_ID_OCA_MANAGER)
    }

    /// Returns `true` if this is the device's root block.
    #[must_use]
    pub fn is_root_block(&self) -> bool {
        self.ono == ONO_ROOT_BLOCK
    }

    /// Marshals this object as an `OcaObjectIdentification`.
    ///
    /// `u32 ONo ‖ String16 ClassID ‖ u16 ClassVersion` — the element type of the list
    /// `GetActionObjects` returns.
    ///
    /// # Errors
    ///
    /// Whatever `w` reports.
    pub fn encode_identification<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        self.ono.encode(w)?;
        self.class.class_id.encode(w)?;
        self.class.class_version.encode(w)
    }

    /// Byte length of this object's `OcaObjectIdentification`.
    #[must_use]
    pub fn identification_len(&self) -> usize {
        4 + self.class.class_id.encoded_len() + 2
    }
}

impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Node")
            .field("ono", &self.ono)
            .field("owner", &self.owner)
            .field("role", &self.role)
            .field("class", &self.class.name)
            .finish()
    }
}

/// Why a device's object tree could not be assembled.
///
/// Construction validates the tree's shape and prepares its pending command storage.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum TreeError {
    /// The `nodes` scratch slice and the `objects` slice have different lengths.
    LengthMismatch {
        /// Length of the node array.
        nodes: usize,
        /// Length of the object array.
        objects: usize,
    },
    /// An object reported object number zero, which AES70-1 §8.1 rule 3 forbids.
    ZeroObjectNumber {
        /// Position in the object array.
        index: usize,
    },
    /// Two objects share an object number (AES70-1 §8.1 rule 2).
    DuplicateObjectNumber(ONo),
    /// An object's configured properties violate a class constraint.
    InvalidObjectState {
        /// The object with invalid configuration.
        ono: ONo,
        /// The class's validation status.
        status: OcaStatus,
    },
    /// No object has object number 100.
    ///
    /// AES70-2 Table B.1 makes the root block mandatory for every device, and AES70.js's
    /// controller hard-codes ONo 100 with no discovery step.
    MissingRootBlock,
    /// A non-manager application object sits in the reserved range 1..=4095.
    ///
    /// AES70.js's `CheckTree` test asserts `ObjectNumber >= 4096` on every object it
    /// reaches through the block tree.
    ReservedObjectNumber(ONo),
    /// A manager sits outside the reserved range, or is not at a defined manager number.
    ManagerObjectNumber(ONo),
    /// A manager declares a containing block. Managers belong to none (AES70-1 §10.1).
    ManagerHasOwner(ONo),
    /// The root block declares a containing block.
    RootBlockHasOwner(ONo),
    /// An object other than the root block has the empty role, which is reserved for it
    /// (AES70-1 §8.3.1).
    EmptyRole(ONo),
    /// The root block's role is not empty.
    RootBlockRoleNotEmpty,
    /// Two members of one block share a role.
    DuplicateRole {
        /// The block both objects belong to.
        owner: ONo,
        /// The second object found with the role.
        ono: ONo,
        /// The colliding role.
        role: Role,
    },
    /// An object names a container that is not in the tree.
    UnknownOwner {
        /// The object with the dangling reference.
        ono: ONo,
        /// The container it named.
        owner: ONo,
    },
    /// Following an object's owner chain never reaches the root block.
    ///
    /// Catches both containment cycles and objects hanging off a detached subtree.
    Unrooted(ONo),
    /// The pending command capacity exceeded 65,535 slots or could not be allocated.
    #[cfg(feature = "alloc")]
    PendingCapacity {
        /// The number of slots requested.
        requested: usize,
    },
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TreeError::LengthMismatch { nodes, objects } => write!(
                f,
                "node scratch array has {nodes} entries but there are {objects} objects"
            ),
            TreeError::ZeroObjectNumber { index } => {
                write!(f, "object at index {index} has object number 0")
            }
            TreeError::DuplicateObjectNumber(ono) => write!(f, "object number {ono} is used twice"),
            TreeError::InvalidObjectState { ono, status } => {
                write!(f, "object {ono} has invalid configuration: {status:?}")
            }
            TreeError::MissingRootBlock => {
                write!(
                    f,
                    "no root block: every device needs an OcaBlock at ONo 100"
                )
            }
            TreeError::ReservedObjectNumber(ono) => write!(
                f,
                "application object {ono} is in the reserved range 1..=4095; \
                 application objects must be at least {}",
                ONO_FIRST_APPLICATION
            ),
            TreeError::ManagerObjectNumber(ono) => write!(
                f,
                "manager at object number {ono}, but managers live at fixed numbers in 1..=4095"
            ),
            TreeError::ManagerHasOwner(ono) => {
                write!(
                    f,
                    "manager {ono} names a containing block; managers belong to none"
                )
            }
            TreeError::RootBlockHasOwner(owner) => {
                write!(f, "root block names containing block {owner}")
            }
            TreeError::EmptyRole(ono) => write!(
                f,
                "object {ono} has the empty role, which is reserved for the root block"
            ),
            TreeError::RootBlockRoleNotEmpty => f.write_str("root block's role is not empty"),
            TreeError::DuplicateRole { owner, ono, role } => write!(
                f,
                "block {owner} already has a member with role {role:?}; object {ono} collides"
            ),
            TreeError::UnknownOwner { ono, owner } => {
                write!(
                    f,
                    "object {ono} names container {owner}, which is not in the tree"
                )
            }
            TreeError::Unrooted(ono) => write!(
                f,
                "object {ono}'s containment chain never reaches the root block"
            ),
            #[cfg(feature = "alloc")]
            TreeError::PendingCapacity { requested } => write!(
                f,
                "could not reserve {requested} pending command slots (maximum {MAX_CONFIGURED_PENDING_COMMANDS})"
            ),
        }
    }
}

impl core::error::Error for TreeError {}

/// An immutable view of the device's object shape.
///
/// `Copy` and cheap: it is one shared slice. Handed to every method body through
/// [`CallContext::topology`], which is how `OcaBlock` answers `GetActionObjects` and
/// `GetActionObjectsRecursive` without needing access to its members' state.
#[derive(Clone, Copy)]
pub struct Topology<'a> {
    nodes: &'a [Node],
}

impl Topology<'_> {
    /// A tree with no objects. Useful for testing a bare object in isolation.
    pub const EMPTY: Topology<'static> = Topology { nodes: &[] };
}

impl<'a> Topology<'a> {
    /// Every object in the device, in construction order.
    #[must_use]
    pub const fn nodes(&self) -> &'a [Node] {
        self.nodes
    }

    /// Number of objects.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns `true` if there are no objects.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Finds an object by number.
    ///
    /// Searches an ONo index while leaving the nodes in construction order.
    #[must_use]
    pub fn get(&self, ono: ONo) -> Option<&'a Node> {
        self.index_of(ono).map(|index| &self.nodes[index])
    }

    fn index_of(&self, ono: ONo) -> Option<usize> {
        let rank = self
            .nodes
            .binary_search_by_key(&ono, |slot| self.nodes[slot.by_ono].ono)
            .ok()?;
        Some(self.nodes[rank].by_ono)
    }

    fn get_by_role(&self, owner: ONo, role: Role) -> Option<&'a Node> {
        let rank = self
            .nodes
            .binary_search_by_key(&(owner, role), |slot| {
                let node = &self.nodes[slot.by_role];
                (node.owner, node.role)
            })
            .ok()?;
        Some(&self.nodes[self.nodes[rank].by_role])
    }

    /// Returns `true` if `ono` names an object in this device.
    #[must_use]
    pub fn contains(&self, ono: ONo) -> bool {
        self.get(ono).is_some()
    }

    /// The root block, if the tree has one. Always `Some` for a validated tree.
    #[must_use]
    pub fn root_block(&self) -> Option<&'a Node> {
        self.get(ONO_ROOT_BLOCK)
    }

    /// The direct members of `block`, in construction order.
    ///
    /// This is `GetActionObjects` (`OcaBlock` method `3.5`, historically `GetMembers`).
    pub fn members(&self, block: ONo) -> impl Iterator<Item = &'a Node> + '_ {
        self.nodes.iter().filter(move |node| node.owner == block)
    }

    /// Follows one exact Role per level, starting at `block`.
    ///
    /// Sibling Roles are unique, so a valid path identifies at most one node.
    #[must_use]
    pub fn find_by_role_path(
        &self,
        block: ONo,
        path: OcaListRef<'_, OcaString<'_>>,
        block_class: &ClassId,
    ) -> Option<&'a Node> {
        if path.is_empty() {
            return None;
        }
        let mut current = self.get(block)?;
        for segment in path.iter() {
            if !current.class.is_a(block_class) {
                return None;
            }
            let role = Role::try_new(segment.ok()?.as_str()).ok()?;
            current = self.get_by_role(current.ono, role)?;
        }
        Some(current)
    }

    /// Marshals the ONo path from just below the Root Block to `node`'s owner.
    ///
    /// Walks the immutable owner chain again for each ONo to write it in forward
    /// order without allocating or using the call stack for the path.
    ///
    /// # Errors
    ///
    /// The path length exceeds the OCP.1 list limit, or the writer rejects the output.
    pub fn encode_container_path<W: Writer + ?Sized>(
        &self,
        node: &Node,
        out: &mut W,
    ) -> Result<(), CodecError> {
        let containers = || {
            core::iter::successors(self.get(node.owner), |parent| self.nodes.get(parent.parent))
                .take_while(|parent| !parent.is_root_block())
        };
        let depth = containers().count();
        let count = u16::try_from(depth).map_err(|_| CodecError::LengthOverflow {
            count: depth,
            limit: u16::MAX as usize,
        })?;
        out.write_u16(count)?;
        for steps in (0..depth).rev() {
            if let Some(parent) = containers().nth(steps) {
                parent.ono.encode(out)?;
            }
        }
        Ok(())
    }

    /// Every object contained by `block`, at any depth.
    ///
    /// This is `GetActionObjectsRecursive` (`OcaBlock` method `3.6`, historically
    /// `GetMembersRecursive`). Unlike [`Topology::members`] it yields nested blocks *and*
    /// their contents, and each item carries its own container, which is what
    /// `OcaBlockMember` exists to express.
    ///
    /// Implemented by testing each object's containment chain rather than by descending,
    /// so it needs no recursion, no explicit stack and no allocation.
    pub fn members_recursive(&self, block: ONo) -> impl Iterator<Item = &'a Node> + '_ {
        let ancestor = self.index_of(block);
        self.nodes.iter().filter(move |node| {
            if block == ONO_ROOT_BLOCK {
                // Validation ensures every object with an owner reaches the Root Block.
                node.parent != NO_PARENT
            } else {
                ancestor.is_some_and(|index| self.has_ancestor(node, index))
            }
        })
    }

    /// Returns `true` if `ono` is contained by `ancestor`, directly or at any depth.
    #[must_use]
    pub fn is_descendant_of(&self, ono: ONo, ancestor: ONo) -> bool {
        self.get(ono)
            .zip(self.index_of(ancestor))
            .is_some_and(|(node, index)| self.has_ancestor(node, index))
    }

    fn has_ancestor(&self, node: &Node, ancestor: usize) -> bool {
        let mut parent = node.parent;
        while let Some(node) = self.nodes.get(parent) {
            if parent == ancestor {
                return true;
            }
            parent = node.parent;
        }
        false
    }

    /// Marshals `GetActionObjects`' return value: `OcaList<OcaObjectIdentification>`.
    ///
    /// Writes the `u16` element count and then each member's identification. Two passes
    /// over the member list — one to count, one to write — because OCP.1 puts the count
    /// before the elements and a single-pass encoder cannot back-patch.
    ///
    /// # Errors
    ///
    /// [`CodecError::LengthOverflow`] if the block has more than 65 535 members, or
    /// whatever `w` reports.
    pub fn encode_members<W: Writer + ?Sized>(
        &self,
        block: ONo,
        w: &mut W,
    ) -> Result<(), CodecError> {
        let count = self.members(block).count();
        let count = u16::try_from(count).map_err(|_| CodecError::LengthOverflow {
            count,
            limit: u16::MAX as usize,
        })?;
        w.write_u16(count)?;
        for node in self.members(block) {
            node.encode_identification(w)?;
        }
        Ok(())
    }

    /// Marshals `GetActionObjectsRecursive`' return value: `OcaList<OcaBlockMember>`.
    ///
    /// `OcaBlockMember` is `OcaObjectIdentification ‖ u32 ContainerObjectNumber` — member
    /// first, container second.
    ///
    /// # Errors
    ///
    /// As [`Topology::encode_members`].
    pub fn encode_members_recursive<W: Writer + ?Sized>(
        &self,
        block: ONo,
        w: &mut W,
    ) -> Result<(), CodecError> {
        let count = self.members_recursive(block).count();
        let count = u16::try_from(count).map_err(|_| CodecError::LengthOverflow {
            count,
            limit: u16::MAX as usize,
        })?;
        w.write_u16(count)?;
        for node in self.members_recursive(block) {
            node.encode_identification(w)?;
            node.owner.encode(w)?;
        }
        Ok(())
    }
}

impl fmt::Debug for Topology<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.nodes.iter()).finish()
    }
}

/// What the dispatcher decided about one command.
///
/// The runtime turns this into an `Ocp1Response`. On any status other than
/// [`OcaStatus::Ok`], `param_count` is zero and the response must carry
/// `Ocp1Parameters::EMPTY` — whatever bytes reached the output sink before the failure are
/// undefined and must not be sent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Outcome {
    /// The status byte for the response.
    pub status: OcaStatus,
    /// How many output parameters were written to the sink.
    pub param_count: u8,
}

impl Outcome {
    /// A successful outcome with `param_count` parameters written.
    #[must_use]
    pub const fn ok(param_count: u8) -> Outcome {
        Outcome {
            status: OcaStatus::Ok,
            param_count,
        }
    }

    /// A failed outcome; no parameters.
    #[must_use]
    pub const fn failed(status: OcaStatus) -> Outcome {
        Outcome {
            status,
            param_count: 0,
        }
    }

    /// Returns `true` if the command succeeded.
    #[must_use]
    pub const fn is_ok(&self) -> bool {
        self.status.is_ok()
    }
}

/// Whether dispatch produced a response or deferred the command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dispatch {
    /// Dispatch finished. The outcome describes the response parameters.
    Completed(Outcome),
    /// A backing has the ticket. Send no response yet.
    Pending,
}

impl Dispatch {
    /// Returns the immediate outcome, if the command has finished.
    #[must_use]
    pub const fn completed(self) -> Option<Outcome> {
        match self {
            Self::Completed(outcome) => Some(outcome),
            Self::Pending => None,
        }
    }
}

/// The result of completing a deferred command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CompletedCommand {
    /// The session that issued the command.
    pub session: SessionId,
    /// The original handle if the command requested a response.
    pub handle: Option<Handle>,
    /// The status and parameter count for the response.
    pub outcome: Outcome,
}

/// The device's objects, and the only way in to them.
///
/// # Construction
///
/// The tree borrows the objects and a same-length scratch array of [`Node`] it fills
/// with their validated shape. Both work equally as stack arrays on bare metal or as
/// `Vec`s on a host. Default construction stores
/// [`MAX_PENDING_COMMANDS`](crate::MAX_PENDING_COMMANDS) pending command slots
/// inline in the tree, regardless of features.
///
/// ```
/// # use oca_core::{Node, ObjectTree, OcaObject};
/// # fn build<'a>(objects: &'a mut [&'a mut dyn OcaObject], nodes: &'a mut [Node])
/// #   -> Result<ObjectTree<'a>, oca_core::TreeError> {
/// ObjectTree::build(nodes, objects)
/// # }
/// ```
///
/// [`ObjectTree::build`] refuses every structural violation listed in [`TreeError`], so a
/// device with a duplicate role or a reserved object number fails at boot rather than
/// three hours into a conformance run.
///
/// # Dispatch
///
/// [`ObjectTree::dispatch`] is the single entry point the runtime uses for a decoded
/// `Ocp1Command`. It resolves the object, applies the lock gate, calls into the class, and
/// classifies whatever comes back.
pub struct ObjectTree<'a> {
    nodes: &'a [Node],
    objects: &'a mut [&'a mut dyn OcaObject],
    backings: &'a mut [(ONo, &'a mut dyn PropertyBacking)],
    pending: PendingTable,
    backed_values: Option<&'a mut BackingValueCache>,
}

fn find_backing<'a>(
    backings: &'a [(ONo, &mut dyn PropertyBacking)],
    ono: ONo,
    property: PropertyId,
) -> Option<&'a dyn PropertyBacking> {
    registered_backing(backings, ono).filter(|backing| backing.backs(ono, property))
}

fn registered_backing<'a>(
    backings: &'a [(ONo, &mut dyn PropertyBacking)],
    ono: ONo,
) -> Option<&'a dyn PropertyBacking> {
    backings
        .iter()
        .find(|(target, _)| *target == ono)
        .map(|(_, backing)| &**backing)
}

fn read_object_property(
    object: &dyn OcaObject,
    id: PropertyId,
    backing: Option<&dyn PropertyBacking>,
    out: &mut dyn Writer,
) -> Result<(), MethodError> {
    let property = object
        .class()
        .find_property(id)
        .ok_or(MethodError::PARAMETER_ERROR)?;
    let ono = object.object_number();
    if let Some(backing) =
        backing.filter(|backing| property.supports_backing && backing.backs(ono, id))
    {
        return object.read_backed_property(id, backing, out);
    }
    match object.get_property(id, out)? {
        PropertyRead::Encoded => Ok(()),
        PropertyRead::Unhandled => Err(MethodError::NOT_IMPLEMENTED),
    }
}

impl<'a> ObjectTree<'a> {
    /// Validates a set of objects and binds them into a tree.
    ///
    /// `nodes` is scratch of the same length as `objects`; its contents are overwritten.
    /// Fill it with [`Node::UNSET`]. This constructor uses the inline pending command
    /// table and performs no heap allocation.
    ///
    /// # Errors
    ///
    /// The first [`TreeError`] found. Checks run in a fixed order — lengths, object
    /// numbers, the root block, reserved ranges, roles, then containment — so the error is
    /// deterministic for a given input.
    pub fn build(
        nodes: &'a mut [Node],
        objects: &'a mut [&'a mut dyn OcaObject],
    ) -> Result<ObjectTree<'a>, TreeError> {
        Self::build_with_pending(nodes, objects, || Ok(PendingTable::default()))
    }

    /// Builds a tree with a fixed number of deferred command slots shared across sessions.
    ///
    /// Available with the `alloc` feature. Capacity zero disables deferral while allowing
    /// synchronous commands. A command that needs a slot when the table is full receives
    /// [`OcaStatus::Busy`].
    ///
    /// The table reserves space once at construction and never grows. Its up-front
    /// heap cost is `pending_capacity * size_of::<PendingSlot>()` bytes before allocator
    /// overhead. On x86-64 each slot is 40 bytes, so 65,535 slots use about 2.5 MiB.
    /// Deferred command admission scans for a free slot and can inspect the whole table.
    /// Session release scans every slot. Both operations take time linear in capacity
    /// in the worst case.
    ///
    /// # Errors
    ///
    /// Returns the structural errors documented on [`Self::build`] or
    /// [`TreeError::PendingCapacity`] if the capacity exceeds 65,535 or allocation fails.
    #[cfg(feature = "alloc")]
    pub fn build_with_pending_capacity(
        nodes: &'a mut [Node],
        objects: &'a mut [&'a mut dyn OcaObject],
        pending_capacity: usize,
    ) -> Result<ObjectTree<'a>, TreeError> {
        Self::build_with_pending(nodes, objects, || {
            let error = TreeError::PendingCapacity {
                requested: pending_capacity,
            };
            if pending_capacity > MAX_CONFIGURED_PENDING_COMMANDS {
                return Err(error);
            }
            PendingTable::try_with_capacity(pending_capacity).map_err(|_| error)
        })
    }

    fn build_with_pending(
        nodes: &'a mut [Node],
        objects: &'a mut [&'a mut dyn OcaObject],
        make_pending: impl FnOnce() -> Result<PendingTable, TreeError>,
    ) -> Result<ObjectTree<'a>, TreeError> {
        if nodes.len() != objects.len() {
            return Err(TreeError::LengthMismatch {
                nodes: nodes.len(),
                objects: objects.len(),
            });
        }

        for (index, object) in objects.iter().enumerate() {
            let root = object.root();
            if !root.object_number().is_valid() {
                return Err(TreeError::ZeroObjectNumber { index });
            }
            nodes[index] = Node {
                ono: root.object_number(),
                owner: root.owner(),
                role: root.role(),
                class: root.class(),
                // Carries construction order through the temporary sorts in validate.
                parent: index,
                ..Node::UNSET
            };
        }

        validate(nodes)?;
        for object in objects.iter() {
            object
                .validate_initial_state()
                .map_err(|status| TreeError::InvalidObjectState {
                    ono: object.object_number(),
                    status,
                })?;
        }
        Ok(ObjectTree {
            nodes,
            objects,
            backings: &mut [],
            pending: make_pending()?,
            backed_values: None,
        })
    }

    /// Installs borrowed property backings by object number.
    ///
    /// An object uses the first matching entry. An empty slice leaves every object
    /// using its own storage. This replaces any previous bindings. Each backing selects
    /// which generated properties it serves. Complete in-flight operations before
    /// replacing their backings, so successful Sets can read back the effective value.
    /// Binding changes and any class reconciliation here are configuration. This
    /// method has no event sink and queues no events. A running Device can publish
    /// a reconciled value explicitly.
    ///
    /// Backed injections publish every verified value when installed without a cache.
    /// Use [`Self::set_backings_with_cache`] to suppress duplicates where possible.
    pub fn set_backings(&mut self, backings: &'a mut [(ONo, &'a mut dyn PropertyBacking)]) {
        for object in self.objects.iter_mut() {
            let ono = object.object_number();
            let previous = registered_backing(self.backings, ono);
            let current = registered_backing(backings, ono);
            if previous.is_some() || current.is_some() {
                object.property_backing_changed(previous, current);
            }
        }
        self.backings = backings;
        self.backed_values = None;
    }

    /// Installs backings with caller-owned storage for injection baselines.
    ///
    /// Replaces any existing bindings. The cache is reset and seeded using
    /// synchronous reads of selected mutable properties. A failed read or lack
    /// of room leaves that property's baseline unknown.
    pub fn set_backings_with_cache(
        &mut self,
        backings: &'a mut [(ONo, &'a mut dyn PropertyBacking)],
        cache: &'a mut BackingValueCache,
    ) {
        self.set_backings(backings);
        cache.clear();
        for (slot, (ono, backing)) in self.backings.iter().enumerate() {
            if self.backings[..slot]
                .iter()
                .any(|(target, _)| target == ono)
            {
                continue;
            }
            let Some(object_index) = self.index_of(*ono) else {
                continue;
            };
            let mut class = Some(self.nodes[object_index].class);
            while let Some(def) = class {
                for (index, property) in def.properties.iter().enumerate() {
                    if property.access != PropertyAccess::ReadWrite || !property.supports_backing {
                        continue;
                    }
                    let id = PropertyId::new(def.def_level, (index + 1) as u16);
                    if self.objects[object_index].use_backing_for_read(id) == Ok(true)
                        && backing.backs(*ono, id)
                    {
                        cache.seed((*ono, id), |out| {
                            self.objects[object_index].read_backed_property(id, &**backing, out)
                        });
                    }
                }
                class = def.parent;
            }
        }
        self.backed_values = Some(cache);
    }

    /// An immutable view of the tree's shape.
    #[must_use]
    pub const fn topology(&self) -> Topology<'a> {
        Topology { nodes: self.nodes }
    }

    /// Number of objects in the device.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns `true` if the device has no objects. Never true for a built tree.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn index_of(&self, ono: ONo) -> Option<usize> {
        self.topology().index_of(ono)
    }

    /// Borrows an object by number.
    #[must_use]
    pub fn get(&self, ono: ONo) -> Option<&(dyn OcaObject + 'a)> {
        let index = self.index_of(ono)?;
        self.objects.get(index).map(|object| &**object)
    }

    /// Mutably borrows an object by number.
    #[must_use]
    pub fn get_mut(&mut self, ono: ONo) -> Option<&mut (dyn OcaObject + 'a)> {
        let index = self.index_of(ono)?;
        self.objects.get_mut(index).map(|object| &mut **object)
    }

    /// Routes one decoded command to its target object.
    ///
    /// The whole of the object model's error contract lives in this function, in this
    /// order:
    ///
    /// 1. **Unknown `TargetONo`** → [`OcaStatus::BadONo`] (5). This is load-bearing: it is
    ///    the *only* status AES70.js reads as "this manager is absent". Any other answer to
    ///    a probe of an unimplemented manager aborts the controller's whole device fetch.
    /// 2. **Lock gate.** If another session's lock forbids this access,
    ///    [`OcaStatus::Locked`] (3) — before the method body runs, so no class can forget
    ///    to check. An unknown method is treated as a write for this test, so a totally
    ///    locked object leaks nothing about its method table.
    /// 3. **Unknown `MethodID`** → [`OcaStatus::BadMethod`] (11).
    /// 4. **Declared but unimplemented** → [`OcaStatus::NotImplemented`] (8). AES70-2
    ///    §B.3.0 requires the dispatch table to be complete even where the bodies are
    ///    stubs, and these two statuses are the only ones AES70.js swallows silently.
    /// 5. **Leftover parameter bytes** after a successful call →
    ///    [`OcaStatus::ParameterError`] (6). Checked centrally so no generated method body
    ///    has to.
    ///
    /// `scratch` backs event marshalling; see [`RECOMMENDED_EVENT_SCRATCH`]. `out` receives
    /// the response's output parameters. The runtime sends them only for a successful
    /// [`Dispatch::Completed`] from a command that requested a response.
    /// [`Dispatch::Pending`] leaves the response to [`Self::complete`].
    ///
    /// [`RECOMMENDED_EVENT_SCRATCH`]: crate::RECOMMENDED_EVENT_SCRATCH
    pub fn dispatch(
        &mut self,
        session: SessionId,
        command: &Ocp1Command<'_>,
        events: &mut dyn EventSink,
        scratch: &mut [u8],
        out: &mut dyn Writer,
    ) -> Dispatch {
        let topology = self.topology();
        let Some(index) = self.index_of(command.target) else {
            return Dispatch::Completed(Outcome::failed(OcaStatus::BadONo));
        };
        let (before, target_and_after) = self.objects.split_at_mut(index);
        let Some((object, after)) = target_and_after.split_first_mut() else {
            return Dispatch::Completed(Outcome::failed(OcaStatus::BadONo));
        };

        let class = object.class();
        let method = command.method;
        let declared = class.find_method(method);

        // An unknown method counts as a write, so a totally locked object answers `Locked`
        // rather than disclosing whether the method exists.
        let access = declared.map_or(Access::Write, |def| def.access);
        if object.root().lock().blocks(session, access) {
            return Dispatch::Completed(Outcome::failed(OcaStatus::Locked));
        }

        let Some(_) = declared else {
            return Dispatch::Completed(Outcome::failed(OcaStatus::BadMethod));
        };

        let mut params = command.parameters.reader();
        let backing_index = self
            .backings
            .iter()
            .position(|(ono, _)| *ono == command.target)
            .unwrap_or(self.backings.len());
        let (backings_before, rest) = self.backings.split_at_mut(backing_index);
        let (backing, backings_after) = match rest.split_first_mut() {
            Some(((_, backing), after)) => {
                (Some(&mut **backing as &mut dyn PropertyBacking), &*after)
            }
            None => (None, &[][..]),
        };
        let read_other = move |ono, id, out: &mut dyn Writer| {
            let other = topology
                .index_of(ono)
                .and_then(|other| match other.cmp(&index) {
                    core::cmp::Ordering::Less => before.get(other),
                    core::cmp::Ordering::Equal => None,
                    core::cmp::Ordering::Greater => after.get(other - index - 1),
                })
                .ok_or(MethodError::new(OcaStatus::BadONo))?;
            if other.root().lock().blocks(session, Access::Read) {
                return Ok(false);
            }
            let backing = registered_backing(backings_before, ono)
                .or_else(|| registered_backing(backings_after, ono));
            read_object_property(&**other, id, backing, out)?;
            Ok(true)
        };
        let deferral = CommandDeferral::new(&mut self.pending, session, command);
        let mut cx = CallContext::new(session, topology, events, scratch)
            .with_backing(
                backing,
                self.backed_values.as_deref_mut(),
                command.parameters.count(),
                deferral,
            )
            .with_property_reader(&read_other);
        let invoked = object.call(&mut cx, method, &mut params, out);
        if cx.is_deferred() {
            return Dispatch::Pending;
        }
        let outcome = match invoked {
            Ok(Invoked::Completed { status, params: n }) => {
                if status.is_ok() && !params.is_empty() {
                    // The method signature did not consume the whole parameter block.
                    return Dispatch::Completed(Outcome::failed(OcaStatus::ParameterError));
                }
                Outcome {
                    status,
                    param_count: if status.is_ok() { n } else { 0 },
                }
            }
            Ok(Invoked::Unhandled) => Outcome::failed(OcaStatus::NotImplemented),
            Err(error) => Outcome::failed(error.status()),
        };
        Dispatch::Completed(outcome)
    }

    /// Consumes a ticket and prepares the original command's response parameters.
    ///
    /// A successful Set reads back the effective backing value, reconciles dependent
    /// state, and emits PropertyChanged. A reconciliation error becomes the command
    /// status. Classes with dependent state can require a valid readback.
    /// An incompatible completion, such as a Get with status OK and no value, produces
    /// DeviceError on the wire.
    ///
    /// # Errors
    ///
    /// [`CompletionError`] if the ticket no longer refers to a pending command.
    /// In that case this method writes and emits nothing.
    pub fn complete(
        &mut self,
        ticket: CompletionTicket,
        result: Completion<'_>,
        events: &mut dyn EventSink,
        scratch: &mut [u8],
        out: &mut dyn Writer,
    ) -> Result<CompletedCommand, CompletionError> {
        let command = self.pending.take(ticket)?;
        let outcome = match (command.response, result) {
            (DeferredResponse::Get { bounds, len, count }, Completion::Value(value)) => {
                let result = self
                    .get(command.ono)
                    .ok_or(MethodError::DEVICE_ERROR)
                    .and_then(|object| object.validate_backed_value(command.property, value))
                    .and_then(|()| {
                        out.write_bytes(value)?;
                        out.write_bytes(&bounds[..usize::from(len)])?;
                        Ok(())
                    });
                match result {
                    Ok(()) => Outcome::ok(count),
                    Err(error) => Outcome::failed(error.status()),
                }
            }
            (DeferredResponse::Set, Completion::Status(OcaStatus::Ok)) => {
                let mut outcome = Outcome::ok(0);
                if let (Some(backing), Some(index)) = (
                    find_backing(self.backings, command.ono, command.property),
                    self.index_of(command.ono),
                ) {
                    let object = &mut self.objects[index];
                    if let Err(error) = emit_backed_change(
                        backing,
                        command.ono,
                        command.property,
                        events,
                        scratch,
                        self.backed_values.as_deref_mut(),
                        |prefix, value, backing, events| {
                            let publish = value.is_some_and(|bytes| {
                                object
                                    .validate_backed_value(command.property, bytes)
                                    .is_ok()
                            });
                            object
                                .reconcile_backed_property(
                                    command.property,
                                    prefix,
                                    backing,
                                    events,
                                )
                                .map(|status| (status, publish))
                        },
                    ) {
                        outcome = Outcome::failed(error.status());
                    }
                }
                outcome
            }
            (_, Completion::Status(status)) if !status.is_ok() => Outcome::failed(status),
            _ => Outcome::failed(OcaStatus::DeviceError),
        };
        Ok(CompletedCommand {
            session: command.session,
            handle: command.response_required.then_some(command.handle),
            outcome,
        })
    }

    /// Injects one bare OCP.1 property value and emits `CurrentChanged` if it changed.
    ///
    /// Injection bypasses controller locks and validates the property's advertised
    /// range. The bare value has no parameter count or range bounds.
    ///
    /// For an unbacked property, this compares the canonical encoding against the
    /// local field and updates that field. For a backed property, update the backing
    /// first. Its synchronous read must return the supplied bytes. The tree
    /// compares those bytes against the last publication or the initial read at
    /// installation when a cache is installed. A verified value is published whenever
    /// its baseline is unknown, including when there is no cache or it is full.
    /// The backing remains responsible for reporting the same current value on Get.
    ///
    /// # Errors
    ///
    /// [`OcaStatus::BadONo`] for an unknown object, [`OcaStatus::ParameterError`]
    /// for an unknown property or a truncated or trailing value, and
    /// [`OcaStatus::BadFormat`] for malformed value data such as an unknown enum tag.
    /// [`OcaStatus::InvalidRequest`] for a read-only property or a backing value
    /// mismatch, [`OcaStatus::NotImplemented`] for an unsupported property, and
    /// [`OcaStatus::ParameterOutOfRange`] for a range or local storage violation.
    /// [`OcaStatus::BufferOverflow`] when the event cannot fit in scratch.
    /// Read errors from the backing propagate.
    /// Errors leave the tree's local value and baseline intact and emit nothing.
    pub fn inject_property_changed(
        &mut self,
        ono: ONo,
        id: PropertyId,
        value: &[u8],
        events: &mut dyn EventSink,
        scratch: &mut [u8],
    ) -> Result<(), OcaStatus> {
        let index = self.index_of(ono).ok_or(OcaStatus::BadONo)?;
        let property = self.nodes[index]
            .class
            .find_property(id)
            .ok_or(OcaStatus::ParameterError)?;
        if property.access == PropertyAccess::ReadOnly {
            return Err(OcaStatus::InvalidRequest);
        }
        let registered = registered_backing(self.backings, ono);
        let backing = property
            .supports_backing
            .then(|| registered.filter(|backing| backing.backs(ono, id)))
            .flatten();
        let object = &mut *self.objects[index];

        // Reserve room for ChangeType before the class can commit a local change.
        let (_, payload_space) = scratch.split_last_mut().ok_or(OcaStatus::BufferOverflow)?;
        let mut writer = SliceWriter::new(payload_space);
        id.encode(&mut writer)
            .map_err(MethodError::from)
            .map_err(MethodError::status)?;
        object
            .validate_property_injection(id, value, registered, &|property| {
                self.pending.has_pending_set(ono, property)
            })
            .map_err(MethodError::status)?;
        let changed = if let Some(backing) = backing {
            object
                .apply_property_value(id, value, None)
                .map_err(MethodError::status)?;
            let matches = encoding_matches(value, |out| backing.read(ono, id, out))
                .map_err(MethodError::status)?;
            if !matches {
                return Err(OcaStatus::InvalidRequest);
            }
            writer
                .write_bytes(value)
                .map_err(MethodError::from)
                .map_err(MethodError::status)?;
            self.backed_values
                .as_deref_mut()
                .is_none_or(|values| values.record((ono, id), value))
        } else {
            object
                .apply_property_value(id, value, Some(&mut writer))
                .map_err(MethodError::status)?
        };
        object.property_injected(id, value);
        if changed {
            let end = writer.len();
            scratch[end] = PropertyChangeType::CurrentChanged.as_u8();
            events.emit(ono, EVENT_PROPERTY_CHANGED, &scratch[..=end]);
        }
        Ok(())
    }

    /// Reads a property's current value and emits an explicit PropertyChanged event.
    ///
    /// Locks are not consulted. The class validates the reported value and updates
    /// dependent state as it does for injection. For a backed property,
    /// CurrentChanged also records the emitted value for subsequent comparisons.
    ///
    /// # Errors
    ///
    /// A property read error, invalid effective value, or insufficient event scratch.
    pub fn notify_property_changed(
        &mut self,
        ono: ONo,
        id: PropertyId,
        change: PropertyChangeType,
        events: &mut dyn EventSink,
        scratch: &mut [u8],
    ) -> Result<(), OcaStatus> {
        let index = self.index_of(ono).ok_or(OcaStatus::BadONo)?;
        let object = &mut *self.objects[index];
        let backing = registered_backing(self.backings, ono);
        let mut writer = SliceWriter::new(scratch);
        encode_property_changed_with(id, change, &mut writer, |out| {
            read_object_property(object, id, backing, out)
        })
        .map_err(MethodError::status)?;
        let payload = writer.written();
        let value = &payload[4..payload.len() - 1];
        object
            .validate_property_injection(id, value, backing, &|property| {
                self.pending.has_pending_set(ono, property)
            })
            .map_err(MethodError::status)?;
        object.property_injected(id, value);
        if change == PropertyChangeType::CurrentChanged
            && object.class().find_property(id).is_some_and(|property| {
                property.access == PropertyAccess::ReadWrite && property.supports_backing
            })
            && backing.is_some_and(|backing| backing.backs(ono, id))
        {
            if let Some(values) = self.backed_values.as_deref_mut() {
                values.record((ono, id), value);
            }
        }
        events.emit(ono, EVENT_PROPERTY_CHANGED, payload);
        Ok(())
    }

    /// Reads a property's current value in wire form, for the subscription machinery.
    ///
    /// The generic counterpart to [`ObjectTree::dispatch`]: it answers "what is property
    /// `id` of object `ono` right now" without knowing which class owns it or which getter
    /// serves it. Uses the same backing selection as the generated getter, when present.
    ///
    /// Locks are **not** consulted. This is device-internal state access — the caller is
    /// the notification path, which has no session of its own. A controller-facing read
    /// must go through `dispatch` and the object's getter.
    ///
    /// # Errors
    ///
    /// [`OcaStatus::BadONo`] for an unknown object, [`OcaStatus::ParameterError`] for a
    /// property the class does not declare, [`OcaStatus::NotImplemented`] for one it
    /// declares but cannot produce, a backing error, or a marshalling status.
    pub fn read_property(
        &self,
        ono: ONo,
        id: PropertyId,
        out: &mut dyn Writer,
    ) -> Result<(), OcaStatus> {
        let object = self.get(ono).ok_or(OcaStatus::BadONo)?;
        let use_backing = object
            .use_backing_for_read(id)
            .map_err(MethodError::status)?;
        let backing = registered_backing(self.backings, ono).filter(|_| use_backing);
        read_object_property(object, id, backing, out).map_err(MethodError::status)
    }

    /// Discards the pending commands for `session` and drops its locks, returning
    /// the number of locks released.
    ///
    /// **The device runtime must call this when a connection closes.** AES70-1 §26 rule 9
    /// and AES70-3 §6.4.2 both require it: a controller that dies holding a total lock
    /// would otherwise brick the object for everyone until reboot. It is idempotent and
    /// safe to call for a session that held nothing.
    pub fn release_session(&mut self, session: SessionId) -> usize {
        self.pending.release_session(session);
        let mut released = 0;
        for object in self.objects.iter_mut() {
            if object.root_mut().release_session(session) {
                released += 1;
            }
        }
        released
    }

    /// Iterates the objects.
    pub fn iter(&self) -> impl Iterator<Item = &(dyn OcaObject + 'a)> {
        self.objects.iter().map(|object| &**object)
    }
}

impl fmt::Debug for ObjectTree<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectTree")
            .field("objects", &self.nodes.len())
            .field("topology", &self.topology())
            .finish()
    }
}

/// The structural rules of AES70's device model, applied once at construction.
fn validate(nodes: &mut [Node]) -> Result<(), TreeError> {
    // Sort siblings together to detect duplicate Roles and retain that order for
    // Role-path lookups. Keep the original error order even when several pairs collide.
    nodes.sort_unstable_by_key(|node| (node.owner, node.role, node.parent));
    let duplicate_role = nodes
        .windows(2)
        .filter(|pair| pair[0].owner == pair[1].owner && pair[0].role == pair[1].role)
        .filter(|pair| !pair[1].is_root_block())
        .min_by_key(|pair| pair[1].parent)
        .map(|pair| TreeError::DuplicateRole {
            owner: pair[1].owner,
            ono: pair[1].ono,
            role: pair[1].role,
        });
    for (rank, node) in nodes.iter_mut().enumerate() {
        node.by_role = rank;
    }

    nodes.sort_unstable_by_key(|node| (node.ono, node.parent));
    if let Some(pair) = nodes
        .windows(2)
        .filter(|pair| pair[0].ono == pair[1].ono)
        .min_by_key(|pair| pair[1].parent)
    {
        return Err(TreeError::DuplicateObjectNumber(pair[1].ono));
    }
    for (rank, node) in nodes.iter_mut().enumerate() {
        node.by_ono = rank;
    }

    // Restore construction order before binding objects and publishing the topology.
    // Invert the two permutations using parent as scratch: object -> rank becomes
    // rank -> object, the index needed for binary search.
    for index in 0..nodes.len() {
        while nodes[index].parent != index {
            nodes.swap(index, nodes[index].parent);
        }
    }
    for index in 0..nodes.len() {
        nodes[nodes[index].by_ono].parent = index;
    }
    for node in &mut *nodes {
        node.by_ono = node.parent;
    }
    for index in 0..nodes.len() {
        nodes[nodes[index].by_role].parent = index;
    }
    for node in &mut *nodes {
        node.by_role = node.parent;
    }

    let root_index = Topology { nodes }
        .index_of(ONO_ROOT_BLOCK)
        .ok_or(TreeError::MissingRootBlock)?;
    let root_block = &nodes[root_index];
    if root_block.owner.is_valid() {
        return Err(TreeError::RootBlockHasOwner(root_block.owner));
    }
    if !root_block.role.is_empty() {
        return Err(TreeError::RootBlockRoleNotEmpty);
    }

    for node in &*nodes {
        if node.is_manager() {
            if !node.ono.is_reserved() {
                return Err(TreeError::ManagerObjectNumber(node.ono));
            }
            if node.owner.is_valid() {
                return Err(TreeError::ManagerHasOwner(node.ono));
            }
        } else if !node.is_root_block() && node.ono.get() < ONO_FIRST_APPLICATION.get() {
            return Err(TreeError::ReservedObjectNumber(node.ono));
        }

        // The empty role belongs to the root block alone.
        if node.role.is_empty() && !node.is_root_block() {
            return Err(TreeError::EmptyRole(node.ono));
        }
    }

    if let Some(error) = duplicate_role {
        return Err(error);
    }

    for index in 0..nodes.len() {
        nodes[index].parent = Topology { nodes }
            .index_of(nodes[index].owner)
            .unwrap_or(NO_PARENT);
    }

    // Each successful walk marks its path once, so even a chain of n blocks takes
    // O(n) to check after the links are built. Bound the first failing walk to catch
    // a cycle without recursion or a separate visited array.
    for index in 0..nodes.len() {
        let node = &nodes[index];
        if node.is_manager() || node.is_root_block() {
            continue;
        }
        if node.parent == NO_PARENT {
            return Err(TreeError::UnknownOwner {
                ono: node.ono,
                owner: node.owner,
            });
        }
        let mut current = index;
        let mut remaining = nodes.len();
        while current != root_index
            && current != NO_PARENT
            && nodes[current].parent & ROOTED == 0
            && remaining > 0
        {
            current = nodes[current].parent;
            remaining -= 1;
        }
        if current == NO_PARENT || remaining == 0 {
            return Err(TreeError::Unrooted(node.ono));
        }
        current = index;
        while current != root_index && nodes[current].parent & ROOTED == 0 {
            let parent = nodes[current].parent;
            nodes[current].parent |= ROOTED;
            current = parent;
        }
    }
    for node in nodes {
        node.parent &= !ROOTED;
    }

    Ok(())
}

/// Convenience so a generated `OcaBlock` can name its two enumeration methods.
///
/// `GetActionObjects` — `OcaBlock` method `3.5`, historically `GetMembers`.
pub const METHOD_GET_ACTION_OBJECTS: MethodId = MethodId::new(3, 5);
/// `GetActionObjectsRecursive` — `OcaBlock` method `3.6`, historically
/// `GetMembersRecursive`.
pub const METHOD_GET_ACTION_OBJECTS_RECURSIVE: MethodId = MethodId::new(3, 6);
