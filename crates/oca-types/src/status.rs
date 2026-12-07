//! The `OcaStatus` result code carried by every OCP.1 response.

use core::fmt;

/// Status code returned from an AES70 method invocation (`OcaStatus`).
///
/// Marshalled as a single byte at offset 8 of an `Ocp1Response` (AES70-3 §6.2.3.3).
///
/// AES70-3-2024 does **not** define the numeric values — it defers to `[AES70-2A]`, an
/// external XMI model. These values are taken from AES70.js
/// (`.reference/AES70.js/src/types/OcaStatus.js`), which is the library AES70 Explorer
/// runs on and is therefore the operative ground truth for interop. Note that
/// `PermissionDenied` (15), `OutOfMemory` (16) and `Busy` (17) are *not* in the
/// long-quoted 0..=14 table reproduced by `docs/spec/ocp1-wire-protocol.md` §4.2.
///
/// Two values carry protocol-level meaning a device must get right:
///
/// * A probe of an unimplemented manager object must answer [`OcaStatus::BadONo`].
///   It is the only status AES70.js treats as "manager absent"; anything else aborts the
///   controller's whole device fetch.
/// * An unimplemented *method* must answer [`OcaStatus::NotImplemented`] or
///   [`OcaStatus::BadMethod`] — those two, and only those two, are swallowed silently.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
#[repr(u8)]
pub enum OcaStatus {
    /// The method succeeded.
    #[default]
    Ok = 0,
    /// Unsupported `ProtocolVersion` in the OCP.1 header.
    ProtocolVersionError = 1,
    /// Internal device error.
    DeviceError = 2,
    /// The target object is locked by another controller.
    Locked = 3,
    /// Malformed PDU or parameter encoding.
    BadFormat = 4,
    /// `TargetONo` does not name an object on this device.
    BadONo = 5,
    /// Parameter count or type is wrong.
    ParameterError = 6,
    /// A parameter value was outside its permitted range.
    ParameterOutOfRange = 7,
    /// The method is not implemented by this device.
    NotImplemented = 8,
    /// The request is not valid in the object's current state.
    InvalidRequest = 9,
    /// The method was attempted but failed.
    ProcessingFailed = 10,
    /// `MethodID` is not valid for the target object.
    BadMethod = 11,
    /// Some but not all sub-operations succeeded.
    PartiallySucceeded = 12,
    /// The operation timed out.
    Timeout = 13,
    /// The data was too large for the available buffer.
    BufferOverflow = 14,
    /// The controller is not permitted to perform this operation.
    PermissionDenied = 15,
    /// The device could not allocate memory for the operation.
    OutOfMemory = 16,
    /// The device is busy and cannot service the request now.
    Busy = 17,
}

/// Returned when a byte on the wire is not a defined [`OcaStatus`] value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StatusOutOfRange(pub u8);

impl fmt::Display for StatusOutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not a defined OcaStatus value", self.0)
    }
}

impl core::error::Error for StatusOutOfRange {}

impl OcaStatus {
    /// The highest defined discriminant.
    pub const MAX: u8 = OcaStatus::Busy as u8;

    /// Returns the wire byte for this status.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Converts a wire byte into a status, in `const` context.
    ///
    /// Returns `None` for any byte above [`OcaStatus::MAX`].
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<OcaStatus> {
        Some(match value {
            0 => OcaStatus::Ok,
            1 => OcaStatus::ProtocolVersionError,
            2 => OcaStatus::DeviceError,
            3 => OcaStatus::Locked,
            4 => OcaStatus::BadFormat,
            5 => OcaStatus::BadONo,
            6 => OcaStatus::ParameterError,
            7 => OcaStatus::ParameterOutOfRange,
            8 => OcaStatus::NotImplemented,
            9 => OcaStatus::InvalidRequest,
            10 => OcaStatus::ProcessingFailed,
            11 => OcaStatus::BadMethod,
            12 => OcaStatus::PartiallySucceeded,
            13 => OcaStatus::Timeout,
            14 => OcaStatus::BufferOverflow,
            15 => OcaStatus::PermissionDenied,
            16 => OcaStatus::OutOfMemory,
            17 => OcaStatus::Busy,
            _ => return None,
        })
    }

    /// Returns `true` for [`OcaStatus::Ok`].
    #[must_use]
    pub const fn is_ok(self) -> bool {
        matches!(self, OcaStatus::Ok)
    }
}

impl TryFrom<u8> for OcaStatus {
    type Error = StatusOutOfRange;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        OcaStatus::from_u8(value).ok_or(StatusOutOfRange(value))
    }
}

impl From<OcaStatus> for u8 {
    fn from(value: OcaStatus) -> Self {
        value as u8
    }
}

impl fmt::Display for OcaStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_defined_value() {
        for byte in 0..=OcaStatus::MAX {
            let status = OcaStatus::try_from(byte).unwrap();
            assert_eq!(status.as_u8(), byte);
        }
    }

    #[test]
    fn rejects_undefined_values() {
        for byte in (OcaStatus::MAX + 1)..=u8::MAX {
            assert_eq!(OcaStatus::try_from(byte), Err(StatusOutOfRange(byte)));
        }
    }

    #[test]
    fn known_discriminants() {
        assert_eq!(OcaStatus::Ok as u8, 0);
        assert_eq!(OcaStatus::BadONo as u8, 5);
        assert_eq!(OcaStatus::NotImplemented as u8, 8);
        assert_eq!(OcaStatus::BadMethod as u8, 11);
        assert_eq!(OcaStatus::Busy as u8, 17);
        assert!(OcaStatus::default().is_ok());
    }
}
