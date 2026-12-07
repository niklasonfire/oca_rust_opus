//! The byte source every [`Decode`](crate::Decode) implementation reads from.

use crate::error::CodecError;

/// A cursor over a borrowed byte slice.
///
/// `Reader` is a concrete type rather than a trait on purpose. A decoder needs to hand
/// out sub-slices that outlive the `&mut self` borrow (that is what makes zero-copy
/// decoding possible), and it needs cheap bounded sub-readers for size-delimited fields;
/// both are awkward to express through a trait and neither benefits from abstraction.
/// A streaming source is served by [`FrameReader`](crate::FrameReader), which reassembles
/// whole PDUs first and then hands each one to a `Reader`.
///
/// Every accessor is bounds-checked and returns [`CodecError::Truncated`] rather than
/// panicking; there is no indexing on untrusted numbers anywhere in this crate.
#[derive(Debug, Clone)]
pub struct Reader<'de> {
    data: &'de [u8],
    pos: usize,
}

impl<'de> Reader<'de> {
    /// Wraps `data`, reading from its start.
    #[must_use]
    pub const fn new(data: &'de [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    /// The byte offset of the cursor within the original slice.
    #[must_use]
    pub const fn position(&self) -> usize {
        self.pos
    }

    /// Number of bytes left to read.
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    /// Returns `true` when the cursor has reached the end of the input.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// The not-yet-consumed bytes, without advancing the cursor.
    #[must_use]
    pub fn peek_rest(&self) -> &'de [u8] {
        // `pos` is only ever advanced through the checked accessors below.
        self.data.split_at(self.pos).1
    }

    /// Consumes and returns everything left.
    ///
    /// This is how the length-less `OcaArray1D` and `RestWithOffset` shapes are decoded:
    /// their extent comes from the enclosing PDU size field, so the caller first makes a
    /// bounded sub-reader with [`Reader::split`].
    pub fn read_rest(&mut self) -> &'de [u8] {
        let rest = self.peek_rest();
        self.pos = self.data.len();
        rest
    }

    /// Consumes exactly `len` bytes and returns them.
    ///
    /// The returned slice borrows the *original* input, not `self`, so it stays valid
    /// after the reader moves on.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than `len` bytes remain.
    pub fn read_bytes(&mut self, len: usize) -> Result<&'de [u8], CodecError> {
        let end = self.pos.checked_add(len).ok_or(CodecError::Truncated {
            needed: len,
            available: self.remaining(),
        })?;
        if end > self.data.len() {
            return Err(CodecError::Truncated {
                needed: len,
                available: self.remaining(),
            });
        }
        let (_, tail) = self.data.split_at(self.pos);
        let (out, _) = tail.split_at(len);
        self.pos = end;
        Ok(out)
    }

    /// Consumes `len` bytes and returns them as an independent bounded `Reader`.
    ///
    /// Used for every size-delimited region — a PDU body, one command's parameter block —
    /// so that an inner decoder physically cannot read past its declared extent even if
    /// an inner length field lies.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than `len` bytes remain.
    pub fn split(&mut self, len: usize) -> Result<Reader<'de>, CodecError> {
        Ok(Reader::new(self.read_bytes(len)?))
    }

    /// Discards `len` bytes.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than `len` bytes remain.
    pub fn skip(&mut self, len: usize) -> Result<(), CodecError> {
        self.read_bytes(len).map(|_| ())
    }

    /// Fails unless the reader is exactly exhausted.
    ///
    /// Mirrors AES70.js's `if (pos != message_offset) throw` check: a PDU whose declared
    /// size does not match the bytes its sub-messages consumed is malformed, not merely
    /// padded.
    ///
    /// # Errors
    ///
    /// [`CodecError::TrailingBytes`] if any bytes remain.
    pub const fn expect_exhausted(&self) -> Result<(), CodecError> {
        match self.remaining() {
            0 => Ok(()),
            n => Err(CodecError::TrailingBytes(n)),
        }
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        let bytes = self.read_bytes(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(bytes);
        Ok(out)
    }

    /// Reads one unsigned byte.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if the input is exhausted.
    pub fn read_u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.read_array::<1>()?[0])
    }

    /// Reads one signed byte.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if the input is exhausted.
    pub fn read_i8(&mut self) -> Result<i8, CodecError> {
        Ok(i8::from_be_bytes(self.read_array()?))
    }

    /// Reads an `OcaBoolean`.
    ///
    /// Per AES70-3 §6.3.2.3 **any non-zero byte decodes as true**; only `0x00` is false.
    /// A strict `0x00`/`0x01` check would reject conformant peers.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if the input is exhausted.
    pub fn read_bool(&mut self) -> Result<bool, CodecError> {
        Ok(self.read_u8()? != 0)
    }

    /// Reads a big-endian `u16`.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than 2 bytes remain.
    pub fn read_u16(&mut self) -> Result<u16, CodecError> {
        Ok(u16::from_be_bytes(self.read_array()?))
    }

    /// Reads a big-endian `u32`.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than 4 bytes remain.
    pub fn read_u32(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_be_bytes(self.read_array()?))
    }

    /// Reads a big-endian `u64`.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than 8 bytes remain.
    pub fn read_u64(&mut self) -> Result<u64, CodecError> {
        Ok(u64::from_be_bytes(self.read_array()?))
    }

    /// Reads a big-endian `i16`.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than 2 bytes remain.
    pub fn read_i16(&mut self) -> Result<i16, CodecError> {
        Ok(i16::from_be_bytes(self.read_array()?))
    }

    /// Reads a big-endian `i32`.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than 4 bytes remain.
    pub fn read_i32(&mut self) -> Result<i32, CodecError> {
        Ok(i32::from_be_bytes(self.read_array()?))
    }

    /// Reads a big-endian `i64`.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than 8 bytes remain.
    pub fn read_i64(&mut self) -> Result<i64, CodecError> {
        Ok(i64::from_be_bytes(self.read_array()?))
    }

    /// Reads a big-endian IEEE-754 binary32.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than 4 bytes remain.
    pub fn read_f32(&mut self) -> Result<f32, CodecError> {
        Ok(f32::from_be_bytes(self.read_array()?))
    }

    /// Reads a big-endian IEEE-754 binary64.
    ///
    /// # Errors
    ///
    /// [`CodecError::Truncated`] if fewer than 8 bytes remain.
    pub fn read_f64(&mut self) -> Result<f64, CodecError> {
        Ok(f64::from_be_bytes(self.read_array()?))
    }
}
