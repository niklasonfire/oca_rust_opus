#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! The AES70 control classes: 119 static class definitions and generated implementations.
//!
//! `oca-core` knows how to route `(TargetONo, MethodID, bytes)` onto a Rust value and how
//! to answer with an `OcaStatus`. It deliberately knows no concrete class. This crate is
//! the other half: the class *tree* AES70-2 specifies, generated from
//! the checked-in class models in `docs/spec` by `tools/generate_classes.py`.
//!
//! # Two tiers
//!
//! | Tier | What | Where |
//! |---|---|---|
//! | 1 | A `static ClassDef` for **every** class: ClassID, ClassVersion, parent link, and the members that class introduces | [`generated::classes`] |
//! | 2 | Working implementations with property storage, generated accessors and dispatch cascades | [`generated::objects`] |
//!
//! Tier 1 is complete because a controller resolves an object's class by walking its
//! ClassID prefix, and because AES70-2 §B.3.0 requires a device's dispatch table to name
//! every method it declares, stubs included. Tier 2 costs code, so it covers what a
//! conformant device actually needs:
//!
//! ```text
//! OcaRoot                 1          (oca-core)
//! ├─ OcaWorker            1.1        abstract
//! │  ├─ OcaActuator       1.1.1      abstract
//! │  │  ├─ OcaBasicActuator 1.1.1.1 abstract
//! │  │  │  ├─ OcaFloat32Actuator 1.1.1.1.10
//! │  │  │  └─ OcaJsonActuator   1.1.1.1.14
//! │  │  ├─ OcaMute        1.1.1.2
//! │  │  ├─ OcaSwitch      1.1.1.4
//! │  │  ├─ OcaGain        1.1.1.5
//! │  │  ├─ OcaPanBalance  1.1.1.6
//! │  │  ├─ OcaDelay       1.1.1.7
//! │  │  ├─ OcaDynamics    1.1.1.14
//! │  │  └─ OcaFrequencyActuator 1.1.1.8
//! │  ├─ OcaSensor         1.1.2      abstract
//! │  │  ├─ OcaBasicSensor 1.1.2.1 abstract
//! │  │  │  ├─ OcaBooleanSensor 1.1.2.1.1
//! │  │  │  ├─ OcaFloat32Sensor 1.1.2.1.10
//! │  │  │  ├─ OcaJsonSensor    1.1.2.1.14
//! │  │  │  └─ OcaStringSensor  1.1.2.1.12
//! │  │  └─ OcaTemperatureSensor 1.1.2.5
//! │  └─ OcaBlock          1.1.3
//! ├─ OcaAgent             1.2        abstract
//! └─ OcaManager           1.3        abstract
//!    ├─ OcaDeviceManager        1.3.1   (ONo 1)
//!    └─ OcaSubscriptionManager  1.3.4   (ONo 4)
//! ```
//!
//! Abstract intermediates expose inherent `dispatch_chain`/`property_chain` and never
//! implement [`OcaObject`](oca_core::OcaObject) — they are composition links, not device
//! objects. Concrete leaves implement it and terminate the cascade in
//! [`OcaRoot::call_root`](oca_core::OcaRoot::call_root).
//!
//! # A method with no body is not a missing method
//!
//! Everything a `ClassDef` declares but no cascade implements falls through
//! [`Invoked::Unhandled`](oca_core::Invoked::Unhandled), and the dispatcher answers
//! `NotImplemented` (8) — never a panic, never a silent `Ok`. An identifier no class
//! declares gets `BadMethod` (11). AES70.js swallows both silently, which is what makes a
//! partially implemented device usable rather than broken.
//!
//! # What is hand-written
//!
//! [`manual`], and only [`manual`]. Tree traversal (`OcaBlock::GetActionObjects`), structs
//! assembled from several fields (`OcaDeviceManager::GetManufacturer`) and requests
//! normalised across two protocol generations (`OcaSubscriptionManager`) are behaviour,
//! not marshalling. The generator emits `match` arms that call in by path, so
//! regeneration cannot clobber any of it.
//!
//! # Building a device
//!
//! ```
//! use oca_classes::{OcaBlock, OcaDeviceManager, OcaSubscriptionManager, OcaSwitch};
//! use oca_classes::manual::subscription::{NoSubscriptions, Subscriptions};
//! use oca_core::{Node, ObjectTree, OcaObject, Role};
//! use oca_types::{ONo, MethodId, OcaStatus};
//!
//! let store = NoSubscriptions;
//! let mut device = OcaDeviceManager::new();
//! let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&store));
//! let mut root = OcaBlock::root_block();
//! let mut switch = OcaSwitch::new(ONo::new(4096), Role::new("Input"), ONo::new(100), true);
//!
//! let mut objects: [&mut dyn OcaObject; 4] =
//!     [&mut device, &mut subscriptions, &mut root, &mut switch];
//! let mut nodes = [Node::UNSET; 4];
//! let tree = ObjectTree::build(&mut nodes, &mut objects).unwrap();
//! assert_eq!(tree.len(), 4);
//! ```
//!
//! # Features
//!
//! * `alloc` (default) — forwards to `oca-core/alloc` and `oca-codec/alloc`. This crate
//!   never allocates either way: property storage is fixed-capacity by construction (see
//!   [`storage`]), so a class is as usable on bare metal as on a host.

pub mod generated;
pub mod json;
pub mod manual;
pub mod storage;

pub use generated::classes::*;
pub use generated::objects::*;

/// Re-export of the object model these classes are defined against.
pub use oca_core;
/// Re-export of the codec their property values marshal through.
pub use oca_core::oca_codec;
/// Re-export of the identity types their member IDs are defined over.
pub use oca_core::oca_types;
