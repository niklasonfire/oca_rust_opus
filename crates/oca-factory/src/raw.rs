//! The `serde`-facing shape of a device-description YAML document.
//!
//! Every field here is optional, even ones `docs/device-yaml.md` documents as required
//! (`class`, a non-root object's `role`, …). That is deliberate, not an oversight: a
//! missing required field reported by `serde` itself would abort parsing at the first one
//! found, and this crate's validation contract is to find *every* problem in one pass (see
//! [`crate::error::FactoryError::Validation`]). So nothing here is allowed to fail to
//! deserialize on its own — [`crate::validate`] is where "this field is required" turns
//! into an accumulated [`crate::error::ValidationError`] instead of a hard parse error.
//!
//! Fields with an explicit validation rule that only inspects the *value* (never the
//! shape) are typed directly — `role: Option<Spanned<String>>`, not
//! `Option<Spanned<serde_json::Value>>` — because that value always deserializes
//! successfully regardless of what the rule decides, and being a named field rather than
//! part of a flattened bag means [`serde_saphyr::Spanned`] can still report its source
//! line. Class-specific properties (`positions`, `threshold`, …) go through the
//! `extra` flatten bag instead: there are too many of them, spread across too many
//! classes, to give each its own named field, and validating them from a generic
//! `serde_json::Value` is what makes one class's typo not shadow another class's field of
//! the same name. The cost, documented in `docs/device-yaml.md`, is that those errors cite
//! the *object's* line rather than the specific property's — `serde_saphyr::Spanned`
//! cannot see through `#[serde(flatten)]`.

use serde::Deserialize;
use serde_json::{Map, Value};
use serde_saphyr::Spanned;

/// The top-level document.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct RawDocument {
    #[serde(default)]
    pub device: Option<RawDevice>,
    #[serde(default)]
    pub network: Option<RawNetwork>,
    /// Present only so a user who mistakenly tries to name the implicit root block gets a
    /// clear rejection instead of the key silently vanishing into nothing. AES70 reserves
    /// the empty role for the root block; this document has no other way to address it.
    #[serde(default)]
    pub role: Option<Spanned<String>>,
    /// The root block's members.
    #[serde(default)]
    pub objects: Vec<RawObject>,
    #[serde(default)]
    pub buffers: Option<RawBuffers>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The `buffers:` block: sizes an author states instead of letting them be derived.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct RawBuffers {
    pub session: Option<Spanned<i64>>,
    pub device: Option<Spanned<i64>>,
    pub accept_undersized: Option<Spanned<bool>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The `device:` block.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct RawDevice {
    pub name: Option<Spanned<String>>,
    pub manufacturer: Option<Spanned<String>>,
    pub model: Option<Spanned<String>>,
    pub version: Option<Spanned<String>>,
    pub serial_number: Option<Spanned<String>>,
    pub message: Option<Spanned<String>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The `network:` block.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct RawNetwork {
    pub port: Option<Spanned<i64>>,
    pub bind_address: Option<Spanned<String>>,
    pub mdns: Option<Spanned<bool>>,
    pub mdns_name: Option<Spanned<String>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One entry in an `objects:` list, before its class is known to be valid.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct RawObject {
    pub role: Option<Spanned<String>>,
    pub class: Option<Spanned<String>>,
    pub ono: Option<Spanned<i64>>,
    /// Children, meaningful only when `class` turns out to be `OcaBlock`.
    #[serde(default)]
    pub objects: Vec<RawObject>,
    /// Every key besides the four above: class-specific properties, and — if the author
    /// made a mistake — unknown ones too, for [`crate::validate`] to report.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
