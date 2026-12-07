//! Typed JSON values for host integrations.

use std::io::{Cursor, ErrorKind};

use oca_classes::manual::value::{validate_text, VALUE_TEXT_CAPACITY};
use oca_codec::{Decode, Encode, OcaString};
use oca_core::MethodError;
use serde::{Deserialize, Serialize};

/// Decodes a bare OCP.1 JSON value using the type associated with the object's Role.
///
/// The decoded value may borrow unescaped strings from `bytes`.
/// `max_len` bounds the UTF-8 JSON text in bytes, excluding the OcaString prefix.
///
/// # Errors
///
/// A wire, length, syntax or schema error. Schema mismatches report `BadFormat`.
pub fn decode_json_value<'a, T: Deserialize<'a>>(
    bytes: &'a [u8],
    max_len: u16,
) -> Result<T, MethodError> {
    let value = OcaString::decode_exact(bytes)?.0;
    validate_text(value, max_len, true)?;
    serde_json::from_str(value).map_err(|_| MethodError::BAD_FORMAT)
}

/// Serializes a typed value to the bare OCP.1 encoding used by JSON classes.
///
/// Suitable for a backing read, a deferred Get completion or a property injection.
/// `max_len` bounds the UTF-8 JSON text in bytes, excluding the OcaString prefix.
///
/// # Errors
///
/// A serialization, wire or length error. Serialization failures report `BadFormat`.
pub fn encode_json_value<T: Serialize + ?Sized>(
    value: &T,
    max_len: u16,
) -> Result<Vec<u8>, MethodError> {
    let mut buffer = [0; VALUE_TEXT_CAPACITY];
    let mut output = Cursor::new(buffer.as_mut_slice());
    serde_json::to_writer(&mut output, value).map_err(|error| {
        if error.io_error_kind() == Some(ErrorKind::WriteZero) {
            MethodError::OUT_OF_RANGE
        } else {
            MethodError::BAD_FORMAT
        }
    })?;
    let len = output.position() as usize;
    let json = std::str::from_utf8(&buffer[..len]).map_err(|_| MethodError::BAD_FORMAT)?;
    validate_text(json, max_len, true)?;
    let value = OcaString(json);
    let mut bytes = Vec::with_capacity(value.encoded_len());
    value.encode(&mut bytes)?;
    Ok(bytes)
}
