//! DNS-SD instance-name sanitisation and the hostname label derived from it.
//!
//! `docs/spec/controller-expectations.md` §"DNS-SD service names are IANA-registered":
//! "The DNS-SD **instance name** should be the device name". RFC 6763 §4.1.1 allows an
//! instance name to be arbitrary UTF-8 (including spaces); `mdns-sd` itself only escapes
//! literal dots and backslashes (see its `escape_instance_name`), so anything else a
//! device name might contain — control characters, runs of whitespace, an empty string —
//! is this module's job to clean up before it reaches the wire.
//!
//! The mDNS *hostname* (used for the A/AAAA record) is a separate, stricter namespace: a
//! single DNS label, conventionally ASCII. [`hostname_label`] derives one from the same
//! raw device name so callers only ever supply one string.

/// Fallback instance name used when sanitising a device name yields nothing usable
/// (empty, or entirely control characters/whitespace).
pub const DEFAULT_INSTANCE_NAME: &str = "OCA Device";

/// Fallback hostname label used under the same circumstances.
pub const DEFAULT_HOSTNAME_LABEL: &str = "oca-device";

/// The maximum length, in bytes, of a single DNS label (RFC 1035 §3.1). RFC 6763 §4.1.1
/// recommends instance names stay within this bound too, even though instance names are
/// not themselves a single label once escaping is applied.
const MAX_LABEL_BYTES: usize = 63;

/// Sanitises a device name into a DNS-SD instance name.
///
/// Rules:
/// - Leading/trailing whitespace is trimmed.
/// - Runs of whitespace (including tabs/newlines) collapse to a single space.
/// - Control characters (other than whitespace, which is handled above) are dropped.
/// - The result is truncated to `MAX_LABEL_BYTES` bytes, on a `char` boundary, with any
///   whitespace left dangling at the new end trimmed too.
/// - An empty result after all of the above falls back to [`DEFAULT_INSTANCE_NAME`].
///
/// Everything else — letters from any script, digits, punctuation, emoji — passes
/// through unchanged; DNS-SD instance names are UTF-8 by design (RFC 6763 §4.1.1), and
/// `mdns-sd` escapes the two characters (`.` and `\`) that would otherwise be ambiguous
/// on the wire.
pub fn sanitize_instance_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(ch);
    }

    truncate_to_byte_limit(&mut out, MAX_LABEL_BYTES);

    if out.is_empty() {
        DEFAULT_INSTANCE_NAME.to_string()
    } else {
        out
    }
}

/// Derives a DNS hostname label (the left-hand side of `<label>.local.`) from a device
/// name.
///
/// A hostname label is a single DNS label: ASCII letters, digits and hyphens, at most 63
/// bytes, and conventionally lowercase. This function lowercases the input, maps every
/// byte outside `[a-z0-9-]` to a hyphen, collapses runs of hyphens, and trims leading and
/// trailing hyphens. Non-ASCII input (any device name outside ASCII) collapses to hyphens
/// here — the instance name (via [`sanitize_instance_name`]) is where non-ASCII device
/// names remain legible; the hostname is not.
///
/// An empty result falls back to [`DEFAULT_HOSTNAME_LABEL`].
pub fn hostname_label(raw: &str) -> String {
    let lowered = raw.to_ascii_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut last_was_hyphen = true; // suppress a leading hyphen
    for ch in lowered.chars() {
        let mapped = if ch.is_ascii_alphanumeric() { ch } else { '-' };
        if mapped == '-' {
            if last_was_hyphen {
                continue;
            }
            last_was_hyphen = true;
        } else {
            last_was_hyphen = false;
        }
        out.push(mapped);
    }
    while out.ends_with('-') {
        out.pop();
    }

    truncate_to_byte_limit(&mut out, MAX_LABEL_BYTES);
    while out.ends_with('-') {
        out.pop();
    }

    if out.is_empty() {
        DEFAULT_HOSTNAME_LABEL.to_string()
    } else {
        out
    }
}

/// Truncates `s` in place to at most `limit` bytes, always on a `char` boundary.
fn truncate_to_byte_limit(s: &mut String, limit: usize) {
    if s.len() <= limit {
        return;
    }
    let mut end = limit;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_collapses_whitespace() {
        assert_eq!(sanitize_instance_name("  Studio  Mixer  "), "Studio Mixer");
        assert_eq!(sanitize_instance_name("A\tB\nC"), "A B C");
    }

    #[test]
    fn strips_control_characters_but_keeps_utf8() {
        assert_eq!(
            sanitize_instance_name("Mischpult\u{0007} Süd"),
            "Mischpult Süd"
        );
    }

    #[test]
    fn empty_or_all_control_falls_back_to_default() {
        assert_eq!(sanitize_instance_name(""), DEFAULT_INSTANCE_NAME);
        assert_eq!(sanitize_instance_name("   "), DEFAULT_INSTANCE_NAME);
        assert_eq!(
            sanitize_instance_name("\u{0001}\u{0002}"),
            DEFAULT_INSTANCE_NAME
        );
    }

    #[test]
    fn truncates_to_63_bytes_on_a_char_boundary() {
        let long = "x".repeat(100);
        let sanitized = sanitize_instance_name(&long);
        assert_eq!(sanitized.len(), MAX_LABEL_BYTES);

        // A multi-byte character sitting on the boundary must not be split.
        let long_utf8 = "é".repeat(40); // 2 bytes each => boundary falls mid-character at 63
        let sanitized = sanitize_instance_name(&long_utf8);
        assert!(sanitized.len() <= MAX_LABEL_BYTES);
        assert!(sanitized.chars().all(|c| c == 'é'));
    }

    #[test]
    fn hostname_label_lowercases_and_hyphenates() {
        assert_eq!(hostname_label("Studio Mixer"), "studio-mixer");
        assert_eq!(hostname_label("Rack #3 (Main)"), "rack-3-main");
    }

    #[test]
    fn hostname_label_collapses_runs_and_trims_edges() {
        assert_eq!(hostname_label("--Foo---Bar--"), "foo-bar");
        assert_eq!(hostname_label("!!!"), DEFAULT_HOSTNAME_LABEL);
        assert_eq!(hostname_label(""), DEFAULT_HOSTNAME_LABEL);
    }

    #[test]
    fn hostname_label_is_always_ascii_and_bounded() {
        let raw = format!("{} {}", "Süd".repeat(10), "x".repeat(80));
        let label = hostname_label(&raw);
        assert!(label.is_ascii());
        assert!(label.len() <= MAX_LABEL_BYTES);
        assert!(!label.starts_with('-'));
        assert!(!label.ends_with('-'));
    }
}
