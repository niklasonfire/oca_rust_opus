//! Hostile-input tests. The bar is *never panic* — always a `CodecError`.
//!
//! A device parses bytes from anyone who can open a TCP connection to it, so the decoder
//! is the crate's attack surface. These tests take the AES70.js golden corpus and mangle
//! it every systematic way: truncate it at every offset, corrupt every byte, invert every
//! size field, and feed pseudo-random noise. Any panic — an index out of bounds, an
//! arithmetic overflow, an `unwrap` — fails the suite.

#[path = "fixtures/aes70js_vectors.rs"]
mod vectors;

use oca_codec::{
    CodecError, Decode, FrameReader, Message, OcaBitstring, OcaBlob, OcaBlobFixedLen, OcaList32Ref,
    OcaListRef, OcaLongBlob, OcaMapRef, OcaString, Ocp1Command, Ocp1Header, Ocp1KeepAlive,
    Ocp1Notification2, Ocp1Notification2ExceptionData, Ocp1Response, Pdu, Reader, PDU_PREFIX_LEN,
};
use oca_types::{ClassId, EventId, Handle, MethodId, ONo, OcaStatus, PropertyId};

/// Runs every decoder in the crate over `data`, ignoring results. A panic fails the test.
fn decode_everything(data: &[u8]) {
    let _ = Pdu::decode(&mut Reader::new(data));
    let _ = Ocp1Header::decode_exact(data);
    let _ = Ocp1Command::decode_exact(data);
    let _ = Ocp1Response::decode_exact(data);
    let _ = Ocp1Notification2::decode_exact(data);
    let _ = Ocp1Notification2ExceptionData::decode_exact(data);
    let _ = Ocp1KeepAlive::decode_exact(data);
    let _ = OcaString::decode_exact(data);
    let _ = OcaBlob::decode_exact(data);
    let _ = OcaLongBlob::decode_exact(data);
    let _ = OcaBlobFixedLen::<4>::decode_exact(data);
    let _ = OcaBlobFixedLen::<16>::decode_exact(data);
    let _ = OcaBitstring::decode_exact(data);
    let _ = ClassId::decode_exact(data);
    let _ = ONo::decode_exact(data);
    let _ = Handle::decode_exact(data);
    let _ = MethodId::decode_exact(data);
    let _ = EventId::decode_exact(data);
    let _ = PropertyId::decode_exact(data);
    let _ = OcaStatus::decode_exact(data);
    let _ = <OcaListRef<'_, u8>>::decode_exact(data);
    let _ = <OcaListRef<'_, u32>>::decode_exact(data);
    let _ = <OcaListRef<'_, OcaString<'_>>>::decode_exact(data);
    let _ = <OcaListRef<'_, OcaListRef<'_, u16>>>::decode_exact(data);
    let _ = <OcaList32Ref<'_, u32>>::decode_exact(data);
    let _ = <OcaMapRef<'_, u16, OcaString<'_>>>::decode_exact(data);
    let _ = u64::decode_exact(data);
    let _ = f64::decode_exact(data);

    // Also push it through the streaming path, which has its own arithmetic.
    let mut scratch = [0u8; 512];
    let mut framer = FrameReader::new(&mut scratch);
    let mut rest = data;
    while !rest.is_empty() {
        let taken = framer.push(rest);
        if taken == 0 {
            break;
        }
        rest = &rest[taken..];
        loop {
            match framer.next_pdu() {
                Ok(Some(pdu)) => {
                    for message in pdu.messages() {
                        let _ = message;
                    }
                }
                Ok(None) => break,
                Err(_) => return,
            }
        }
    }
}

/// Every prefix of every golden PDU must be rejected or reported as incomplete.
#[test]
fn truncated_pdus_never_panic() {
    for (name, bytes) in vectors::ALL_PDUS {
        for len in 0..bytes.len() {
            decode_everything(&bytes[..len]);
            // A short PDU must never decode as a whole one.
            assert!(
                Pdu::decode(&mut Reader::new(&bytes[..len])).is_err(),
                "{name}: truncation to {len} bytes decoded as a complete PDU"
            );
        }
        // The complete thing must still work.
        assert!(Pdu::decode(&mut Reader::new(bytes)).is_ok(), "{name}");
    }
}

/// Corrupt each byte of each PDU to a spread of hostile values.
#[test]
fn single_byte_corruption_never_panics() {
    let mut buf = vec![0u8; 4096];
    for (_, bytes) in vectors::ALL_PDUS {
        for pos in 0..bytes.len() {
            for replacement in [0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff] {
                buf[..bytes.len()].copy_from_slice(bytes);
                buf[pos] = replacement;
                decode_everything(&buf[..bytes.len()]);
            }
        }
    }
}

/// Every bit of every PDU flipped, one at a time, for the small vectors.
#[test]
fn single_bit_flips_never_panic() {
    let mut buf = vec![0u8; 4096];
    for (_, bytes) in vectors::ALL_PDUS {
        if bytes.len() > 64 {
            continue; // the byte-corruption test already covers the large ones
        }
        for pos in 0..bytes.len() {
            for bit in 0..8 {
                buf[..bytes.len()].copy_from_slice(bytes);
                buf[pos] ^= 1 << bit;
                decode_everything(&buf[..bytes.len()]);
            }
        }
    }
}

/// A `PduSize` field set to every interesting value.
#[test]
fn absurd_pdu_sizes_are_errors_not_panics() {
    let mut buf = vec![0u8; 4096];
    for (name, bytes) in vectors::ALL_PDUS {
        for size in [
            0u32,
            1,
            8,
            9,
            10,
            bytes.len() as u32,
            bytes.len() as u32 + 1,
            0x7fff_ffff,
            0x8000_0000,
            u32::MAX - 1,
            u32::MAX,
        ] {
            buf[..bytes.len()].copy_from_slice(bytes);
            buf[3..7].copy_from_slice(&size.to_be_bytes());
            let result = Pdu::decode(&mut Reader::new(&buf[..bytes.len()]));
            if size != (bytes.len() - 1) as u32 {
                assert!(
                    result.is_err(),
                    "{name}: PduSize {size} accepted for a {}-byte PDU",
                    bytes.len()
                );
            }
            decode_everything(&buf[..bytes.len()]);
        }
    }
}

/// Every inner size field (`CommandSize` / `ResponseSize` / `NotificationSize`) lied about.
#[test]
fn lying_inner_size_fields_are_rejected() {
    let mut buf = vec![0u8; 4096];
    for (name, bytes) in vectors::ALL_PDUS {
        if bytes.len() <= PDU_PREFIX_LEN + 4 {
            continue;
        }
        let original = u32::from_be_bytes([
            bytes[PDU_PREFIX_LEN],
            bytes[PDU_PREFIX_LEN + 1],
            bytes[PDU_PREFIX_LEN + 2],
            bytes[PDU_PREFIX_LEN + 3],
        ]);
        if original == 0 {
            continue; // keep-alive has no inner size field
        }
        for size in [0u32, 1, original - 1, original + 1, u32::MAX] {
            buf[..bytes.len()].copy_from_slice(bytes);
            buf[PDU_PREFIX_LEN..PDU_PREFIX_LEN + 4].copy_from_slice(&size.to_be_bytes());
            assert!(
                Pdu::decode(&mut Reader::new(&buf[..bytes.len()])).is_err(),
                "{name}: inner size {size} accepted (real size {original})"
            );
        }
    }
}

/// Every value of the `PduType` byte.
#[test]
fn every_message_type_byte() {
    let mut buf = vec![0u8; 4096];
    for (_, bytes) in vectors::ALL_PDUS {
        for ty in 0u8..=255 {
            buf[..bytes.len()].copy_from_slice(bytes);
            buf[7] = ty;
            let result = Pdu::decode(&mut Reader::new(&buf[..bytes.len()]));
            if ty > 5 {
                assert_eq!(result, Err(CodecError::UnknownMessageType(ty)));
            }
        }
    }
}

/// Every value of the `MessageCount` field, on a keep-alive and on a batch.
#[test]
fn every_message_count() {
    let mut buf = vec![0u8; 4096];
    for (name, bytes) in [
        ("keepalive", vectors::PDU_KEEPALIVE_1S),
        ("batch21", vectors::PDU_CMD_BATCH_21),
    ] {
        for count in 0u16..=1024 {
            buf[..bytes.len()].copy_from_slice(bytes);
            buf[8..10].copy_from_slice(&count.to_be_bytes());
            let result = Pdu::decode(&mut Reader::new(&buf[..bytes.len()]));
            if count == 0 {
                assert_eq!(result, Err(CodecError::BadMessageCount(0)), "{name}");
            }
            if name == "keepalive" && count != 1 {
                assert!(result.is_err(), "keep-alive accepted MessageCount {count}");
            }
        }
    }
}

/// Pseudo-random byte soup, deterministic so a failure is reproducible.
#[test]
fn random_noise_never_panics() {
    // xorshift64*, seeded so this test is a fixed corpus rather than a flake generator.
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };

    let mut buf = [0u8; 300];
    for round in 0..2000 {
        let len = (next() as usize % buf.len()) + 1;
        for byte in buf.iter_mut().take(len) {
            *byte = (next() >> 24) as u8;
        }
        // Half the rounds start from a valid sync byte, so the decoder gets past the
        // first gate and into the arithmetic that actually matters.
        if round % 2 == 0 {
            buf[0] = oca_codec::SYNC_VAL;
        }
        decode_everything(&buf[..len]);
    }
}

/// Valid headers wrapped around random bodies: the deepest path into the message
/// decoders that a fuzzer would find.
#[test]
fn valid_header_random_body_never_panics() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };

    let mut buf = [0u8; 200];
    for _ in 0..4000 {
        let body_len = next() as usize % 120;
        let total = PDU_PREFIX_LEN + body_len;
        buf[0] = oca_codec::SYNC_VAL;
        buf[1..3].copy_from_slice(&4u16.to_be_bytes());
        buf[3..7].copy_from_slice(&((9 + body_len) as u32).to_be_bytes());
        buf[7] = (next() % 6) as u8;
        buf[8..10].copy_from_slice(&(((next() % 8) + 1) as u16).to_be_bytes());
        for byte in buf.iter_mut().take(total).skip(PDU_PREFIX_LEN) {
            *byte = (next() >> 24) as u8;
        }
        if let Ok(pdu) = Pdu::decode(&mut Reader::new(&buf[..total])) {
            // If it decoded, walking it must also be safe and must agree with the header.
            let mut seen = 0;
            for message in pdu.messages() {
                let message = message.expect("validated PDU yielded a bad message");
                match message {
                    Message::Command(c) => {
                        let _ = c.parameters.data();
                    }
                    Message::Response(r) => {
                        let _ = r.parameters.data();
                    }
                    Message::Notification2(n) => {
                        let _ = n.data;
                    }
                    Message::Notification1(_) | Message::KeepAlive(_) => {}
                }
                seen += 1;
            }
            assert_eq!(seen, usize::from(pdu.message_count()));
        }
    }
}

/// String decoding specifically: the codepoint walk is the trickiest arithmetic here.
#[test]
fn hostile_strings_never_panic() {
    let mut state = 0xDEAD_BEEF_CAFE_BABEu64;
    let mut next = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };

    let mut buf = [0u8; 64];
    for _ in 0..5000 {
        let len = (next() as usize % 40) + 2;
        // A plausible-but-hostile codepoint count.
        let count = (next() % 70_000) as u16;
        buf[0..2].copy_from_slice(&count.to_be_bytes());
        for byte in buf.iter_mut().take(len).skip(2) {
            *byte = (next() >> 24) as u8;
        }
        let _ = OcaString::decode_exact(&buf[..len]);
    }

    // Hand-picked pathological cases.
    let cases: &[&[u8]] = &[
        &[0xff, 0xff],                   // 65535 codepoints, no payload
        &[0x00, 0x01, 0xc2],             // lead byte, missing continuation
        &[0x00, 0x01, 0xf4, 0x8f, 0xbf], // 4-byte lead, only 3 bytes present
        &[0x00, 0x01, 0xf5],             // invalid lead byte
        &[0x00, 0x01, 0x80],             // continuation byte as lead
        &[0x00, 0x02, 0xc3, 0x9c],       // byte-count prefix from a wrong peer
        &[0x00, 0x03, 0xed, 0xa0, 0x80], // UTF-8-encoded surrogate
        &[0x00, 0x01, 0xc0, 0x80],       // overlong NUL
        &[0x00, 0x00, 0x41],             // zero codepoints but trailing byte
    ];
    for case in cases {
        assert!(
            OcaString::decode_exact(case).is_err(),
            "expected an error for {case:02x?}"
        );
    }
}

/// Sequence counts far larger than the bytes available must be rejected in O(1).
#[test]
fn absurd_sequence_counts_are_rejected_cheaply() {
    // A u16 count of 0xffff with a two-byte payload.
    assert!(matches!(
        <OcaListRef<'_, u32>>::decode_exact(&[0xff, 0xff, 0x00, 0x00]),
        Err(CodecError::Truncated { .. })
    ));
    // A u32 count of 0xffffffff.
    assert!(matches!(
        <OcaList32Ref<'_, u8>>::decode_exact(&[0xff, 0xff, 0xff, 0xff, 0x00]),
        Err(CodecError::Truncated { .. })
    ));
    // A bitstring claiming 65535 bits with no payload.
    assert!(OcaBitstring::decode_exact(&[0xff, 0xff]).is_err());
    // A blob claiming 65535 bytes with none present.
    assert!(OcaBlob::decode_exact(&[0xff, 0xff]).is_err());
    assert!(OcaLongBlob::decode_exact(&[0xff, 0xff, 0xff, 0xff]).is_err());
    // A class id claiming more levels than fit.
    assert!(ClassId::decode_exact(&[0xff, 0xff]).is_err());
}

/// The empty input, which is where off-by-one bugs like to live.
#[test]
fn empty_input() {
    decode_everything(&[]);
    assert!(Pdu::decode(&mut Reader::new(&[])).is_err());
    assert!(OcaString::decode_exact(&[]).is_err());

    let mut scratch = [0u8; 32];
    let mut framer = FrameReader::new(&mut scratch);
    assert_eq!(framer.push(&[]), 0);
    assert!(framer.next_frame().unwrap().is_none());
}

/// A response whose `ParameterCount` disagrees with its payload, both directions.
#[test]
fn parameter_count_must_agree_with_the_payload() {
    // PDU_RSP_STRING_PARAM: ParameterCount 1, six payload bytes. Offset 19 is the count.
    let mut buf = vectors::PDU_RSP_STRING_PARAM.to_vec();
    assert_eq!(buf[19], 1);
    buf[19] = 0;
    assert!(matches!(
        Pdu::decode(&mut Reader::new(&buf)),
        Err(CodecError::ParameterCountMismatch { .. })
    ));

    // The other direction: a count with no payload.
    let mut buf = vectors::PDU_RSP_OK.to_vec();
    assert_eq!(buf[19], 0);
    buf[19] = 1;
    assert!(matches!(
        Pdu::decode(&mut Reader::new(&buf)),
        Err(CodecError::ParameterCountMismatch { .. })
    ));
}
