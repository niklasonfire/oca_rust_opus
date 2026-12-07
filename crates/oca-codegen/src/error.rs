//! Why a device description could not be turned into Rust.
//!
//! Every variant here is a *build* failure, and build failures are read in a wall of Cargo
//! output, so they say the whole thing in one message: what is wrong, and what number or
//! key would fix it.

use std::fmt;
use std::path::PathBuf;

use oca_factory::FactoryError;

/// Which of the two generated buffer constants an error is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    /// `SESSION_BUFFER`, from `buffers.session`.
    Session,
    /// `DEVICE_BUFFER`, from `buffers.device`.
    Device,
}

impl BufferKind {
    /// The YAML key that states this size.
    #[must_use]
    pub const fn yaml_key(self) -> &'static str {
        match self {
            BufferKind::Session => "buffers.session",
            BufferKind::Device => "buffers.device",
        }
    }

    /// The generated constant this size becomes.
    #[must_use]
    pub const fn constant(self) -> &'static str {
        match self {
            BufferKind::Session => "SESSION_BUFFER",
            BufferKind::Device => "DEVICE_BUFFER",
        }
    }
}

/// Everything that can stop the generator.
#[derive(Debug)]
#[non_exhaustive]
pub enum CodegenError {
    /// The description is not one `oca-factory` accepts.
    ///
    /// Carried whole and displayed verbatim: a description the factory rejects at run time
    /// must fail the build **with the same diagnostic**, and the only way to guarantee that
    /// is to print the factory's own (ADR-0007).
    Description(FactoryError),
    /// A stated buffer size is below the one the object count implies, and the description
    /// does not carry the acknowledgement key.
    UndersizedBuffer {
        /// Which constant.
        kind: BufferKind,
        /// What the YAML asked for.
        stated: usize,
        /// What the object count implies.
        derived: usize,
        /// How many objects the device has, conformance floor included.
        objects: usize,
    },
    /// The generated source could not be written.
    Write {
        /// The file that was being written.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },
}

impl From<FactoryError> for CodegenError {
    fn from(error: FactoryError) -> CodegenError {
        CodegenError::Description(error)
    }
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodegenError::Description(error) => write!(f, "{error}"),
            CodegenError::UndersizedBuffer {
                kind,
                stated,
                derived,
                objects,
            } => write!(
                f,
                "`{}` is {stated} bytes, but {objects} objects need {derived}\n    \
                 help: raise it to {derived}, or add `buffers.accept_undersized: true` to \
                 force {} to {stated} and have the conformance gate report its margin",
                kind.yaml_key(),
                kind.constant(),
            ),
            CodegenError::Write { path, source } => {
                write!(f, "could not write {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for CodegenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CodegenError::Description(error) => Some(error),
            CodegenError::Write { source, .. } => Some(source),
            CodegenError::UndersizedBuffer { .. } => None,
        }
    }
}
