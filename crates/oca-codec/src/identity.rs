//! Wire encodings for the identity types defined in `oca-types`.
//!
//! These are composite types with no length prefix: each field is marshalled in
//! declaration order with no tag, padding or alignment (AES70-3 §6.3.2.2 rule 1).

use oca_types::{ClassId, ClassVersion, EventId, Handle, MethodId, ONo, OcaStatus, PropertyId};

use crate::error::CodecError;
use crate::reader::Reader;
use crate::traits::{Decode, Encode};
use crate::writer::Writer;

impl Encode for ONo {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u32(self.get())
    }

    fn encoded_len(&self) -> usize {
        4
    }
}

impl<'de> Decode<'de> for ONo {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        Ok(ONo::new(r.read_u32()?))
    }
}

impl Encode for Handle {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u32(self.get())
    }

    fn encoded_len(&self) -> usize {
        4
    }
}

impl<'de> Decode<'de> for Handle {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        Ok(Handle::new(r.read_u32()?))
    }
}

impl Encode for ClassVersion {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u16(self.get())
    }

    fn encoded_len(&self) -> usize {
        2
    }
}

impl<'de> Decode<'de> for ClassVersion {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        Ok(ClassVersion::new(r.read_u16()?))
    }
}

macro_rules! member_id_codec {
    ($ty:ty, $index:ident) => {
        impl Encode for $ty {
            fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
                w.write_u16(self.def_level)?;
                w.write_u16(self.$index)
            }

            fn encoded_len(&self) -> usize {
                4
            }
        }

        impl<'de> Decode<'de> for $ty {
            fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
                let def_level = r.read_u16()?;
                let index = r.read_u16()?;
                Ok(<$ty>::new(def_level, index))
            }
        }
    };
}

member_id_codec!(PropertyId, index);
member_id_codec!(MethodId, index);
member_id_codec!(EventId, index);

/// One byte, per AES70-3 §6.2.3.3.
///
/// Decoding rejects undefined values rather than silently widening the enum: a device
/// that cannot name the status it received has no safe way to act on it.
impl Encode for OcaStatus {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        w.write_u8(self.as_u8())
    }

    fn encoded_len(&self) -> usize {
        1
    }
}

impl<'de> Decode<'de> for OcaStatus {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let byte = r.read_u8()?;
        OcaStatus::from_u8(byte).ok_or(CodecError::InvalidEnumValue {
            type_name: "OcaStatus",
            value: u32::from(byte),
        })
    }
}

/// `OcaClassID` is marshalled as `String16`, **not** as a dotted ASCII string.
///
/// `.reference/AES70.js/src/OCP1/String16.js`: a big-endian `u16` count of UTF-16 code
/// units, then that many big-endian `u16`s. AES70 puts one class-tree level in each unit,
/// so `OcaDeviceManager` (`1.3.1`) goes out as `0003 0001 0003 0001`. Getting this wrong is
/// interop gotcha #5 in `docs/spec/controller-expectations.md`.
impl Encode for ClassId {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError> {
        let levels = self.levels();
        let count = u16::try_from(levels.len()).map_err(|_| CodecError::LengthOverflow {
            count: levels.len(),
            limit: u16::MAX as usize,
        })?;
        w.write_u16(count)?;
        for level in levels {
            w.write_u16(*level)?;
        }
        Ok(())
    }

    fn encoded_len(&self) -> usize {
        2 + 2 * self.len()
    }
}

impl<'de> Decode<'de> for ClassId {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError> {
        let count = usize::from(r.read_u16()?);
        if count > oca_types::MAX_CLASS_ID_LEVELS {
            return Err(CodecError::LengthOverflow {
                count,
                limit: oca_types::MAX_CLASS_ID_LEVELS,
            });
        }
        let mut levels = [0u16; oca_types::MAX_CLASS_ID_LEVELS];
        for slot in levels.iter_mut().take(count) {
            *slot = r.read_u16()?;
        }
        ClassId::try_new(&levels[..count]).map_err(|_| CodecError::InvalidEnumValue {
            type_name: "OcaClassID",
            value: count as u32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_id_is_string16() {
        let mut buf = [0u8; 32];
        let device_manager = ClassId::new(&[1, 3, 1]);
        let bytes = device_manager.encode_to_slice(&mut buf).unwrap();
        assert_eq!(bytes, &[0x00, 0x03, 0x00, 0x01, 0x00, 0x03, 0x00, 0x01]);
        assert_eq!(ClassId::decode_exact(bytes).unwrap(), device_manager);
        assert_eq!(device_manager.encoded_len(), bytes.len());
    }

    #[test]
    fn class_id_rejects_absurd_depth() {
        assert!(matches!(
            ClassId::decode_exact(&[0xff, 0xff]),
            Err(CodecError::LengthOverflow { .. })
        ));
        assert!(matches!(
            ClassId::decode_exact(&[0x00, 0x00]),
            Err(CodecError::InvalidEnumValue { .. })
        ));
    }

    #[test]
    fn member_ids_are_four_bytes() {
        let mut buf = [0u8; 8];
        let bytes = MethodId::new(3, 5).encode_to_slice(&mut buf).unwrap();
        assert_eq!(bytes, &[0x00, 0x03, 0x00, 0x05]);
        assert_eq!(MethodId::decode_exact(bytes).unwrap(), MethodId::new(3, 5));
    }

    #[test]
    fn status_rejects_undefined_bytes() {
        assert_eq!(
            OcaStatus::decode_exact(&[8]).unwrap(),
            OcaStatus::NotImplemented
        );
        assert!(matches!(
            OcaStatus::decode_exact(&[18]),
            Err(CodecError::InvalidEnumValue { .. })
        ));
    }
}
