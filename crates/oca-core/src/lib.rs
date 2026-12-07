#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! The AES70 object model: the dispatch core of the pure-Rust device stack.
//!
//! A device is a tree of control objects. A controller addresses one by object number and
//! invokes a method on it by `(DefLevel, Index)`. This crate is the part that turns that
//! pair into a call on a Rust value and turns the result back into an `OcaStatus` and some
//! marshalled bytes — and nothing else. It knows no sockets, no subscriptions and no
//! concrete classes.
//!
//! `no_std`, allocation-optional, no `unsafe`, no panics on any input a peer controls.
//!
//! # The five pieces
//!
//! | Concern | Type |
//! |---|---|
//! | What a class *is* | [`ClassDef`] + [`MethodDef`] / [`PropertyDef`] / [`EventDef`] |
//! | What an object *does* | [`OcaObject`], with [`OcaRoot`] supplying every object's universal half |
//! | Who is asking | [`SessionId`], gating [`ObjectLock`] |
//! | What comes out | [`Invoked`] / [`MethodError`] → [`Outcome`] |
//! | Where objects live | [`ObjectTree`] and its immutable [`Topology`] |
//!
//! # Dispatch in one paragraph
//!
//! A `MethodID`'s `DefLevel` names the class in the lineage that *defined* the method, so
//! it is a depth, not a hint. Behaviour is therefore a match cascade: each class answers
//! its own level and forwards everything else down the composition chain to
//! [`OcaRoot::call_root`], which is why `GetRole` (`1.5`) works unchanged on an `OcaSwitch`
//! at level 4. Metadata is a parallel static chain of [`ClassDef`]s, which is what lets the
//! dispatcher distinguish a method the class declares but stubs
//! ([`NotImplemented`](oca_types::OcaStatus::NotImplemented)) from one that does not exist
//! ([`BadMethod`](oca_types::OcaStatus::BadMethod)) — a distinction AES70-2 §B.3.0 requires
//! and that a cascade alone cannot make. Neither half allocates, neither uses function
//! pointers or `Any`, and both are trivial to emit for 119 classes. See
//! `docs/adr/0004-object-model-and-dispatch.md`.
//!
//! # Putting a command through
//!
//! ```
//! use oca_codec::{Ocp1Command, Ocp1Parameters, SliceWriter};
//! use oca_core::{DiscardEvents, Node, ObjectTree, OcaObject, OcaRoot, Role, SessionId, OCA_ROOT};
//! use oca_types::{Handle, MethodId, ONo, OcaStatus};
//! # use oca_codec::{Reader, Writer};
//! # use oca_core::{CallContext, MethodResult, PropertyResult};
//! # use oca_types::PropertyId;
//!
//! // The smallest possible object: OcaRoot behaviour and nothing else.
//! struct Bare(OcaRoot);
//! impl OcaObject for Bare {
//!     fn root(&self) -> &OcaRoot { &self.0 }
//!     fn root_mut(&mut self) -> &mut OcaRoot { &mut self.0 }
//!     fn call(&mut self, cx: &mut CallContext<'_>, m: MethodId,
//!             p: &mut Reader<'_>, out: &mut dyn Writer) -> MethodResult {
//!         self.0.call_root(cx, m, p, out)
//!     }
//!     fn get_property(&self, id: PropertyId, out: &mut dyn Writer) -> PropertyResult {
//!         self.0.get_root_property(id, out)
//!     }
//! }
//!
//! let mut block = Bare(OcaRoot::root_block(&OCA_ROOT));
//! let mut objects: [&mut dyn OcaObject; 1] = [&mut block];
//! let mut nodes = [Node::UNSET; 1];
//! let mut tree = ObjectTree::build(&mut nodes, &mut objects).unwrap();
//!
//! // GetClassIdentification on the root block.
//! let command = Ocp1Command::new(
//!     true, Handle::new(1), ONo::new(100), MethodId::new(1, 1), Ocp1Parameters::EMPTY,
//! );
//! let mut buf = [0u8; 64];
//! let mut scratch = [0u8; 64];
//! let mut w = SliceWriter::new(&mut buf);
//! let outcome = tree.dispatch(
//!     SessionId::new(1), &command, &mut DiscardEvents, &mut scratch, &mut w,
//! ).completed().unwrap();
//! assert_eq!(outcome.status, OcaStatus::Ok);
//! assert_eq!(outcome.param_count, 1);
//!
//! // An object that is not there is BadONo — the one status AES70.js reads as
//! // "this manager is absent".
//! let missing = Ocp1Command::new(
//!     true, Handle::new(2), ONo::new(7), MethodId::new(1, 1), Ocp1Parameters::EMPTY,
//! );
//! let mut w = SliceWriter::new(&mut buf);
//! let outcome = tree.dispatch(
//!     SessionId::new(1), &missing, &mut DiscardEvents, &mut scratch, &mut w,
//! ).completed().unwrap();
//! assert_eq!(outcome.status, OcaStatus::BadONo);
//! ```
//!
//! # Locking is per session, always
//!
//! [`ObjectTree::dispatch`] takes a [`SessionId`] because AES70's lock model is
//! session-scoped, not device-global: AES70.js's conformance suite opens a second
//! connection and requires the loser to see [`Locked`](oca_types::OcaStatus::Locked). The
//! gate runs in the dispatcher, before any class code, so no generated method can forget
//! it. When a connection closes the runtime **must** call
//! [`ObjectTree::release_session`]; otherwise a controller that dies holding a total lock
//! bricks the object until reboot.
//!
//! # What is deliberately elsewhere
//!
//! * **Concrete classes** (`OcaBlock`, `OcaSwitch`, the managers) are generated into
//!   `oca-classes` from `docs/spec/class-model.json`. This crate implements only
//!   `OcaRoot`'s universal behaviour and the block-traversal primitives
//!   ([`Topology::encode_members`], [`Topology::encode_members_recursive`]) that
//!   `OcaBlock` is a two-line delegation to.
//! * **The subscription registry** lives in `oca-device`. Objects raise events through
//!   [`EventSink`] and learn nothing about who is listening; see that trait and
//!   `docs/adr/0004` for why.
//! * **The wire codec** is `oca-codec`. This crate never touches a PDU header; it consumes
//!   a decoded [`Ocp1Command`](oca_codec::Ocp1Command) and writes response parameters.
//!
//! # Features
//!
//! * `alloc` (default) enables the explicit pending capacity constructor and the `Vec<u8>`
//!   [`Writer`](oca_codec::Writer). [`ObjectTree::build`] always uses the inline table and
//!   allocates no heap memory. Only `ObjectTree::build_with_pending_capacity` can allocate
//!   pending command storage, once at construction.

#[cfg(feature = "alloc")]
extern crate alloc;

mod backing;
mod class;
mod event;
mod injection;
mod lock;
mod object;
mod role;
mod root;
mod tree;

pub use backing::{
    BackingResult, Completion, CompletionError, CompletionTicket, PendingProperty, PropertyBacking,
    MAX_PENDING_COMMANDS,
};
pub use class::{
    ClassDef, ClassDefError, EventDef, Lineage, MethodDef, PropertyAccess, PropertyDef,
};
pub use event::{
    encode_property_changed, property_changed_len, DiscardEvents, EventSink, PropertyChangeType,
    EVENT_PROPERTY_CHANGED,
};
#[doc(hidden)]
pub use injection::replace_property_value;
pub use injection::BackingValueCache;
pub use lock::{Access, LockState, ObjectLock, SessionId};
pub use object::{
    CallContext, Invoked, MethodError, MethodResult, OcaObject, PropertyRead, PropertyResult,
    RECOMMENDED_EVENT_SCRATCH,
};
pub use role::{Role, RoleError, MAX_ROLE_LEN};
pub use root::{
    OcaRoot, CLASS_ID_OCA_MANAGER, CLASS_ID_OCA_ROOT, METHOD_GET_CLASS_IDENTIFICATION,
    METHOD_GET_LOCKABLE, METHOD_GET_LOCK_STATE, METHOD_GET_ROLE, METHOD_SET_LOCK_NO_READ_WRITE,
    METHOD_SET_LOCK_NO_WRITE, METHOD_UNLOCK, OCA_ROOT, PROPERTY_CLASS_ID, PROPERTY_CLASS_VERSION,
    PROPERTY_LOCKABLE, PROPERTY_LOCK_STATE, PROPERTY_OBJECT_NUMBER, PROPERTY_ROLE,
};
pub use tree::{
    CompletedCommand, Dispatch, Node, ObjectTree, Outcome, Topology, TreeError,
    METHOD_GET_ACTION_OBJECTS, METHOD_GET_ACTION_OBJECTS_RECURSIVE,
};

/// Re-export of the codec these signatures are defined over.
pub use oca_codec;
/// Re-export of the identity types these signatures are defined over.
pub use oca_types;
