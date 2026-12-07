//! Shared value validation for the generated numeric and text classes.

use oca_codec::{Decode, OcaString, SliceWriter, Writer};
use oca_core::{MethodError, OcaObject, PropertyBacking};
use oca_types::PropertyId;

/// Maximum UTF-8 bytes held by a text or JSON value property.
pub const VALUE_TEXT_CAPACITY: usize = 4096;
/// Default advertised maximum length, in UTF-8 bytes.
pub const DEFAULT_MAX_LEN: u16 = 2048;

/// Checks the configured text capacity, the advertised byte limit and JSON syntax.
///
/// # Errors
///
/// An out-of-range length or invalid JSON.
pub fn validate_text(value: &str, max_len: u16, json: bool) -> Result<(), MethodError> {
    let max_len = usize::from(max_len);
    if max_len > VALUE_TEXT_CAPACITY || value.len() > max_len {
        return Err(MethodError::OUT_OF_RANGE);
    }
    if json && !crate::json::is_valid_json(value) {
        return Err(MethodError::BAD_FORMAT);
    }
    Ok(())
}

pub(crate) fn validate_float(
    value: f32,
    min: f32,
    max: f32,
    floor: f32,
) -> Result<(), MethodError> {
    if min >= floor && min.is_finite() && max.is_finite() && (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(MethodError::OUT_OF_RANGE)
    }
}

pub(crate) fn read_checked<const N: usize>(
    object: &impl OcaObject,
    id: PropertyId,
    backing: &dyn PropertyBacking,
    out: &mut dyn Writer,
) -> Result<(), MethodError> {
    let mut bytes = [0; N];
    let mut value = SliceWriter::new(&mut bytes);
    backing.read(object.object_number(), id, &mut value)?;
    object.validate_backed_value(id, value.written())?;
    out.write_bytes(value.written())?;
    Ok(())
}

pub(crate) fn validate_max_len(
    object: &impl OcaObject,
    id: PropertyId,
    backing: Option<&dyn PropertyBacking>,
    max_len: u16,
    local: &str,
    json: bool,
) -> Result<(), MethodError> {
    let ono = object.object_number();
    if let Some(backing) = backing.filter(|backing| backing.backs(ono, id)) {
        let mut bytes = [0; VALUE_TEXT_CAPACITY + 2];
        let mut out = SliceWriter::new(&mut bytes);
        backing.read(ono, id, &mut out)?;
        let text = OcaString::decode_exact(out.written())?;
        validate_text(text.0, max_len, json)
    } else {
        validate_text(local, max_len, json)
    }
}
