//! TXT record assembly, in the fixed order `docs/spec/ocp1-wire-protocol.md` §8 and
//! `docs/spec/controller-expectations.md` require.
//!
//! Both required keys are protocol-controlled and always come first:
//!
//! 1. `txtvers=1` — the TXT record schema version. AES70 has only ever defined `1`.
//! 2. `protovers=<n>` — the decimal AES70 version from `OcaDeviceManager.GetOcaVersion`
//!    (`4` for AES70-2024).
//!
//! Everything after that — `path` for `_ocaws._tcp`, `modelGUID`, `serialNumber`, or
//! anything application-specific — is free-form and caller-supplied, appended in the
//! order given. AES70 Explorer reads no TXT keys at all
//! (`discovery.js:4-21`, per `controller-expectations.md`), so nothing here is required
//! for *that* controller, but other implementations (SwiftOCA, OcaToolsAndDemos) do read
//! them, hence the fixed order.

use super::error::DiscoveryError;

/// The TXT record schema version. AES70 has only ever defined `1`.
const TXT_VERSION: &str = "1";

/// Builds the ordered TXT record list: `txtvers`, `protovers`, then `extra` verbatim.
///
/// # Errors
///
/// - [`DiscoveryError::ReservedTxtKey`] if `extra` contains a `txtvers` or `protovers`
///   key (case-insensitive) — those are generated here from `oca_version`, not supplied
///   by the caller.
/// - [`DiscoveryError::InvalidTxtRecord`] if any key is empty, is not printable ASCII, or
///   contains `=`, or if the encoded `key=value` pair (or bare `key`) exceeds the
///   255-byte TXT string limit (RFC 6763 §6.1).
pub fn build_txt_records(
    oca_version: u16,
    extra: &[(String, String)],
) -> Result<Vec<(String, String)>, DiscoveryError> {
    let mut records = Vec::with_capacity(extra.len() + 2);
    records.push(("txtvers".to_string(), TXT_VERSION.to_string()));
    records.push(("protovers".to_string(), oca_version.to_string()));

    for (key, value) in extra {
        validate_txt_record(key, value)?;
        let lower = key.to_ascii_lowercase();
        if lower == "txtvers" || lower == "protovers" {
            return Err(DiscoveryError::ReservedTxtKey(key.clone()));
        }
        records.push((key.clone(), value.clone()));
    }

    Ok(records)
}

/// Validates one TXT key/value pair against RFC 6763 §6.4 (key charset) and §6.1 (the
/// 255-byte length limit on the encoded `key=value` string).
fn validate_txt_record(key: &str, value: &str) -> Result<(), DiscoveryError> {
    if key.is_empty() {
        return Err(DiscoveryError::InvalidTxtRecord("key is empty".to_string()));
    }
    if !key.is_ascii() {
        return Err(DiscoveryError::InvalidTxtRecord(format!(
            "key '{key}' is not ASCII"
        )));
    }
    if key.contains('=') {
        return Err(DiscoveryError::InvalidTxtRecord(format!(
            "key '{key}' contains '='"
        )));
    }
    // "key=value": 1 byte for '=' plus the lengths of both sides.
    let encoded_len = key.len() + 1 + value.len();
    if encoded_len > u8::MAX as usize {
        return Err(DiscoveryError::InvalidTxtRecord(format!(
            "'{key}={value}' is {encoded_len} bytes, exceeding the 255-byte TXT string limit"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_keys_come_first_in_fixed_order() {
        let records = build_txt_records(4, &[]).unwrap();
        assert_eq!(
            records,
            vec![
                ("txtvers".to_string(), "1".to_string()),
                ("protovers".to_string(), "4".to_string()),
            ]
        );
    }

    #[test]
    fn extra_records_are_appended_in_caller_order() {
        let extra = vec![
            ("path".to_string(), "/".to_string()),
            ("modelGUID".to_string(), "abc123".to_string()),
        ];
        let records = build_txt_records(4, &extra).unwrap();
        assert_eq!(
            records,
            vec![
                ("txtvers".to_string(), "1".to_string()),
                ("protovers".to_string(), "4".to_string()),
                ("path".to_string(), "/".to_string()),
                ("modelGUID".to_string(), "abc123".to_string()),
            ]
        );
    }

    #[test]
    fn reserved_keys_are_rejected_case_insensitively() {
        for key in ["txtvers", "TxtVers", "protovers", "PROTOVERS"] {
            let extra = vec![(key.to_string(), "x".to_string())];
            let err = build_txt_records(4, &extra).unwrap_err();
            assert!(matches!(err, DiscoveryError::ReservedTxtKey(_)));
        }
    }

    #[test]
    fn non_ascii_or_equals_keys_are_rejected() {
        let extra = vec![("pÄth".to_string(), "/".to_string())];
        assert!(matches!(
            build_txt_records(4, &extra),
            Err(DiscoveryError::InvalidTxtRecord(_))
        ));

        let extra = vec![("has=equals".to_string(), "/".to_string())];
        assert!(matches!(
            build_txt_records(4, &extra),
            Err(DiscoveryError::InvalidTxtRecord(_))
        ));
    }

    #[test]
    fn oversized_record_is_rejected() {
        let extra = vec![("k".to_string(), "v".repeat(255))];
        assert!(matches!(
            build_txt_records(4, &extra),
            Err(DiscoveryError::InvalidTxtRecord(_))
        ));
    }
}
