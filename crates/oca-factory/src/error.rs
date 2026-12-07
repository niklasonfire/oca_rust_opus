//! Errors this crate can report, from a malformed YAML document down to one wrong value
//! on one object.
//!
//! Validation errors are this tool's main user interface (see `docs/device-yaml.md`), so
//! every one of them is built to answer three questions without the reader opening the
//! source: *what* is wrong, *where* is it (an object path, and a source line when the
//! parser could still see one), and *what should I write instead*.

use std::fmt;
use std::path::PathBuf;

/// A 1-indexed `(line, column)` position in the source YAML document.
pub type SourcePosition = (u64, u64);

/// One thing wrong with a device description, after the YAML itself parsed successfully.
///
/// [`DeviceSpec::from_yaml_str`](crate::DeviceSpec::from_yaml_str) collects every one of
/// these it can find in a single pass rather than stopping at the first — see
/// [`FactoryError::Validation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    /// A breadcrumb through the object tree to the offending node, e.g.
    /// `objects[0].objects[1]`. Empty for a document-level problem (the `device:` or
    /// `network:` block, or the implicit root block).
    pub path: String,
    /// A human label for the offending node: its role and class when known, or a
    /// section name like `"device"` / `"network"` / `"root block"`.
    pub object: String,
    /// The source line/column the offending value was written on, when the parser could
    /// still attribute one.
    ///
    /// This is `None` for values nested inside a class's flattened property bag — see
    /// `docs/device-yaml.md`'s note on why per-property line numbers are not always
    /// available — in which case `object` and `path` still pin down exactly which object
    /// is at fault.
    pub location: Option<SourcePosition>,
    /// What is wrong, in one sentence.
    pub message: String,
    /// What to write instead, when there is an unambiguous answer.
    pub help: Option<String>,
}

impl ValidationError {
    pub(crate) fn new(
        path: impl Into<String>,
        object: impl Into<String>,
        message: impl Into<String>,
    ) -> ValidationError {
        ValidationError {
            path: path.into(),
            object: object.into(),
            location: None,
            message: message.into(),
            help: None,
        }
    }

    #[must_use]
    pub(crate) fn at(mut self, location: Option<SourcePosition>) -> ValidationError {
        self.location = location;
        self
    }

    #[must_use]
    pub(crate) fn help(mut self, help: impl Into<String>) -> ValidationError {
        self.help = Some(help.into());
        self
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.object)?;
        if !self.path.is_empty() {
            write!(f, " ({})", self.path)?;
        }
        if let Some((line, column)) = self.location {
            write!(f, " at line {line}, column {column}")?;
        }
        write!(f, ": {}", self.message)?;
        if let Some(help) = &self.help {
            write!(f, "\n    help: {help}")?;
        }
        Ok(())
    }
}

/// A YAML document that could not even be parsed into the description's shape: a syntax
/// error, or a value whose fundamental type is wrong (a string where a mapping was
/// required, and similar).
///
/// This is distinct from [`ValidationError`] — those cover a well-formed document with a
/// wrong *value* (a duplicate role, an out-of-range position, …), and are always
/// accumulated and reported together. A [`ParseError`] means the parser could not build
/// enough of a document to run those checks at all, so there is necessarily only one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// The underlying parser's message.
    pub message: String,
    /// Source position, when the parser could attribute one.
    pub location: Option<SourcePosition>,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "could not parse device description: {}", self.message)?;
        if let Some((line, column)) = self.location {
            write!(f, " (line {line}, column {column})")?;
        }
        Ok(())
    }
}

/// Everything that can go wrong turning a YAML device description into a
/// [`DeviceSpec`](crate::DeviceSpec).
#[derive(Debug)]
pub enum FactoryError {
    /// The file at the given path could not be read.
    Io {
        /// The path that was opened.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// The YAML did not parse, or was not shaped like a device description at all.
    Parse(ParseError),
    /// The YAML parsed, but the description it describes is invalid. Always non-empty,
    /// and always every problem found — not just the first.
    Validation(Vec<ValidationError>),
}

impl fmt::Display for FactoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FactoryError::Io { path, source } => {
                write!(f, "could not read {}: {source}", path.display())
            }
            FactoryError::Parse(err) => write!(f, "{err}"),
            FactoryError::Validation(errors) => {
                writeln!(
                    f,
                    "device description is invalid: {} error(s) found",
                    errors.len()
                )?;
                for (i, err) in errors.iter().enumerate() {
                    write!(f, "\n{}. {err}", i + 1)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for FactoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FactoryError::Io { source, .. } => Some(source),
            FactoryError::Parse(_) | FactoryError::Validation(_) => None,
        }
    }
}
