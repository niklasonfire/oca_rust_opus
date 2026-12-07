#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Scalar and identity types shared by the pure-Rust AES70 (OCA) device stack.
//!
//! This crate deliberately contains **only** what the OCP.1 codec itself needs to name
//! things on the wire: object numbers, class identifiers, member identifiers, status
//! codes and command handles. The 92 AES70 enums and 108 AES70 structs are *generated*
//! from `docs/spec/datatypes.json` by a later task and are not hand-written here.
//!
//! Everything is `no_std` and allocation-free: every type is `Copy` and inline-sized so
//! that a device's object tree can be built from `static` storage on a bare-metal target.
//!
//! Wire encodings for these types live in `oca-codec`; this crate is pure data.

mod class_id;
pub mod generated;
mod ids;
mod status;

pub use class_id::{ClassId, ClassIdError, ClassVersion, MAX_CLASS_ID_LEVELS};
pub use generated::enums::*;
pub use ids::{BlobLen, EventId, Handle, MethodId, ONo, PropertyId};
pub use status::{OcaStatus, StatusOutOfRange};

/// Object number of the AES70 `OcaDeviceManager` singleton.
pub const ONO_DEVICE_MANAGER: ONo = ONo::new(1);
/// Object number of the AES70 `OcaSecurityManager` singleton.
pub const ONO_SECURITY_MANAGER: ONo = ONo::new(2);
/// Object number of the AES70 `OcaFirmwareManager` singleton.
pub const ONO_FIRMWARE_MANAGER: ONo = ONo::new(3);
/// Object number of the AES70 `OcaSubscriptionManager` singleton.
pub const ONO_SUBSCRIPTION_MANAGER: ONo = ONo::new(4);
/// Object number of the device's root `OcaBlock`.
///
/// Hard-coded to 100 by every known controller, including AES70 Explorer.
pub const ONO_ROOT_BLOCK: ONo = ONo::new(100);
/// Lowest object number available to application (non-reserved) objects.
///
/// ONos 1..=4095 are reserved by AES70 for managers and future standard use.
pub const ONO_FIRST_APPLICATION: ONo = ONo::new(4096);
