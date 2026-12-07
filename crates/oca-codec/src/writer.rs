//! Byte sinks: the [`Writer`] trait and its fixed-buffer, counting and growable impls.

use crate::error::CodecError;

/// A sink for marshalled OCP.1 bytes.
///
/// The trait is deliberately tiny and object-safe: `write_bytes` is the only required
/// method, everything else is a big-endian convenience default. That lets the same
/// [`Encode`](crate::Encode) implementations drive a caller-owned `&mut [u8]` on a
/// bare-metal target, a growable `Vec<u8>` on a host, or a size-counting sink used to
/// pre-compute a header field.
///
/// Implementations must be all-or-nothing per call: if `write_bytes` returns
/// [`CodecError::BufferFull`] the sink is permitted to be left in any state, but callers
/// must treat the whole encode as failed rather than resuming.
pub trait Writer {
    /// Appends `bytes` to the sink.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink cannot accept them.
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError>;

    /// Appends `count` copies of `byte`. Used for padding fixed-length fields.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink cannot accept them.
    fn write_repeated(&mut self, byte: u8, count: usize) -> Result<(), CodecError> {
        const CHUNK: [u8; 32] = [0u8; 32];
        let mut left = count;
        if byte == 0 {
            while left > 0 {
                let n = left.min(CHUNK.len());
                self.write_bytes(&CHUNK[..n])?;
                left -= n;
            }
        } else {
            while left > 0 {
                self.write_bytes(&[byte])?;
                left -= 1;
            }
        }
        Ok(())
    }

    /// Writes one unsigned byte.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_u8(&mut self, value: u8) -> Result<(), CodecError> {
        self.write_bytes(&[value])
    }

    /// Writes one signed byte.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_i8(&mut self, value: i8) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }

    /// Writes an `OcaBoolean`: `0x00` for false, `0x01` for true.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_bool(&mut self, value: bool) -> Result<(), CodecError> {
        self.write_bytes(&[u8::from(value)])
    }

    /// Writes a big-endian `u16`.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_u16(&mut self, value: u16) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }

    /// Writes a big-endian `u32`.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_u32(&mut self, value: u32) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }

    /// Writes a big-endian `u64`.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_u64(&mut self, value: u64) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }

    /// Writes a big-endian `i16`.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_i16(&mut self, value: i16) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }

    /// Writes a big-endian `i32`.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_i32(&mut self, value: i32) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }

    /// Writes a big-endian `i64`.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_i64(&mut self, value: i64) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }

    /// Writes a big-endian IEEE-754 binary32.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_f32(&mut self, value: f32) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }

    /// Writes a big-endian IEEE-754 binary64.
    ///
    /// # Errors
    ///
    /// [`CodecError::BufferFull`] if the sink is full.
    fn write_f64(&mut self, value: f64) -> Result<(), CodecError> {
        self.write_bytes(&value.to_be_bytes())
    }
}

impl<W: Writer + ?Sized> Writer for &mut W {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError> {
        (**self).write_bytes(bytes)
    }
}

/// A [`Writer`] over a caller-provided fixed byte buffer. Never allocates.
///
/// This is the embedded path: size the buffer with
/// [`Encode::encoded_len`](crate::Encode::encoded_len), hand it here, encode, then
/// transmit [`SliceWriter::written`].
#[derive(Debug)]
pub struct SliceWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> SliceWriter<'a> {
    /// Wraps `buf`, writing from its start.
    #[must_use]
    pub fn new(buf: &'a mut [u8]) -> Self {
        SliceWriter { buf, pos: 0 }
    }

    /// Bytes written so far.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pos
    }

    /// Returns `true` if nothing has been written yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pos == 0
    }

    /// Bytes of space left.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// The bytes written so far.
    #[must_use]
    pub fn written(&self) -> &[u8] {
        &self.buf[..self.pos]
    }

    /// Consumes the writer, returning the written prefix of the original buffer.
    #[must_use]
    pub fn into_written(self) -> &'a [u8] {
        &self.buf[..self.pos]
    }

    /// Discards everything written, reusing the buffer.
    pub fn reset(&mut self) {
        self.pos = 0;
    }
}

impl Writer for SliceWriter<'_> {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError> {
        let end = self
            .pos
            .checked_add(bytes.len())
            .ok_or(CodecError::BufferFull {
                needed: bytes.len(),
                available: self.remaining(),
            })?;
        if end > self.buf.len() {
            return Err(CodecError::BufferFull {
                needed: bytes.len(),
                available: self.remaining(),
            });
        }
        self.buf[self.pos..end].copy_from_slice(bytes);
        self.pos = end;
        Ok(())
    }
}

/// A [`Writer`] that discards its input and only counts bytes.
///
/// Useful as an independent check on an [`Encode::encoded_len`](crate::Encode::encoded_len)
/// implementation — the test suite asserts the two always agree.
#[derive(Debug, Default, Clone, Copy)]
pub struct CountingWriter {
    len: usize,
}

impl CountingWriter {
    /// Creates a counter starting at zero.
    #[must_use]
    pub const fn new() -> Self {
        CountingWriter { len: 0 }
    }

    /// The number of bytes that would have been written.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if nothing has been counted.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Writer for CountingWriter {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError> {
        self.len = self
            .len
            .checked_add(bytes.len())
            .ok_or(CodecError::BufferFull {
                needed: bytes.len(),
                available: 0,
            })?;
        Ok(())
    }
}

#[cfg(feature = "alloc")]
impl Writer for alloc::vec::Vec<u8> {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError> {
        self.extend_from_slice(bytes);
        Ok(())
    }
}
