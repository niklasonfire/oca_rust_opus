#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Turns a YAML device description into Rust at build time, so a target with no filesystem
//! and no allocator still gets a tree.
//!
//! `oca-factory` reads the same file and builds a `Device` at run
//! time. On an embedded target that path does not exist: nothing to read the file with,
//! nothing to allocate the objects in. So the file is read on the *host*, by a build
//! script, and what comes out is the object constructors, the `Node` array and the three
//! buffer constants — `OBJECT_COUNT`, `SESSION_BUFFER` and `DEVICE_BUFFER`.
//!
//! # One description, two builders, one parser
//!
//! This crate does not parse or validate anything. It calls
//! [`DeviceSpec::from_path`](oca_factory::DeviceSpec::from_path) and emits from the result,
//! so **a description `oca-factory` rejects at run time fails the build with the identical
//! diagnostic** — the factory's own, printed verbatim. ADR-0007 requires that: two
//! validators that can drift, will.
//!
//! What the two builders do *not* share is the spelling of the objects, because one writes
//! them into a `Vec<Box<dyn OcaObject>>` and the other writes them into a source file.
//! `crates/oca-generated-tree/tests/seam.rs` is what keeps those two spellings honest: it
//! builds both trees from one file and compares them object by object and property by
//! property.
//!
//! # Use from a build script
//!
//! ```text
//! // build.rs
//! fn main() {
//!     let _unused = oca_codegen::emit_device_tree("device.yaml", "device_tree.rs");
//! }
//!
//! // src/lib.rs
//! pub mod device {
//!     include!(concat!(env!("OUT_DIR"), "/device_tree.rs"));
//! }
//! ```
//!
//! The generated file names `oca_classes`, `oca_core`, `oca_codec` and `oca_types` by
//! their full paths, so the consuming crate needs those four as dependencies and needs no
//! `use` of its own.

pub mod buffers;
mod emit;
mod error;

pub use buffers::{derive, pdu_budget, resolve, DerivedBuffers, ResolvedBuffers};
pub use error::{BufferKind, CodegenError};

use std::path::{Path, PathBuf};

use oca_factory::DeviceSpec;

use emit::Construction;

/// Generates the Rust source for the description at `path`.
///
/// # Errors
///
/// [`CodegenError::Description`] — carrying, and displaying as, `oca-factory`'s own
/// diagnostic — if the description is unreadable, unparseable or invalid;
/// [`CodegenError::UndersizedBuffer`] if it states a buffer size below the derived one
/// without the acknowledgement key.
pub fn generate_from_path(path: impl AsRef<Path>) -> Result<String, CodegenError> {
    generate_from_file(path.as_ref(), Construction::ByValue)
}

fn generate_from_file(path: &Path, construction: Construction) -> Result<String, CodegenError> {
    let spec = DeviceSpec::from_path(path)?;
    // The file name, not the path: the path is an absolute one from whatever machine ran
    // the build, and naming it would make the generated file differ between checkouts of
    // the same commit for no reader's benefit.
    let name = path.file_name().unwrap_or(path.as_os_str());
    emit::generate(
        &spec,
        &format!("`{}`", name.to_string_lossy()),
        construction,
    )
}

/// Generates the Rust source for a description held in memory.
///
/// # Errors
///
/// As [`generate_from_path`], minus the unreadable case.
pub fn generate_from_yaml_str(yaml: &str) -> Result<String, CodegenError> {
    let spec = DeviceSpec::from_yaml_str(yaml)?;
    emit::generate(
        &spec,
        "an in-memory device description",
        Construction::ByValue,
    )
}

/// Generates from `yaml` and writes the result to `out`.
///
/// # Errors
///
/// As [`generate_from_path`], plus [`CodegenError::Write`].
pub fn write_device_tree(
    yaml: impl AsRef<Path>,
    out: impl AsRef<Path>,
) -> Result<(), CodegenError> {
    write_source(out.as_ref(), generate_from_path(yaml)?)
}

fn write_source(out: &Path, source: String) -> Result<(), CodegenError> {
    std::fs::write(out, source).map_err(|source| CodegenError::Write {
        path: out.to_path_buf(),
        source,
    })
}

/// The build-script entry point: generate `yaml` into `$OUT_DIR/name`, and fail the build
/// if it cannot be done.
///
/// Registers `yaml` with Cargo so a change to the description rebuilds the tree, the
/// buffers and — by construction — the golden trace of ADR-0008. Returns the path written,
/// for a caller that wants to `include!` it by something other than `name`.
///
/// # Panics
///
/// With the diagnostic, if the description is invalid or its stated buffers are too small.
/// A build script has no other way to fail a build, and failing it is the point: a
/// description the factory rejects must not reach a target.
#[must_use]
pub fn emit_device_tree(yaml: impl AsRef<Path>, name: &str) -> PathBuf {
    emit_tree(yaml.as_ref(), name, Construction::ByValue)
}

/// As [`emit_device_tree`], emitting the field initializers for `oca-ffi`'s in-place
/// construction macro.
#[must_use]
pub fn emit_device_tree_for_ffi(yaml: impl AsRef<Path>, name: &str) -> PathBuf {
    emit_tree(yaml.as_ref(), name, Construction::InPlace)
}

fn emit_tree(yaml: &Path, name: &str, construction: Construction) -> PathBuf {
    println!("cargo::rerun-if-changed={}", yaml.display());

    let out_dir = std::env::var_os("OUT_DIR")
        .expect("OUT_DIR is set for every build script; this is not one if it is not");
    let out = PathBuf::from(out_dir).join(name);
    match generate_from_file(yaml, construction).and_then(|source| write_source(&out, source)) {
        Ok(()) => out,
        Err(error) => panic!("{}: {error}", yaml.display()),
    }
}
