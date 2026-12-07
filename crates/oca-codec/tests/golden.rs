//! Differential tests against AES70.js.
//!
//! Every vector in `fixtures/aes70js_vectors.rs` is the literal output of the reference
//! implementation's own encoders (see that file's header for how to regenerate). Each
//! test below builds the equivalent Rust value, asserts our encoding is byte-identical,
//! and asserts our decoder reproduces the value.
//!
//! Matching AES70.js *is* the acceptance criterion: it is the library AES70 Explorer runs
//! on, and where it disagrees with the AES70-3 PDF, it wins.

#[path = "fixtures/aes70js_vectors.rs"]
mod vectors;

use oca_codec::{
    bitstring_bytes, BitstringBuf, CountingWriter, Decode, Encode, Message, MessageType,
    Notification2ExceptionType, Notification2Type, OcaArray1D, OcaArray1DRef, OcaBitSet16,
    OcaBitstring, OcaBlob, OcaBlobFixedLen, OcaList, OcaList32, OcaList32Ref, OcaListRef,
    OcaLongBlob, OcaMap, OcaMapRef, OcaMultiMap, OcaString, Ocp1Command, Ocp1KeepAlive,
    Ocp1Notification2, Ocp1Notification2ExceptionData, Ocp1Parameters, Ocp1Response, Pdu, PduRef,
    Reader, SliceWriter, Writer,
};
use oca_types::{ClassId, ClassVersion, EventId, Handle, MethodId, ONo, OcaStatus, PropertyId};

const SCRATCH: usize = 8192;

/// Encodes `value` and asserts it is byte-identical to the AES70.js vector, that
/// `encoded_len` agrees with what was written, and that decoding round-trips.
fn assert_codec<'a, T>(expected: &'a [u8], value: T)
where
    T: Encode + Decode<'a> + PartialEq + core::fmt::Debug,
{
    let mut buf = [0u8; SCRATCH];
    let written = value.encode_to_slice(&mut buf).expect("encode");
    assert_eq!(written, expected, "encoding mismatch for {value:?}");
    assert_eq!(
        value.encoded_len(),
        written.len(),
        "encoded_len disagrees with encode for {value:?}"
    );
    let mut counter = CountingWriter::new();
    value.encode(&mut counter).unwrap();
    assert_eq!(counter.len(), written.len());
    let decoded = T::decode_exact(expected).expect("decode");
    assert_eq!(decoded, value, "decode mismatch");
}

/// As [`assert_codec`] but for types whose decoded form is a different (borrowing) type.
fn assert_encodes(expected: &[u8], value: &impl Encode) {
    let mut buf = [0u8; SCRATCH];
    let written = value.encode_to_slice(&mut buf).expect("encode");
    assert_eq!(written, expected);
    assert_eq!(value.encoded_len(), written.len());
}

// -------------------------------------------------------------------------- scalars

#[test]
fn scalars_match_aes70js() {
    assert_codec(vectors::BOOL_TRUE, true);
    assert_codec(vectors::BOOL_FALSE, false);
    assert_codec(vectors::INT8_MIN, -128i8);
    assert_codec(vectors::INT16_NEG, -12_345i16);
    assert_codec(vectors::INT32_NEG, -2_000_000_000i32);
    assert_codec(vectors::INT64_NEG, -9_007_199_254_740_991i64);
    assert_codec(vectors::UINT8_MAX, 255u8);
    assert_codec(vectors::UINT16_MAX, 65_535u16);
    assert_codec(vectors::UINT32_VAL, 0x1122_3344u32);
    assert_codec(vectors::UINT64_VAL, 1_311_768_467_463_790_320u64);
    assert_codec(vectors::FLOAT32_NEG18_625, -18.625f32);
    assert_codec(vectors::FLOAT32_NEG6, -6.0f32);
    assert_codec(vectors::FLOAT64_PI, core::f64::consts::PI);
}

#[test]
fn every_scalar_is_big_endian() {
    // A little-endian encoder would pass the round-trip tests but fail on the wire.
    assert_eq!(vectors::UINT16_MAX, &[0xff, 0xff]);
    assert_eq!(vectors::UINT32_VAL, &[0x11, 0x22, 0x33, 0x44]);
    assert_eq!(
        vectors::UINT64_VAL,
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0]
    );
    assert_eq!(vectors::FLOAT32_NEG6, &[0xc0, 0xc0, 0x00, 0x00]);
}

// -------------------------------------------------------------------------- strings

#[test]
fn strings_match_aes70js() {
    assert_codec(vectors::STRING_EMPTY, OcaString(""));
    assert_codec(vectors::STRING_RETRIES, OcaString("Retries"));
    assert_codec(vectors::STRING_UNICODE, OcaString("Ünïcödé"));
    assert_codec(vectors::STRING_EMOJI, OcaString("\u{1F50A}"));
    assert_codec(vectors::STRING_MIXED, OcaString("Gain \u{1F50A} Ü"));
    assert_codec(vectors::STRING_CJK, OcaString("音量"));
}

/// The headline interop hazard, asserted directly against AES70.js's own bytes.
#[test]
fn aes70js_string_prefix_is_codepoints_not_bytes() {
    // "Ünïcödé": 7 codepoints, 11 UTF-8 bytes.
    let prefix = u16::from_be_bytes([vectors::STRING_UNICODE[0], vectors::STRING_UNICODE[1]]);
    assert_eq!(prefix, 7);
    assert_eq!(vectors::STRING_UNICODE.len() - 2, 11);
    assert_ne!(usize::from(prefix), vectors::STRING_UNICODE.len() - 2);

    // An astral codepoint counts as one, not two: AES70.js's count_codepoints skips the
    // low surrogate even though JS strings are UTF-16.
    let prefix = u16::from_be_bytes([vectors::STRING_EMOJI[0], vectors::STRING_EMOJI[1]]);
    assert_eq!(prefix, 1);
    assert_eq!(vectors::STRING_EMOJI.len() - 2, 4);

    // "音量": 2 codepoints, 6 bytes.
    let prefix = u16::from_be_bytes([vectors::STRING_CJK[0], vectors::STRING_CJK[1]]);
    assert_eq!(prefix, 2);
    assert_eq!(vectors::STRING_CJK.len() - 2, 6);

    // ASCII is where the two coincide — which is why the bug survives to production.
    let prefix = u16::from_be_bytes([vectors::STRING_RETRIES[0], vectors::STRING_RETRIES[1]]);
    assert_eq!(usize::from(prefix), vectors::STRING_RETRIES.len() - 2);
}

// ---------------------------------------------------------------------------- blobs

#[test]
fn blobs_match_aes70js() {
    assert_codec(vectors::BLOB_EMPTY, OcaBlob(&[]));
    assert_codec(vectors::BLOB_3, OcaBlob(&[1, 2, 3]));
    assert_codec(vectors::LONGBLOB_3, OcaLongBlob(&[1, 2, 3]));
    assert_codec(
        vectors::BLOBFIXED_4,
        OcaBlobFixedLen::new([0xde, 0xad, 0xbe, 0xef]),
    );
    // The fixed-length blob carries no prefix at all.
    assert_eq!(vectors::BLOBFIXED_4.len(), 4);
}

// ----------------------------------------------------------------------- bit types

#[test]
fn bitstrings_match_aes70js() {
    assert_codec(vectors::BITSTRING_EMPTY, OcaBitstring::EMPTY);

    let mut three = BitstringBuf::<1>::new(3).unwrap();
    three.set(0, true).unwrap();
    three.set(2, true).unwrap();
    assert_encodes(vectors::BITSTRING_3, &three.as_bitstring());

    let mut nine = BitstringBuf::<2>::new(9).unwrap();
    nine.set(0, true).unwrap();
    nine.set(8, true).unwrap();
    assert_encodes(vectors::BITSTRING_9, &nine.as_bitstring());

    // MSB-first: bit 0 is the top bit of byte 0.
    assert_eq!(vectors::BITSTRING_3, &[0x00, 0x03, 0b1010_0000]);
    assert_eq!(
        vectors::BITSTRING_9,
        &[0x00, 0x09, 0b1000_0000, 0b1000_0000]
    );

    let decoded = OcaBitstring::decode_exact(vectors::BITSTRING_9).unwrap();
    assert_eq!(decoded.bits(), 9);
    assert_eq!(decoded.get(0), Some(true));
    assert_eq!(decoded.get(7), Some(false));
    assert_eq!(decoded.get(8), Some(true));
    assert_eq!(decoded.get(9), None);
    assert_eq!(bitstring_bytes(9), 2);
}

#[test]
fn bitset16_matches_aes70js() {
    assert_codec(vectors::BITSET16, OcaBitSet16::new(0x8001));
}

// ------------------------------------------------------------------------ sequences

#[test]
fn lists_match_aes70js() {
    let empty: [u16; 0] = [];
    assert_encodes(vectors::LIST_U16_EMPTY, &OcaList::new(&empty));
    assert_eq!(vectors::LIST_U16_EMPTY, &[0x00, 0x00]);

    assert_encodes(vectors::LIST_U16_3, &OcaList::new(&[1u16, 2, 3]));
    assert_encodes(vectors::LIST32_U16_3, &OcaList32::new(&[1u16, 2, 3]));

    let large: Vec<u32> = (0..300).collect();
    assert_encodes(vectors::LIST_U32_LARGE, &OcaList::new(&large));

    let strings = [OcaString("a"), OcaString("Ünïcödé"), OcaString("")];
    assert_encodes(vectors::LIST_STRING, &OcaList::new(&strings));
}

#[test]
fn lists_decode_lazily() {
    let decoded: OcaListRef<'_, u16> = OcaListRef::decode_exact(vectors::LIST_U16_3).unwrap();
    assert_eq!(decoded.len(), 3);
    assert_eq!(decoded.to_vec().unwrap(), vec![1u16, 2, 3]);

    let decoded: OcaList32Ref<'_, u16> = OcaList32Ref::decode_exact(vectors::LIST32_U16_3).unwrap();
    assert_eq!(decoded.to_vec().unwrap(), vec![1u16, 2, 3]);

    let large: OcaListRef<'_, u32> = OcaListRef::decode_exact(vectors::LIST_U32_LARGE).unwrap();
    assert_eq!(large.len(), 300);
    assert_eq!(large.to_vec().unwrap(), (0..300).collect::<Vec<u32>>());

    // Variable-length elements: the decoder must walk them, not multiply.
    let strings: OcaListRef<'_, OcaString<'_>> =
        OcaListRef::decode_exact(vectors::LIST_STRING).unwrap();
    let values: Vec<&str> = strings.iter().map(|s| s.unwrap().as_str()).collect();
    assert_eq!(values, ["a", "Ünïcödé", ""]);

    // A decoded list re-encodes byte-identically.
    assert_encodes(vectors::LIST_STRING, &strings);
}

#[test]
fn nested_lists_match_aes70js() {
    let a = [1u16];
    let b: [u16; 0] = [];
    let c = [2u16, 3];
    let nested = [
        OcaList::new(&a[..]),
        OcaList::new(&b[..]),
        OcaList::new(&c[..]),
    ];
    assert_encodes(vectors::LIST_NESTED, &OcaList::new(&nested));

    let decoded: OcaListRef<'_, OcaListRef<'_, u16>> =
        OcaListRef::decode_exact(vectors::LIST_NESTED).unwrap();
    let inner: Vec<Vec<u16>> = decoded
        .iter()
        .map(|l| l.unwrap().to_vec().unwrap())
        .collect();
    assert_eq!(inner, vec![vec![1u16], vec![], vec![2, 3]]);
}

#[test]
fn maps_match_aes70js() {
    let pairs = [(1u16, 10u32), (2u16, 20u32)];
    assert_encodes(vectors::MAP_U16_U32, &OcaMap::new(&pairs));
    let empty: [(u16, u32); 0] = [];
    assert_encodes(vectors::MAP_EMPTY, &OcaMap::new(&empty));

    let string_keys = [(OcaString("a"), 1u16), (OcaString("Ü"), 2u16)];
    assert_encodes(vectors::MAP_STRING_KEY, &OcaMap::new(&string_keys));

    let decoded: OcaMapRef<'_, u16, u32> = OcaMapRef::decode_exact(vectors::MAP_U16_U32).unwrap();
    assert_eq!(decoded.to_vec().unwrap(), vec![(1u16, 10u32), (2, 20)]);
}

#[test]
fn multimap_is_byte_identical_to_map_and_counts_pairs() {
    // {1:{10,11}, 2:{20}} — three pairs, two distinct keys. The u16 counts pairs.
    let pairs = [(1u16, 10u32), (1u16, 11u32), (2u16, 20u32)];
    assert_encodes(vectors::MULTIMAP_U16_U32, &OcaMultiMap::new(&pairs));
    assert_eq!(
        u16::from_be_bytes([vectors::MULTIMAP_U16_U32[0], vectors::MULTIMAP_U16_U32[1]]),
        3
    );
    // Same slice through OcaMap gives the same bytes: the two types differ only in
    // semantics.
    assert_encodes(vectors::MULTIMAP_U16_U32, &OcaMap::new(&pairs));
}

#[test]
fn array1d_has_no_length_prefix() {
    // OcaArray1D is not in the vector file because AES70.js has no standalone encoder for
    // it, but its shape is pinned by the notification payloads: the property-changed data
    // block is exactly `PropertyID | value | ChangeType` with no prefix.
    let items = [1u16, 2, 3];
    let mut buf = [0u8; 16];
    let bytes = OcaArray1D::new(&items).encode_to_slice(&mut buf).unwrap();
    assert_eq!(bytes, &[0, 1, 0, 2, 0, 3]);
    // Same elements as LIST_U16_3, minus the two-byte count.
    assert_eq!(bytes, &vectors::LIST_U16_3[2..]);

    let decoded: OcaArray1DRef<'_, u16> = OcaArray1DRef::decode_exact(bytes).unwrap();
    let values: Vec<u16> = decoded.iter().map(Result::unwrap).collect();
    assert_eq!(values, vec![1, 2, 3]);
}

// ------------------------------------------------------------------- identity types

#[test]
fn identity_types_match_aes70js() {
    assert_codec(vectors::METHODID_3_5, MethodId::new(3, 5));
    assert_codec(vectors::EVENTID_1_1, EventId::new(1, 1));
    assert_codec(vectors::PROPERTYID_4_1, PropertyId::new(4, 1));
    assert_codec(vectors::STRING16_OCABLOCK, ClassId::new(&[1, 3, 1]));
    assert_codec(vectors::STRING16_OCASWITCH, ClassId::new(&[1, 1, 1, 4]));

    // OcaEvent is EmitterONo ‖ OcaEventID, eight bytes.
    let mut buf = [0u8; 16];
    let mut w = SliceWriter::new(&mut buf);
    ONo::new(10_001).encode(&mut w).unwrap();
    EventId::new(1, 1).encode(&mut w).unwrap();
    assert_eq!(w.written(), vectors::EVENT_10001_1_1);
    assert_eq!(w.len(), 8);
}

#[test]
fn class_identification_is_string16_then_version() {
    let mut buf = [0u8; 64];
    let mut w = SliceWriter::new(&mut buf);
    ClassId::new(&[1, 3, 1]).encode(&mut w).unwrap();
    ClassVersion::new(3).encode(&mut w).unwrap();
    assert_eq!(w.written(), vectors::CLASSIDENTIFICATION_OCABLOCK);

    let mut buf = [0u8; 64];
    let mut w = SliceWriter::new(&mut buf);
    ONo::new(4096).encode(&mut w).unwrap();
    ClassId::new(&[1, 1, 1, 4]).encode(&mut w).unwrap();
    ClassVersion::new(2).encode(&mut w).unwrap();
    assert_eq!(w.written(), vectors::OBJECTIDENTIFICATION_4096);
}

#[test]
fn synthetic_counter_matches_aes70js() {
    let mut buf = [0u8; 64];
    let mut w = SliceWriter::new(&mut buf);
    11u16.encode(&mut w).unwrap();
    257u64.encode(&mut w).unwrap();
    23u64.encode(&mut w).unwrap();
    OcaString("Retries").encode(&mut w).unwrap();
    let notifiers: [u32; 0] = [];
    OcaList::new(&notifiers).encode(&mut w).unwrap();
    assert_eq!(w.written(), vectors::OCACOUNTER_RETRIES);
    assert_eq!(w.len(), 29);
}

#[test]
fn property_changed_event_data_has_no_length_prefix() {
    let mut buf = [0u8; 32];
    let mut w = SliceWriter::new(&mut buf);
    PropertyId::new(4, 1).encode(&mut w).unwrap();
    (-6.0f32).encode(&mut w).unwrap();
    1u8.encode(&mut w).unwrap();
    assert_eq!(w.written(), vectors::PROPERTYCHANGED_GAIN);
    assert_eq!(w.len(), 9);
}

// ----------------------------------------------------------------------- keep-alive

/// The vector named in the task brief, verified independently and reproduced by AES70.js.
#[test]
fn keepalive_1s_golden_vector() {
    const EXPECTED: [u8; 12] = [
        0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b, 0x04, 0x00, 0x01, 0x00, 0x01,
    ];
    assert_eq!(vectors::PDU_KEEPALIVE_1S, &EXPECTED);

    let ka = Ocp1KeepAlive::from_millis(1000);
    let mut buf = [0u8; 32];
    assert_eq!(
        PduRef::single(&ka).encode_to_slice(&mut buf).unwrap(),
        &EXPECTED
    );

    let pdu = Pdu::decode(&mut Reader::new(&EXPECTED)).unwrap();
    assert_eq!(pdu.message_type(), MessageType::KeepAlive);
    assert_eq!(pdu.header().pdu_size, 11);
    assert_eq!(pdu.wire_len(), 12);
    match pdu.messages().next().unwrap().unwrap() {
        Message::KeepAlive(Ocp1KeepAlive::Seconds(1)) => {}
        other => panic!("expected Seconds(1), got {other:?}"),
    }
}

#[test]
fn keepalive_forms_match_aes70js() {
    for (bytes, ms) in [
        (vectors::PDU_KEEPALIVE_1S, 1000u32),
        (vectors::PDU_KEEPALIVE_1500MS, 1500),
        (vectors::PDU_KEEPALIVE_0, 0),
        (vectors::PDU_KEEPALIVE_60S, 60_000),
    ] {
        let ka = Ocp1KeepAlive::from_millis(ms);
        let mut buf = [0u8; 32];
        assert_eq!(
            PduRef::single(&ka).encode_to_slice(&mut buf).unwrap(),
            bytes,
            "keep-alive of {ms} ms"
        );
        let pdu = Pdu::decode(&mut Reader::new(bytes)).unwrap();
        match pdu.messages().next().unwrap().unwrap() {
            Message::KeepAlive(decoded) => assert_eq!(decoded.as_millis(), ms),
            other => panic!("expected keep-alive, got {other:?}"),
        }
    }
    // The width is the only discriminator: 2 bytes of payload = seconds, 4 = milliseconds.
    assert_eq!(vectors::PDU_KEEPALIVE_1S.len(), 12);
    assert_eq!(vectors::PDU_KEEPALIVE_1500MS.len(), 14);
}

// -------------------------------------------------------------------------- commands

#[test]
fn commands_match_aes70js() {
    let cmd = Ocp1Command::new(
        false,
        Handle::new(0),
        ONo::new(100),
        MethodId::new(3, 5),
        Ocp1Parameters::EMPTY,
    );
    assert_encodes(vectors::PDU_CMD_NO_PARAMS, &PduRef::single(&cmd));

    let rrq = Ocp1Command::new(
        true,
        Handle::new(1),
        ONo::new(100),
        MethodId::new(3, 5),
        Ocp1Parameters::EMPTY,
    );
    assert_encodes(vectors::PDU_CMDRRQ_NO_PARAMS, &PduRef::single(&rrq));

    // A minimal command is 17 bytes; a minimal PDU carrying one is 27 on the wire.
    assert_eq!(vectors::PDU_CMD_NO_PARAMS.len(), 27);
}

#[test]
fn command_with_mixed_parameter_types_matches_aes70js() {
    let mut params = [0u8; 64];
    let mut w = SliceWriter::new(&mut params);
    (-6.0f32).encode(&mut w).unwrap();
    OcaString("Ünïcödé").encode(&mut w).unwrap();
    7u16.encode(&mut w).unwrap();
    true.encode(&mut w).unwrap();
    let len = w.len();

    let cmd = Ocp1Command::new(
        true,
        Handle::new(0x2a),
        ONo::new(4096),
        MethodId::new(4, 2),
        Ocp1Parameters::new(4, &params[..len]).unwrap(),
    );
    assert_encodes(vectors::PDU_CMDRRQ_MIXED_PARAMS, &PduRef::single(&cmd));

    // Decode it back and read the parameters out in order.
    let pdu = Pdu::decode(&mut Reader::new(vectors::PDU_CMDRRQ_MIXED_PARAMS)).unwrap();
    assert_eq!(pdu.message_type(), MessageType::CommandRrq);
    let Message::Command(decoded) = pdu.messages().next().unwrap().unwrap() else {
        panic!("expected a command");
    };
    assert!(decoded.response_required);
    assert_eq!(decoded.handle, Handle::new(0x2a));
    assert_eq!(decoded.target, ONo::new(4096));
    assert_eq!(decoded.method, MethodId::new(4, 2));
    assert_eq!(decoded.parameters.count(), 4);

    let mut r = decoded.parameters.reader();
    assert_eq!(f32::decode(&mut r).unwrap(), -6.0);
    assert_eq!(OcaString::decode(&mut r).unwrap().as_str(), "Ünïcödé");
    assert_eq!(u16::decode(&mut r).unwrap(), 7);
    assert!(bool::decode(&mut r).unwrap());
    assert!(r.is_empty());
}

#[test]
fn add_subscription2_command_matches_aes70js() {
    let mut params = [0u8; 32];
    let mut w = SliceWriter::new(&mut params);
    ONo::new(100).encode(&mut w).unwrap();
    ONo::new(100).encode(&mut w).unwrap();
    EventId::new(1, 1).encode(&mut w).unwrap();
    1u8.encode(&mut w).unwrap();
    let len = w.len();

    let cmd = Ocp1Command::new(
        true,
        Handle::new(3),
        ONo::new(4),
        MethodId::new(3, 8),
        Ocp1Parameters::new(3, &params[..len]).unwrap(),
    );
    assert_encodes(vectors::PDU_CMDRRQ_LIST_PARAM, &PduRef::single(&cmd));
}

#[test]
fn batched_commands_match_aes70js() {
    let batch = [
        Ocp1Command::new(
            true,
            Handle::new(0),
            ONo::new(4),
            MethodId::new(3, 8),
            Ocp1Parameters::EMPTY,
        ),
        Ocp1Command::new(
            true,
            Handle::new(1),
            ONo::new(100),
            MethodId::new(3, 5),
            Ocp1Parameters::EMPTY,
        ),
    ];
    assert_encodes(vectors::PDU_CMD_BATCH_2, &PduRef::new(&batch));

    let pdu = Pdu::decode(&mut Reader::new(vectors::PDU_CMD_BATCH_2)).unwrap();
    assert_eq!(pdu.message_count(), 2);
    assert_eq!(pdu.messages().count(), 2);
}

/// The largest batch seen on the wire from AES70 Explorer.
#[test]
fn twenty_one_batched_commands_match_aes70js() {
    let batch: Vec<Ocp1Command<'_>> = (0..21)
        .map(|i| {
            Ocp1Command::new(
                true,
                Handle::new(25 + i),
                ONo::new(1),
                MethodId::new(3, (i + 1) as u16),
                Ocp1Parameters::EMPTY,
            )
        })
        .collect();
    assert_encodes(vectors::PDU_CMD_BATCH_21, &PduRef::new(&batch));

    let pdu = Pdu::decode(&mut Reader::new(vectors::PDU_CMD_BATCH_21)).unwrap();
    assert_eq!(pdu.message_count(), 21);
    let handles: Vec<u32> = pdu
        .messages()
        .map(|m| match m.unwrap() {
            Message::Command(c) => c.handle.get(),
            other => panic!("expected command, got {other:?}"),
        })
        .collect();
    assert_eq!(handles, (25..46).collect::<Vec<u32>>());
}

// ------------------------------------------------------------------------- responses

#[test]
fn every_status_code_matches_aes70js() {
    let table: [(&[u8], OcaStatus); 18] = [
        (vectors::PDU_RSP_OK, OcaStatus::Ok),
        (
            vectors::PDU_RSP_PROTOCOLVERSIONERROR,
            OcaStatus::ProtocolVersionError,
        ),
        (vectors::PDU_RSP_DEVICEERROR, OcaStatus::DeviceError),
        (vectors::PDU_RSP_LOCKED, OcaStatus::Locked),
        (vectors::PDU_RSP_BADFORMAT, OcaStatus::BadFormat),
        (vectors::PDU_RSP_BADONO, OcaStatus::BadONo),
        (vectors::PDU_RSP_PARAMETERERROR, OcaStatus::ParameterError),
        (
            vectors::PDU_RSP_PARAMETEROUTOFRANGE,
            OcaStatus::ParameterOutOfRange,
        ),
        (vectors::PDU_RSP_NOTIMPLEMENTED, OcaStatus::NotImplemented),
        (vectors::PDU_RSP_INVALIDREQUEST, OcaStatus::InvalidRequest),
        (
            vectors::PDU_RSP_PROCESSINGFAILED,
            OcaStatus::ProcessingFailed,
        ),
        (vectors::PDU_RSP_BADMETHOD, OcaStatus::BadMethod),
        (
            vectors::PDU_RSP_PARTIALLYSUCCEEDED,
            OcaStatus::PartiallySucceeded,
        ),
        (vectors::PDU_RSP_TIMEOUT, OcaStatus::Timeout),
        (vectors::PDU_RSP_BUFFEROVERFLOW, OcaStatus::BufferOverflow),
        (
            vectors::PDU_RSP_PERMISSIONDENIED,
            OcaStatus::PermissionDenied,
        ),
        (vectors::PDU_RSP_OUTOFMEMORY, OcaStatus::OutOfMemory),
        (vectors::PDU_RSP_BUSY, OcaStatus::Busy),
    ];
    for (bytes, status) in table {
        let rsp = Ocp1Response::status_only(Handle::new(7), status);
        assert_encodes(bytes, &PduRef::single(&rsp));
        let pdu = Pdu::decode(&mut Reader::new(bytes)).unwrap();
        match pdu.messages().next().unwrap().unwrap() {
            Message::Response(decoded) => {
                assert_eq!(decoded.status, status);
                assert_eq!(decoded.handle, Handle::new(7));
                assert_eq!(decoded.parameters.count(), 0);
            }
            other => panic!("expected response, got {other:?}"),
        }
        // The status byte sits at offset 18: 10 header + 4 size + 4 handle.
        assert_eq!(bytes[18], status.as_u8());
    }
    // AES70.js defines statuses beyond the 0..=14 table quoted in the AES70-3 extract.
    assert_eq!(OcaStatus::Busy.as_u8(), 17);
}

#[test]
fn responses_with_parameters_match_aes70js() {
    let mut params = [0u8; 64];

    let len = OcaString("Gain")
        .encode_to_slice(&mut params)
        .unwrap()
        .len();
    let rsp = Ocp1Response::new(
        Handle::new(2),
        OcaStatus::Ok,
        Ocp1Parameters::new(1, &params[..len]).unwrap(),
    );
    assert_encodes(vectors::PDU_RSP_STRING_PARAM, &PduRef::single(&rsp));

    let mut unicode = [0u8; 64];
    let len = OcaString("Ünïcödé")
        .encode_to_slice(&mut unicode)
        .unwrap()
        .len();
    let rsp = Ocp1Response::new(
        Handle::new(2),
        OcaStatus::Ok,
        Ocp1Parameters::new(1, &unicode[..len]).unwrap(),
    );
    assert_encodes(vectors::PDU_RSP_UNICODE_ROLE, &PduRef::single(&rsp));

    let mut floats = [0u8; 32];
    let mut w = SliceWriter::new(&mut floats);
    (-6.0f32).encode(&mut w).unwrap();
    (-100.0f32).encode(&mut w).unwrap();
    12.0f32.encode(&mut w).unwrap();
    let len = w.len();
    let rsp = Ocp1Response::new(
        Handle::new(4),
        OcaStatus::Ok,
        Ocp1Parameters::new(3, &floats[..len]).unwrap(),
    );
    assert_encodes(vectors::PDU_RSP_THREE_FLOATS, &PduRef::single(&rsp));
}

#[test]
fn get_action_objects_response_matches_aes70js() {
    // OcaList<OcaObjectIdentification>, each entry ONo ‖ ClassID(String16) ‖ Version.
    let mut params = [0u8; 128];
    let mut w = SliceWriter::new(&mut params);
    w.write_u16(2).unwrap();
    ONo::new(4096).encode(&mut w).unwrap();
    ClassId::new(&[1, 1, 1, 4]).encode(&mut w).unwrap();
    ClassVersion::new(2).encode(&mut w).unwrap();
    ONo::new(4097).encode(&mut w).unwrap();
    ClassId::new(&[1, 1, 1, 5]).encode(&mut w).unwrap();
    ClassVersion::new(2).encode(&mut w).unwrap();
    let len = w.len();

    let rsp = Ocp1Response::new(
        Handle::new(1),
        OcaStatus::Ok,
        Ocp1Parameters::new(1, &params[..len]).unwrap(),
    );
    assert_encodes(vectors::PDU_RSP_OBJECT_LIST, &PduRef::single(&rsp));
}

#[test]
fn empty_list_response_matches_aes70js() {
    let params = [0u8, 0u8];
    let rsp = Ocp1Response::new(
        Handle::new(1),
        OcaStatus::Ok,
        Ocp1Parameters::new(1, &params).unwrap(),
    );
    assert_encodes(vectors::PDU_RSP_EMPTY_LIST, &PduRef::single(&rsp));
}

#[test]
fn batched_responses_match_aes70js() {
    let batch = [
        Ocp1Response::status_only(Handle::new(0), OcaStatus::Ok),
        Ocp1Response::status_only(Handle::new(1), OcaStatus::BadONo),
        Ocp1Response::status_only(Handle::new(2), OcaStatus::NotImplemented),
    ];
    assert_encodes(vectors::PDU_RSP_BATCH_3, &PduRef::new(&batch));
}

// --------------------------------------------------------------------- notifications

#[test]
fn property_changed_notification_matches_aes70js() {
    let mut data = [0u8; 32];
    let mut w = SliceWriter::new(&mut data);
    PropertyId::new(4, 1).encode(&mut w).unwrap();
    (-6.0f32).encode(&mut w).unwrap();
    1u8.encode(&mut w).unwrap();
    let len = w.len();

    let ntf = Ocp1Notification2::event(ONo::new(4096), EventId::new(1, 1), &data[..len]);
    assert_encodes(vectors::PDU_NTF2_PROPERTYCHANGED, &PduRef::single(&ntf));

    let pdu = Pdu::decode(&mut Reader::new(vectors::PDU_NTF2_PROPERTYCHANGED)).unwrap();
    let Message::Notification2(decoded) = pdu.messages().next().unwrap().unwrap() else {
        panic!("expected a notification");
    };
    assert_eq!(decoded.emitter, ONo::new(4096));
    assert_eq!(decoded.event, EventId::new(1, 1));
    assert_eq!(decoded.kind, Notification2Type::Event);
    let mut r = Reader::new(decoded.data);
    assert_eq!(PropertyId::decode(&mut r).unwrap(), PropertyId::new(4, 1));
    assert_eq!(f32::decode(&mut r).unwrap(), -6.0);
    assert_eq!(u8::decode(&mut r).unwrap(), 1);
    assert!(r.is_empty());
}

#[test]
fn notification_with_string_payload_matches_aes70js() {
    let mut data = [0u8; 32];
    let mut w = SliceWriter::new(&mut data);
    PropertyId::new(1, 5).encode(&mut w).unwrap();
    OcaString("Ünïcödé").encode(&mut w).unwrap();
    1u8.encode(&mut w).unwrap();
    let len = w.len();

    let ntf = Ocp1Notification2::event(ONo::new(4096), EventId::new(1, 1), &data[..len]);
    assert_encodes(vectors::PDU_NTF2_STRING_PROPERTY, &PduRef::single(&ntf));
}

#[test]
fn notification_without_data_matches_aes70js() {
    let ntf = Ocp1Notification2::event(ONo::new(100), EventId::new(3, 1), &[]);
    assert_encodes(vectors::PDU_NTF2_NO_DATA, &PduRef::single(&ntf));
    assert_eq!(ntf.notification_size(), 13);
    assert_eq!(vectors::PDU_NTF2_NO_DATA.len(), 23);
}

#[test]
fn exception_notification_matches_aes70js() {
    let mut data = [0u8; 32];
    let exception = Ocp1Notification2ExceptionData {
        exception_type: Notification2ExceptionType::CancelledByDevice,
        try_again: true,
        data: &[0xaa],
    };
    let len = exception.encode_to_slice(&mut data).unwrap().len();

    let ntf = Ocp1Notification2::exception(ONo::new(4096), EventId::new(1, 1), &data[..len]);
    assert_encodes(vectors::PDU_NTF2_EXCEPTION, &PduRef::single(&ntf));

    let pdu = Pdu::decode(&mut Reader::new(vectors::PDU_NTF2_EXCEPTION)).unwrap();
    let Message::Notification2(decoded) = pdu.messages().next().unwrap().unwrap() else {
        panic!("expected a notification");
    };
    assert_eq!(decoded.kind, Notification2Type::Exception);
    assert_eq!(
        Ocp1Notification2ExceptionData::decode_exact(decoded.data).unwrap(),
        exception
    );
}

#[test]
fn batched_notifications_match_aes70js() {
    let mut data = [0u8; 32];
    let mut w = SliceWriter::new(&mut data);
    PropertyId::new(4, 1).encode(&mut w).unwrap();
    (-6.0f32).encode(&mut w).unwrap();
    1u8.encode(&mut w).unwrap();
    let len = w.len();
    let batch = [
        Ocp1Notification2::event(ONo::new(4096), EventId::new(1, 1), &data[..len]),
        Ocp1Notification2::event(ONo::new(4097), EventId::new(1, 1), &data[..len]),
    ];
    assert_encodes(vectors::PDU_NTF2_BATCH_2, &PduRef::new(&batch));
}

#[test]
#[allow(deprecated)]
fn deprecated_ev1_notification_matches_aes70js() {
    use oca_codec::Ocp1Notification1;

    let mut data = [0u8; 32];
    let mut w = SliceWriter::new(&mut data);
    PropertyId::new(4, 1).encode(&mut w).unwrap();
    (-6.0f32).encode(&mut w).unwrap();
    1u8.encode(&mut w).unwrap();
    let len = w.len();

    let ntf = Ocp1Notification1 {
        target: ONo::new(5000),
        method: MethodId::new(1, 1),
        parameter_count: 2,
        context: &[0xc0, 0xff, 0xee],
        emitter: ONo::new(4096),
        event: EventId::new(1, 1),
        parameters: &data[..len],
    };
    assert_encodes(vectors::PDU_NTF1_DEPRECATED, &PduRef::single(&ntf));

    let pdu = Pdu::decode(&mut Reader::new(vectors::PDU_NTF1_DEPRECATED)).unwrap();
    assert_eq!(pdu.message_type(), MessageType::Notification1);
    match pdu.messages().next().unwrap().unwrap() {
        Message::Notification1(decoded) => assert_eq!(decoded, ntf),
        other => panic!("expected an EV1 notification, got {other:?}"),
    }
}

// ------------------------------------------------------------------- whole-table pass

/// Every PDU vector decodes, re-encodes to the identical bytes, and reports the wire
/// length its header claims.
#[test]
fn every_pdu_vector_round_trips() {
    for (name, bytes) in vectors::ALL_PDUS {
        let pdu = Pdu::decode(&mut Reader::new(bytes)).unwrap_or_else(|e| {
            panic!("{name}: decode failed: {e}");
        });
        assert_eq!(pdu.wire_len(), bytes.len(), "{name}: wire length");
        assert_eq!(
            usize::try_from(pdu.header().pdu_size).unwrap(),
            bytes.len() - 1,
            "{name}: PduSize must exclude the sync byte"
        );
        assert_eq!(
            pdu.messages().count(),
            usize::from(pdu.message_count()),
            "{name}: message count"
        );

        // Re-encode from the decoded messages.
        let messages: Vec<Message<'_>> = pdu
            .messages()
            .map(|m| m.unwrap_or_else(|e| panic!("{name}: {e}")))
            .collect();
        let out = PduRef::with_protocol_version(pdu.header().protocol_version, &messages)
            .encode_to_vec()
            .unwrap_or_else(|e| panic!("{name}: re-encode failed: {e}"));
        assert_eq!(out.as_slice(), *bytes, "{name}: re-encode mismatch");
    }
    assert!(vectors::ALL_PDUS.len() >= 30);
}

#[test]
fn every_vector_is_nonempty_and_named() {
    assert!(vectors::ALL.len() >= 80, "expected a substantial corpus");
    for (name, bytes) in vectors::ALL {
        assert!(!bytes.is_empty(), "{name} is empty");
    }
}
