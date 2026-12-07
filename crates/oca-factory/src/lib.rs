#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Build and serve AES70 devices from YAML or Rust values.
//!
//! Two halves, deliberately separable:
//!
//! * **Description.** [`DeviceSpec::from_yaml_str`] / [`DeviceSpec::from_path`] turn a YAML
//!   file into a neutral, fully-validated [`DeviceSpec`] — or into a precise account of
//!   everything wrong with it. Nothing here names an `oca-classes` type, so the format can
//!   evolve, or grow a second front-end, without either side depending on the other.
//! * **Instantiation.** [`with_device`] turns a [`DeviceSpec`] into a live
//!   [`Device`](oca_device::Device) — the AES70 conformance floor plus every spec'd object
//!   at its assigned ONo — and hands it to a closure. [`DeviceRuntime::start`] uses the
//!   same builder to serve a device on its own thread. The `oca-factory` binary's `spawn`
//!   command serves on the main thread, and `validate` walks the tree without opening a socket.
//!
//! Only the first half is needed to *describe* a device, which is what makes it the entry
//! point `oca-codegen` builds on: a build script parses and validates the same file with
//! [`DeviceSpec::from_path`] and emits Rust from the result, so a description this crate
//! rejects at run time fails the build with the identical diagnostic (ADR-0007). Nothing
//! about the run-time path changes to make that possible — [`with_device`] still sizes its
//! own scratch from the tree it is about to build, and [`BufferOverrides`] is carried for
//! the generator without being consulted here.
//!
//! The split is a borrow, not a taste: a `Device` borrows its objects, its `Node` scratch
//! and its marshalling buffers from the caller's frame, so nothing can own one. See
//! [`build`] for how a dynamic spec is reconciled with that.
//!
//! For the YAML format itself — every key, its default, and what each validation rule
//! checks — see `docs/device-yaml.md`. That document is the format's reference; this
//! module's docs are about the Rust API.
//!
//! # Example
//!
//! ```
//! use oca_factory::DeviceSpec;
//!
//! let yaml = r#"
//! objects:
//!   - role: Switch
//!     class: OcaSwitch
//! "#;
//!
//! let spec = DeviceSpec::from_yaml_str(yaml).expect("valid device description");
//! assert_eq!(spec.objects.len(), 1);
//! assert_eq!(spec.objects[0].role, "Switch");
//! assert_eq!(spec.objects[0].ono, 4096); // auto-assigned, first free application ONo
//! ```
//!
//! # Errors are the point
//!
//! [`DeviceSpec::from_yaml_str`] reports *every* problem it finds, not just the first —
//! see [`FactoryError::Validation`] and the crate's `validate` module docs for why that is
//! possible even though the underlying YAML parser stops at the first hard error.

pub mod build;
mod classes;
mod error;
mod json;
mod raw;
mod runtime;
mod spec;
mod suggest;
pub mod trace;
mod validate;

pub use build::{with_device, with_observed_device, BuildError};
pub use error::{FactoryError, ParseError, SourcePosition, ValidationError};
pub use json::{decode_json_value, encode_json_value};
pub use oca_net::{CompletionHandle, InjectionHandle, RuntimeStopped};
pub use runtime::{DeviceRuntime, RuntimeError, RuntimeOptions};
pub use spec::{
    BlockSpec, BufferOverrides, DetectorLaw, DeviceIdentity, DynamicsFunction, DynamicsSpec,
    Float32ValueSpec, GainSpec, MuteState, NetworkConfig, ObjectClass, ObjectSpec, PanBalanceSpec,
    PresentationUnit, StringValueSpec, SwitchSpec, TemperatureSensorSpec,
    CONFORMANCE_FLOOR_OBJECTS,
};
pub use trace::{
    command_count, first_mismatch, replay_raw, CommandKey, Mismatch, RawTraceError, TraceRecorder,
};

use std::path::Path;

pub use spec::DeviceSpec;

impl DeviceSpec {
    /// Parses and validates a device description from a YAML string.
    ///
    /// # Errors
    ///
    /// [`FactoryError::Parse`] if `yaml` is not well-formed YAML, or is not shaped like a
    /// device description at all (e.g. a bare string or list at the top level).
    /// [`FactoryError::Validation`] if it parses but is not a valid description — every
    /// problem found is included, not just the first; see `docs/device-yaml.md`.
    pub fn from_yaml_str(yaml: &str) -> Result<DeviceSpec, FactoryError> {
        let document: raw::RawDocument = serde_saphyr::from_str(yaml).map_err(|err| {
            let location = err
                .location()
                .map(|location| (location.line(), location.column()));
            FactoryError::Parse(ParseError {
                message: err.to_string(),
                location,
            })
        })?;
        validate::build(document).map_err(FactoryError::Validation)
    }

    /// Reads, parses and validates a device description from a file.
    ///
    /// # Errors
    ///
    /// [`FactoryError::Io`] if the file cannot be read; otherwise as
    /// [`DeviceSpec::from_yaml_str`].
    pub fn from_path(path: impl AsRef<Path>) -> Result<DeviceSpec, FactoryError> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path).map_err(|source| FactoryError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        DeviceSpec::from_yaml_str(&content)
    }
}
