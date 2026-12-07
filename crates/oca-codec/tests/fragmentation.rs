//! Framing tests: the same PDUs delivered every way a TCP stream can deliver them.
//!
//! AES70.js's device conformance suite re-runs every test through a `FragmentationProxy`
//! that splits writes at random byte boundaries (`tests/device.js:36-95`), so a device
//! that only works on segment-aligned input fails the suite. These tests feed the golden
//! corpus through the [`FrameReader`] one byte at a time, in every fixed chunk size, and
//! all at once.

#[path = "fixtures/aes70js_vectors.rs"]
mod vectors;

use oca_codec::{CodecError, FrameReader, Message, Pdu, PduRef, Reader, SYNC_VAL};
use oca_codec::{Encode, Ocp1KeepAlive};

/// Pushes `data` into `framer` in `chunk`-sized pieces, draining whole PDUs as they
/// appear, and returns how many PDUs came out.
fn drain(framer: &mut FrameReader<'_>, data: &[u8], chunk: usize) -> usize {
    let mut frames = 0;
    let mut rest = data;
    while !rest.is_empty() {
        let piece = &rest[..chunk.min(rest.len())];
        let mut unpushed = piece;
        while !unpushed.is_empty() {
            let taken = framer.push(unpushed);
            unpushed = &unpushed[taken..];
            let mut progress = taken > 0;
            while let Some(pdu) = framer.next_pdu().expect("decode") {
                // Touch the messages so a lazily-broken frame would surface here.
                for message in pdu.messages() {
                    message.expect("message");
                }
                frames += 1;
                progress = true;
            }
            assert!(progress, "frame reader made no progress");
        }
        rest = &rest[piece.len()..];
    }
    frames
}

/// Every golden PDU, delivered one byte at a time.
#[test]
fn every_pdu_survives_single_byte_delivery() {
    let mut scratch = [0u8; 4096];
    for (name, bytes) in vectors::ALL_PDUS {
        let mut framer = FrameReader::new(&mut scratch);
        assert_eq!(drain(&mut framer, bytes, 1), 1, "{name}");
        assert_eq!(framer.buffered(), 0, "{name}: bytes left over");
    }
}

/// Every golden PDU, at every chunk size from 1 to its full length.
#[test]
fn every_pdu_survives_every_chunk_size() {
    let mut scratch = [0u8; 4096];
    for (name, bytes) in vectors::ALL_PDUS {
        for chunk in 1..=bytes.len() {
            let mut framer = FrameReader::new(&mut scratch);
            assert_eq!(drain(&mut framer, bytes, chunk), 1, "{name} chunk {chunk}");
        }
    }
}

/// A PDU split exactly inside the header, at every possible split point.
#[test]
fn split_mid_header() {
    let pdu = vectors::PDU_CMDRRQ_MIXED_PARAMS;
    let mut scratch = [0u8; 1024];
    for split in 1..10 {
        let mut framer = FrameReader::new(&mut scratch);
        framer.push(&pdu[..split]);
        assert!(
            framer.next_pdu().unwrap().is_none(),
            "a partial header must not yield a PDU (split at {split})"
        );
        framer.push(&pdu[split..]);
        let decoded = framer
            .next_pdu()
            .unwrap()
            .expect("PDU after the rest arrived");
        assert_eq!(decoded.wire_len(), pdu.len());
    }
}

/// A PDU split inside a multi-byte UTF-8 sequence of an `OcaString` parameter.
#[test]
fn split_mid_string() {
    // PDU_CMDRRQ_MIXED_PARAMS carries OcaString("Ünïcödé") in its parameter block, so
    // every offset past the header lands inside or between UTF-8 sequences.
    let pdu = vectors::PDU_CMDRRQ_MIXED_PARAMS;
    let mut scratch = [0u8; 1024];
    for split in 10..pdu.len() {
        let mut framer = FrameReader::new(&mut scratch);
        framer.push(&pdu[..split]);
        assert!(framer.next_pdu().unwrap().is_none(), "split at {split}");
        framer.push(&pdu[split..]);
        let decoded = framer.next_pdu().unwrap().expect("PDU");
        let Message::Command(cmd) = decoded.messages().next().unwrap().unwrap() else {
            panic!("expected a command");
        };
        // The string must survive reassembly byte-for-byte.
        let mut r = cmd.parameters.reader();
        assert_eq!(f32::decode(&mut r).unwrap(), -6.0);
        assert_eq!(
            oca_codec::OcaString::decode(&mut r).unwrap().as_str(),
            "Ünïcödé",
            "string corrupted when split at {split}"
        );
    }
}

use oca_codec::Decode;

/// The whole golden corpus concatenated into one buffer, then drained.
#[test]
fn many_pdus_in_one_push() {
    let mut stream: Vec<u8> = Vec::new();
    for (_, bytes) in vectors::ALL_PDUS {
        stream.extend_from_slice(bytes);
    }
    let mut scratch = vec![0u8; stream.len() + 16];
    let mut framer = FrameReader::new(&mut scratch);
    assert_eq!(framer.push(&stream), stream.len());
    let mut frames = 0;
    while framer.next_frame().unwrap().is_some() {
        frames += 1;
    }
    assert_eq!(frames, vectors::ALL_PDUS.len());
    assert_eq!(framer.buffered(), 0);
}

/// The same corpus at a spread of awkward chunk sizes, through a scratch buffer only
/// slightly larger than the biggest PDU.
#[test]
fn whole_corpus_at_awkward_chunk_sizes() {
    let mut stream: Vec<u8> = Vec::new();
    for (_, bytes) in vectors::ALL_PDUS {
        stream.extend_from_slice(bytes);
    }
    let biggest = vectors::ALL_PDUS
        .iter()
        .map(|(_, b)| b.len())
        .max()
        .unwrap();
    let mut scratch = vec![0u8; biggest + 3];
    for chunk in [1, 2, 3, 5, 7, 11, 13, 17, 31, 64, 127, 256, 1024] {
        let mut framer = FrameReader::new(&mut scratch);
        assert_eq!(
            drain(&mut framer, &stream, chunk),
            vectors::ALL_PDUS.len(),
            "chunk size {chunk}"
        );
        assert_eq!(framer.buffered(), 0, "chunk size {chunk}");
    }
}

/// A scratch buffer that fits exactly one of the PDUs being streamed.
#[test]
fn tight_scratch_buffer() {
    let keepalive = vectors::PDU_KEEPALIVE_1S;
    let mut stream = Vec::new();
    for _ in 0..5 {
        stream.extend_from_slice(keepalive);
    }
    let mut scratch = vec![0u8; keepalive.len()];
    let mut framer = FrameReader::new(&mut scratch);
    assert_eq!(drain(&mut framer, &stream, 3), 5);
}

/// A PDU bigger than the scratch buffer is reported, not silently stalled.
#[test]
fn oversized_pdu_is_reported() {
    let batch = vectors::PDU_CMD_BATCH_21;
    let mut scratch = vec![0u8; 32];
    let mut framer = FrameReader::new(&mut scratch);
    framer.push(batch);
    assert!(matches!(
        framer.next_frame(),
        Err(CodecError::PduTooLarge { .. })
    ));
}

/// A stream that is not at a PDU boundary is refused rather than resynchronised.
#[test]
fn misframed_stream_is_refused() {
    let mut scratch = [0u8; 256];
    let mut framer = FrameReader::new(&mut scratch);
    framer.push(&[0x00, 0x3b, 0x00, 0x04]);
    assert_eq!(framer.next_frame(), Err(CodecError::BadSync(0x00)));
    // AES70-3 §6.2.1.1 says close the connection; the reader stays in the error state.
    assert_eq!(framer.next_frame(), Err(CodecError::BadSync(0x00)));
}

/// Interleaving a device's own writes with reads, the way a session loop does.
#[test]
fn device_style_exchange() {
    let mut scratch = [0u8; 512];
    let mut framer = FrameReader::new(&mut scratch);

    // Controller's keep-alive arrives in two pieces.
    framer.push(&vectors::PDU_KEEPALIVE_1S[..5]);
    assert!(framer.next_pdu().unwrap().is_none());
    framer.push(&vectors::PDU_KEEPALIVE_1S[5..]);
    let pdu = framer.next_pdu().unwrap().unwrap();
    let Message::KeepAlive(ka) = pdu.messages().next().unwrap().unwrap() else {
        panic!("expected keep-alive");
    };

    // The device answers with its own — the exchange AES70 Explorer blocks on.
    let mut out = [0u8; 32];
    let reply = Ocp1KeepAlive::from_millis(ka.as_millis());
    let wire = PduRef::single(&reply).encode_to_slice(&mut out).unwrap();
    assert_eq!(wire, vectors::PDU_KEEPALIVE_1S);

    // Then a batch of commands arrives.
    framer.push(vectors::PDU_CMD_BATCH_2);
    let pdu = framer.next_pdu().unwrap().unwrap();
    assert_eq!(pdu.message_count(), 2);
}

/// `Pdu::decode` on a buffer holding several PDUs consumes exactly one.
#[test]
fn pdu_decode_consumes_exactly_one() {
    let mut stream = Vec::new();
    stream.extend_from_slice(vectors::PDU_KEEPALIVE_1S);
    stream.extend_from_slice(vectors::PDU_RSP_OK);
    let mut r = Reader::new(&stream);
    let first = Pdu::decode(&mut r).unwrap();
    assert_eq!(first.wire_len(), vectors::PDU_KEEPALIVE_1S.len());
    assert_eq!(r.position(), vectors::PDU_KEEPALIVE_1S.len());
    let second = Pdu::decode(&mut r).unwrap();
    assert_eq!(second.wire_len(), vectors::PDU_RSP_OK.len());
    assert!(r.is_empty());
}

#[test]
fn sync_value_is_the_documented_constant() {
    assert_eq!(SYNC_VAL, 0x3b);
    for (name, bytes) in vectors::ALL_PDUS {
        assert_eq!(bytes[0], SYNC_VAL, "{name}");
    }
}
