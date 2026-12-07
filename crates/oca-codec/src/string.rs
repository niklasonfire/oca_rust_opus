//! `OcaString` — the one OCP.1 base type whose length prefix does not count bytes.

use core::fmt;

use crate::error::CodecError;
use crate::reader::Reader;
use crate::traits::{Decode, Encode};
use crate::writer::Writer;

/// An AES70 `OcaString`: a `u16` **codepoint** count followed by UTF-8 **bytes**.
///
/// # The landmine
///
/// AES70-3 §6.3.2.3 defines `OcaString` as an `Ocp1List` of `Ocp1Utf8CodePoint` items,
/// and notes that "the `Ocp1List` item count will not be equal to the byte length of the
/// string when non-ASCII characters are used". AES70.js implements exactly that
/// (`src/OCP1/OcaString.js`):
///
/// * `encodeTo` writes `count_codepoints(value)` as the `u16`, then
///   `utf8_to_buffer(value)` as the payload — so prefix and payload length differ for any
///   non-ASCII string.
/// * `decodeFrom` reads the `u16`, then calls `utf8_codepoint_length()` to walk that many
///   UTF-8 sequences and *derive* the byte length.
/// * A surrogate pair counts as **one** codepoint: `count_codepoints` skips the low
///   surrogate. An emoji is therefore prefix `1`, payload `4` bytes.
///
/// Every worked example in the standard is pure ASCII, where the two coincide — which is
/// precisely why implementations that use a byte count survive to production. This crate
/// follows AES70.js, because AES70.js is what AES70 Explorer runs on.
///
/// `"Ünïcödé"` is 7 codepoints and 11 bytes: prefix `0x0007`, payload 11 bytes.
///
/// # Borrowed
///
/// Holds a `&'a str` so decoding allocates nothing; see [`Decode`] for the rationale.
/// Use [`OcaString::as_str`] to copy out where ownership is needed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct OcaString<'a>(pub &'a str);

impl<'a> OcaString<'a> {
    /// The empty string.
    pub const EMPTY: OcaString<'static> = OcaString("");

    /// Wraps a `&str` for OCP.1 marshalling.
    #[must_use]
    pub const fn new(value: &'a str) -> Self {
        OcaString(value)
    }

    /// The borrowed string.
    #[must_use]
    pub const fn as_str(&self) -> &'a str {
        self.0
    }

    /// The value that goes into the `u16` length prefix: the number of Unicode
    /// codepoints, **not** the number of bytes.
    #[must_use]
    pub fn codepoint_count(&self) -> usize {
        self.0.chars().count()
    }

    /// The number of UTF-8 bytes in the payload.
    #[must_use]
    pub const fn byte_len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` if the string is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<'a> From<&'a str> for OcaString<'a> {
    fn from(value: &'a str) -> Self {
        OcaString(value)
    }
}

impl<'a> From<OcaString<'a>> for &'a str {
    fn from(value: OcaString<'a>) -> Self {
        value.0
    }
}

impl fmt::Debug for OcaString<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OcaString({:?})", self.0)
    }
}

impl fmt::Display for OcaString<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Encode for OcaString<'_> {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        let codepoints = self.codepoint_count();
        let prefix = u16::try_from(codepoints).map_err(|_| CodecError::LengthOverflow {
            count: codepoints,
            limit: u16::MAX as usize,
        })?;
        w.write_u16(prefix)?;
        w.write_bytes(self.0.as_bytes())
    }

    /// `2 + `*byte*` length` — note the asymmetry with the codepoint prefix.
    fn encoded_len(&self) -> usize {
        2 + self.0.len()
    }
}

impl<'de> Decode<'de> for OcaString<'de> {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let codepoints = usize::from(r.read_u16()?);
        let span = utf8_span(r.peek_rest(), codepoints)?;
        let bytes = r.read_bytes(span)?;
        // AES70.js's `utf8_codepoint_length` trusts continuation bytes; we validate them,
        // because a device must never hand malformed UTF-8 to the layers above it.
        let s = core::str::from_utf8(bytes).map_err(|_| CodecError::InvalidUtf8)?;
        Ok(OcaString(s))
    }
}

/// Byte length of the first `codepoints` UTF-8 sequences in `data`.
///
/// A direct port of `utf8_codepoint_length()` in `.reference/AES70.js/src/utf8.js`, which
/// uses the lead-byte column of Unicode 4.0 Table 3-6 (Well-Formed UTF-8 Byte Sequences).
/// Every arithmetic step is checked; hostile input yields an error, never a panic.
fn utf8_span(data: &[u8], codepoints: usize) -> Result<usize, CodecError> {
    let mut pos = 0usize;
    for _ in 0..codepoints {
        let lead = *data.get(pos).ok_or(CodecError::Truncated {
            needed: pos + 1,
            available: data.len(),
        })?;
        let width = match lead {
            0x00..=0x7f => 1,
            // 0x80..=0xc1 are continuation bytes or overlong leads: never a lead byte.
            0x80..=0xc1 => return Err(CodecError::InvalidUtf8),
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            0xf5..=0xff => return Err(CodecError::InvalidUtf8),
        };
        pos = pos.checked_add(width).ok_or(CodecError::InvalidUtf8)?;
        if pos > data.len() {
            return Err(CodecError::Truncated {
                needed: pos,
                available: data.len(),
            });
        }
    }
    Ok(pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(s: &str) -> ([u8; 64], usize) {
        let mut buf = [0u8; 64];
        let written = OcaString(s).encode_to_slice(&mut buf).unwrap().len();
        let decoded = OcaString::decode_exact(&buf[..written]).unwrap();
        assert_eq!(decoded.as_str(), s);
        (buf, written)
    }

    #[test]
    fn ascii_prefix_equals_byte_length() {
        let (buf, len) = round_trip("Retries");
        assert_eq!(&buf[..len], b"\x00\x07Retries");
    }

    #[test]
    fn prefix_counts_codepoints_not_bytes() {
        let s = "Ünïcödé";
        assert_eq!(s.chars().count(), 7);
        assert_eq!(s.len(), 11);
        let (buf, len) = round_trip(s);
        assert_eq!(len, 13);
        // Prefix is 7 (codepoints) while 11 payload bytes follow. This is the assertion
        // that fails for every implementation that writes a byte count.
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 7);
        assert_ne!(usize::from(u16::from_be_bytes([buf[0], buf[1]])), s.len());
        assert_eq!(&buf[2..len], s.as_bytes());
    }

    #[test]
    fn astral_codepoint_counts_as_one() {
        // U+1F50A SPEAKER WITH THREE SOUND WAVES: one codepoint, four UTF-8 bytes,
        // two UTF-16 code units. AES70.js's count_codepoints skips the low surrogate.
        let s = "\u{1F50A}";
        assert_eq!(s.len(), 4);
        let (buf, len) = round_trip(s);
        assert_eq!(len, 6);
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 1);
        assert_eq!(&buf[2..len], &[0xf0, 0x9f, 0x94, 0x8a]);
    }

    #[test]
    fn mixed_string() {
        let s = "Gain \u{1F50A} \u{00DC}";
        let (buf, len) = round_trip(s);
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 8);
        assert_eq!(len, 2 + s.len());
        assert_eq!(s.len(), 12);
    }

    #[test]
    fn empty_string() {
        let (buf, len) = round_trip("");
        assert_eq!(&buf[..len], b"\x00\x00");
    }

    #[test]
    fn truncated_payload_is_an_error() {
        // Prefix claims 3 codepoints but only 1 byte follows.
        assert!(OcaString::decode_exact(b"\x00\x03A").is_err());
    }

    #[test]
    fn invalid_lead_byte_is_an_error() {
        assert_eq!(
            OcaString::decode_exact(&[0x00, 0x01, 0xff]),
            Err(CodecError::InvalidUtf8)
        );
        assert_eq!(
            OcaString::decode_exact(&[0x00, 0x01, 0x80]),
            Err(CodecError::InvalidUtf8)
        );
    }

    #[test]
    fn bad_continuation_byte_is_an_error() {
        // Lead byte says two bytes, but the continuation is not 0x80..=0xbf.
        assert_eq!(
            OcaString::decode_exact(&[0x00, 0x01, 0xc3, 0x41]),
            Err(CodecError::InvalidUtf8)
        );
    }

    #[test]
    fn a_byte_count_prefix_decodes_wrong() {
        // Documents the hazard: "Ü" encoded by a byte-counting peer is 0x0002 + 2 bytes.
        // We read two codepoints, run off the end, and report it rather than guessing.
        assert!(OcaString::decode_exact(&[0x00, 0x02, 0xc3, 0x9c]).is_err());
    }

    #[test]
    fn encoded_len_matches_encode() {
        for s in ["", "Errors", "Ünïcödé", "\u{1F50A}", "a\u{07FF}b\u{FFFF}"] {
            let v = OcaString(s);
            assert_eq!(v.encoded_len(), v.measured_len().unwrap());
        }
    }
}
