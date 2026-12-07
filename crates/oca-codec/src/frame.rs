//! Reassembling whole OCP.1 PDUs from an arbitrarily fragmented byte stream.

use crate::error::CodecError;
use crate::pdu::{Pdu, HEADER_LEN, PDU_PREFIX_LEN, SYNC_VAL};
use crate::reader::Reader;

/// Splits a TCP-style byte stream into whole OCP.1 PDUs, buffering partial ones.
///
/// # Why this has to be right
///
/// TCP gives a byte stream, not messages. A PDU can arrive split across any number of
/// segments — mid-header, mid-string, mid-anything — and several PDUs can arrive in one
/// read. Neither is an edge case: AES70.js's own device conformance suite runs *every*
/// test a second time through a `FragmentationProxy` that splits writes at random byte
/// boundaries (`tests/device.js:36-95`), and a single observed PDU from AES70 Explorer
/// carried 21 batched commands.
///
/// # No allocation
///
/// The reader works entirely inside a caller-provided scratch buffer. Its capacity is the
/// largest PDU that can be received: a `PduSize` larger than the buffer is reported as
/// [`CodecError::PduTooLarge`] rather than stalling forever waiting for bytes that will
/// never fit. Completed frames are consumed by compaction (a `copy_within` of whatever
/// tail remains), so steady-state memory is exactly the buffer.
///
/// # Usage
///
/// ```
/// use oca_codec::{FrameReader, MessageType};
///
/// let mut scratch = [0u8; 256];
/// let mut framer = FrameReader::new(&mut scratch);
///
/// // A 1-second keep-alive, delivered one byte at a time.
/// let wire = [0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b, 0x04, 0x00, 0x01, 0x00, 0x01];
/// let mut complete = 0;
/// for byte in wire {
///     assert_eq!(framer.push(&[byte]), 1);
///     while let Some(pdu) = framer.next_pdu().unwrap() {
///         assert_eq!(pdu.message_type(), MessageType::KeepAlive);
///         complete += 1;
///     }
/// }
/// assert_eq!(complete, 1);
/// ```
///
/// # Error states are terminal
///
/// [`CodecError::BadSync`] and [`CodecError::PduTooLarge`] mean the stream is no longer
/// interpretable. AES70-3 §6.2.1.1 requires closing the connection on a bad sync value,
/// and there is no resynchronisation rule to recover with. Repeated calls keep returning
/// the same error; drop the connection.
#[derive(Debug)]
pub struct FrameReader<'buf> {
    buf: &'buf mut [u8],
    /// Bytes currently held in `buf[..len]`.
    len: usize,
    /// Length of the frame handed out by the last `next_frame`, still occupying the front
    /// of the buffer. Dropped at the start of the next call, which is what lets the
    /// returned slice borrow the buffer safely.
    pending: usize,
}

impl<'buf> FrameReader<'buf> {
    /// Wraps a scratch buffer.
    ///
    /// The buffer must be able to hold the largest PDU the peer may send; 64 KiB
    /// comfortably covers the AES70 Explorer, which batches up to 64 KB per PDU.
    #[must_use]
    pub fn new(buf: &'buf mut [u8]) -> Self {
        FrameReader {
            buf,
            len: 0,
            pending: 0,
        }
    }

    /// Total scratch capacity in bytes.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    /// The largest `PduSize` this reader can accept, i.e. capacity minus the sync byte.
    #[must_use]
    pub fn max_pdu_size(&self) -> usize {
        self.buf.len().saturating_sub(1)
    }

    /// Bytes buffered but not yet consumed as a frame.
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.len - self.pending
    }

    /// Bytes of scratch still free.
    #[must_use]
    pub fn free(&self) -> usize {
        self.buf.len() - self.buffered()
    }

    /// Discards all buffered bytes.
    pub fn reset(&mut self) {
        self.len = 0;
        self.pending = 0;
    }

    /// Appends as much of `data` as fits, returning how many bytes were taken.
    ///
    /// A short return means the scratch buffer is full: drain it with
    /// [`FrameReader::next_frame`] and push the remainder. If a short return happens with
    /// no frame available, the peer has sent a PDU larger than the buffer and
    /// [`FrameReader::next_frame`] will say so.
    pub fn push(&mut self, data: &[u8]) -> usize {
        self.release_pending();
        let take = data.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + take].copy_from_slice(&data[..take]);
        self.len += take;
        take
    }

    /// Returns the next complete PDU as raw bytes, or `None` if more input is needed.
    ///
    /// The slice covers the whole PDU, sync byte included, and stays valid until the next
    /// call on this reader.
    ///
    /// # Errors
    ///
    /// * [`CodecError::BadSync`] — the stream is not at a PDU boundary. Terminal.
    /// * [`CodecError::PduTooShort`] — `PduSize` below the 9-byte header. Terminal.
    /// * [`CodecError::PduTooLarge`] — `PduSize` exceeds the scratch buffer. Terminal.
    pub fn next_frame(&mut self) -> Result<Option<&[u8]>, CodecError> {
        self.release_pending();
        let Some(total) = self.frame_len()? else {
            return Ok(None);
        };
        if self.len < total {
            return Ok(None);
        }
        self.pending = total;
        Ok(Some(&self.buf[..total]))
    }

    /// Returns the next complete PDU, decoded and validated.
    ///
    /// Equivalent to [`FrameReader::next_frame`] followed by [`Pdu::decode`].
    ///
    /// # Errors
    ///
    /// As [`FrameReader::next_frame`] and [`Pdu::decode`].
    pub fn next_pdu(&mut self) -> Result<Option<Pdu<'_>>, CodecError> {
        match self.next_frame()? {
            None => Ok(None),
            Some(frame) => {
                let mut r = Reader::new(frame);
                let pdu = Pdu::decode(&mut r)?;
                r.expect_exhausted()?;
                Ok(Some(pdu))
            }
        }
    }

    /// Drops the frame handed out by the previous call, compacting the buffer.
    fn release_pending(&mut self) {
        if self.pending == 0 {
            return;
        }
        self.buf.copy_within(self.pending..self.len, 0);
        self.len -= self.pending;
        self.pending = 0;
    }

    /// Total wire length of the frame at the front of the buffer, if the header has
    /// arrived. `Ok(None)` means "keep reading".
    fn frame_len(&self) -> Result<Option<usize>, CodecError> {
        if self.len < PDU_PREFIX_LEN {
            // Not even the header yet. Check the sync byte as soon as it exists so a
            // misframed stream is caught on the first byte rather than after 10.
            if let Some(&sync) = self.buf.first() {
                if self.len > 0 && sync != SYNC_VAL {
                    return Err(CodecError::BadSync(sync));
                }
            }
            return Ok(None);
        }
        let head = &self.buf[..PDU_PREFIX_LEN];
        if head[0] != SYNC_VAL {
            return Err(CodecError::BadSync(head[0]));
        }
        let pdu_size = u32::from_be_bytes([head[3], head[4], head[5], head[6]]);
        if pdu_size < HEADER_LEN as u32 {
            return Err(CodecError::PduTooShort(pdu_size));
        }
        let total = 1 + pdu_size as usize;
        if total > self.buf.len() {
            return Err(CodecError::PduTooLarge {
                declared: pdu_size,
                limit: self.max_pdu_size(),
            });
        }
        Ok(Some(total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::MessageType;

    const KEEPALIVE_1S: [u8; 12] = [
        0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b, 0x04, 0x00, 0x01, 0x00, 0x01,
    ];

    fn feed_in_chunks(data: &[u8], chunk: usize) -> usize {
        let mut scratch = [0u8; 512];
        let mut framer = FrameReader::new(&mut scratch);
        let mut frames = 0;
        let mut offset = 0;
        while offset < data.len() {
            let end = (offset + chunk).min(data.len());
            let mut slice = &data[offset..end];
            while !slice.is_empty() {
                let taken = framer.push(slice);
                slice = &slice[taken..];
                while let Some(pdu) = framer.next_pdu().unwrap() {
                    assert_eq!(pdu.message_type(), MessageType::KeepAlive);
                    frames += 1;
                }
                if taken == 0 {
                    panic!("no progress");
                }
            }
            offset = end;
        }
        frames
    }

    #[test]
    fn reassembles_at_every_chunk_size() {
        let mut stream = [0u8; 36];
        stream[..12].copy_from_slice(&KEEPALIVE_1S);
        stream[12..24].copy_from_slice(&KEEPALIVE_1S);
        stream[24..].copy_from_slice(&KEEPALIVE_1S);
        for chunk in 1..=stream.len() {
            assert_eq!(feed_in_chunks(&stream, chunk), 3, "chunk size {chunk}");
        }
    }

    #[test]
    fn three_pdus_in_one_push() {
        let mut stream = [0u8; 36];
        stream[..12].copy_from_slice(&KEEPALIVE_1S);
        stream[12..24].copy_from_slice(&KEEPALIVE_1S);
        stream[24..].copy_from_slice(&KEEPALIVE_1S);
        let mut scratch = [0u8; 128];
        let mut framer = FrameReader::new(&mut scratch);
        assert_eq!(framer.push(&stream), 36);
        let mut n = 0;
        while framer.next_frame().unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, 3);
        assert_eq!(framer.buffered(), 0);
    }

    #[test]
    fn partial_pdu_yields_nothing() {
        let mut scratch = [0u8; 64];
        let mut framer = FrameReader::new(&mut scratch);
        framer.push(&KEEPALIVE_1S[..11]);
        assert!(framer.next_frame().unwrap().is_none());
        framer.push(&KEEPALIVE_1S[11..]);
        assert_eq!(framer.next_frame().unwrap().unwrap(), &KEEPALIVE_1S);
        assert!(framer.next_frame().unwrap().is_none());
    }

    #[test]
    fn bad_sync_is_caught_on_the_first_byte() {
        let mut scratch = [0u8; 64];
        let mut framer = FrameReader::new(&mut scratch);
        framer.push(&[0x00]);
        assert_eq!(framer.next_frame(), Err(CodecError::BadSync(0)));
    }

    #[test]
    fn pdu_larger_than_scratch_is_rejected_not_stalled() {
        let mut scratch = [0u8; 32];
        let mut framer = FrameReader::new(&mut scratch);
        let mut header = KEEPALIVE_1S;
        header[3..7].copy_from_slice(&10_000u32.to_be_bytes());
        framer.push(&header);
        assert_eq!(
            framer.next_frame(),
            Err(CodecError::PduTooLarge {
                declared: 10_000,
                limit: 31,
            })
        );
    }

    #[test]
    fn pdu_size_below_header_is_rejected() {
        let mut scratch = [0u8; 64];
        let mut framer = FrameReader::new(&mut scratch);
        let mut header = KEEPALIVE_1S;
        header[3..7].copy_from_slice(&3u32.to_be_bytes());
        framer.push(&header);
        assert_eq!(framer.next_frame(), Err(CodecError::PduTooShort(3)));
    }

    #[test]
    fn push_saturates_and_resumes() {
        // 20 bytes of scratch: exactly one keep-alive fits, the next partially.
        let mut scratch = [0u8; 20];
        let mut framer = FrameReader::new(&mut scratch);
        let mut stream = [0u8; 24];
        stream[..12].copy_from_slice(&KEEPALIVE_1S);
        stream[12..].copy_from_slice(&KEEPALIVE_1S);
        assert_eq!(framer.push(&stream), 20);
        assert_eq!(framer.next_frame().unwrap().unwrap().len(), 12);
        // Consuming the first frame frees room for the rest of the second.
        assert_eq!(framer.push(&stream[20..]), 4);
        assert_eq!(framer.next_frame().unwrap().unwrap().len(), 12);
    }
}
