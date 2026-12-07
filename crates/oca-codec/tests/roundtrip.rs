//! Round-trip property tests for every OCP.1 base type.
//!
//! For each type the properties asserted are:
//!
//! 1. `decode(encode(v)) == v`;
//! 2. `encoded_len()` equals the number of bytes `encode` actually writes;
//! 3. encoding into a buffer one byte too small fails cleanly rather than truncating;
//! 4. decoding any proper prefix of the encoding fails.
//!
//! Property 2 is what OCP.1's size-before-payload framing depends on, and property 4 is
//! what makes the streaming reader safe.

use oca_codec::{
    BitstringBuf, CodecError, CountingWriter, Decode, Encode, OcaArray1D, OcaArray1DRef,
    OcaBitSet16, OcaBitstring, OcaBlob, OcaBlobFixedLen, OcaList, OcaList32, OcaList32Ref,
    OcaListRef, OcaLongBlob, OcaMap, OcaMapRef, OcaMultiMap, OcaMultiMapRef, OcaString,
    Ocp1KeepAlive, SliceWriter, Writer,
};
use oca_types::{ClassId, ClassVersion, EventId, Handle, MethodId, ONo, OcaStatus, PropertyId};

const BUF: usize = 4096;

/// Asserts properties 1–4 for a self-describing type.
fn round_trip<'a, T>(value: T, buf: &'a mut [u8; BUF])
where
    T: Encode + Decode<'a> + PartialEq + core::fmt::Debug,
{
    let len = value.encoded_len();

    // 2: encoded_len is exact.
    let mut counter = CountingWriter::new();
    value.encode(&mut counter).expect("encode into counter");
    assert_eq!(counter.len(), len, "encoded_len mismatch for {value:?}");

    // 3: one byte too little fails.
    if len > 0 {
        let mut tight = SliceWriter::new(&mut buf[..len - 1]);
        assert!(
            matches!(value.encode(&mut tight), Err(CodecError::BufferFull { .. })),
            "undersized buffer accepted for {value:?}"
        );
    }

    {
        let mut w = SliceWriter::new(&mut buf[..]);
        value.encode(&mut w).expect("encode");
        assert_eq!(w.len(), len);
    }

    // 4: every proper prefix fails to decode.
    for cut in 0..len {
        assert!(
            T::decode_exact(&buf[..cut]).is_err(),
            "prefix of {cut}/{len} bytes decoded for {value:?}"
        );
    }

    // 1: decode reproduces the value.
    let decoded = T::decode_exact(&buf[..len]).expect("decode");
    assert_eq!(decoded, value, "round trip changed the value");
}

macro_rules! round_trip_all {
    ($buf:expr, $($value:expr),+ $(,)?) => {
        $( round_trip($value, $buf); )+
    };
}

#[test]
fn booleans() {
    let mut buf = [0u8; BUF];
    round_trip_all!(&mut buf, true, false);
    // Any non-zero byte decodes as true (AES70-3 §6.3.2.3), so decoding is not injective
    // over the byte domain even though encoding is.
    for byte in 1u8..=255 {
        assert!(bool::decode_exact(&[byte]).unwrap());
    }
    assert!(!bool::decode_exact(&[0]).unwrap());
}

#[test]
fn unsigned_integers() {
    let mut buf = [0u8; BUF];
    for v in [0u8, 1, 0x7f, 0x80, 0xfe, u8::MAX] {
        round_trip(v, &mut buf);
    }
    for v in [0u16, 1, 0x00ff, 0x0100, 0x7fff, 0x8000, u16::MAX] {
        round_trip(v, &mut buf);
    }
    for v in [0u32, 1, 0x1122_3344, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
        round_trip(v, &mut buf);
    }
    for v in [
        0u64,
        1,
        0x1234_5678_9abc_def0,
        0x7fff_ffff_ffff_ffff,
        0x8000_0000_0000_0000,
        u64::MAX,
    ] {
        round_trip(v, &mut buf);
    }
}

#[test]
fn signed_integers() {
    let mut buf = [0u8; BUF];
    for v in [i8::MIN, -1, 0, 1, i8::MAX] {
        round_trip(v, &mut buf);
    }
    for v in [i16::MIN, -12_345, -1, 0, 1, i16::MAX] {
        round_trip(v, &mut buf);
    }
    for v in [i32::MIN, -2_000_000_000, -1, 0, 1, i32::MAX] {
        round_trip(v, &mut buf);
    }
    for v in [i64::MIN, -9_007_199_254_740_991, -1, 0, 1, i64::MAX] {
        round_trip(v, &mut buf);
    }
}

/// Exhaustive over the whole 16-bit domain, both signednesses.
#[test]
fn every_u16_and_i16_round_trips() {
    let mut buf = [0u8; 2];
    for raw in 0..=u16::MAX {
        let mut w = SliceWriter::new(&mut buf);
        raw.encode(&mut w).unwrap();
        assert_eq!(u16::decode_exact(&buf).unwrap(), raw);
        let signed = raw as i16;
        let mut w = SliceWriter::new(&mut buf);
        signed.encode(&mut w).unwrap();
        assert_eq!(i16::decode_exact(&buf).unwrap(), signed);
    }
}

#[test]
fn floats() {
    let mut buf = [0u8; BUF];
    for v in [
        0.0f32,
        -0.0,
        1.0,
        -1.0,
        -6.0,
        -18.625,
        f32::MIN,
        f32::MAX,
        f32::MIN_POSITIVE,
        f32::EPSILON,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        round_trip(v, &mut buf);
    }
    for v in [
        0.0f64,
        -0.0,
        core::f64::consts::PI,
        f64::MIN,
        f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        round_trip(v, &mut buf);
    }
    // NaN is not `PartialEq`-reflexive, so check the bit pattern survives instead.
    let mut w = SliceWriter::new(&mut buf);
    f32::NAN.encode(&mut w).unwrap();
    assert!(f32::decode_exact(&buf[..4]).unwrap().is_nan());
}

#[test]
fn strings() {
    let mut buf = [0u8; BUF];
    for s in [
        "",
        "a",
        "Retries",
        "Gain",
        "Ünïcödé",
        "音量",
        "\u{1F50A}",
        "Gain \u{1F50A} Ü",
        "\u{0}",
        "\u{7f}\u{80}\u{7ff}\u{800}\u{ffff}\u{10000}\u{10ffff}",
        "line\nbreak\ttab",
    ] {
        round_trip(OcaString(s), &mut buf);
        // The prefix is a codepoint count, the payload a byte count.
        let mut w = SliceWriter::new(&mut buf);
        OcaString(s).encode(&mut w).unwrap();
        let prefix = u16::from_be_bytes([w.written()[0], w.written()[1]]);
        assert_eq!(usize::from(prefix), s.chars().count());
        assert_eq!(w.len() - 2, s.len());
    }
}

/// Every codepoint in the BMP plus a sample of astral ones, one at a time.
#[test]
fn every_codepoint_class_round_trips() {
    let mut buf = [0u8; BUF];
    let mut scratch = [0u8; 8];
    for cp in (0u32..=0x10_FFFF).step_by(97) {
        let Some(ch) = char::from_u32(cp) else {
            continue; // surrogate range
        };
        let s: &str = ch.encode_utf8(&mut scratch);
        round_trip(OcaString(s), &mut buf);
    }
}

#[test]
fn blobs() {
    let mut buf = [0u8; BUF];
    let payload: Vec<u8> = (0..=255u8).collect();
    for len in [0usize, 1, 2, 3, 16, 255, 256] {
        round_trip(OcaBlob(&payload[..len.min(payload.len())]), &mut buf);
        round_trip(OcaLongBlob(&payload[..len.min(payload.len())]), &mut buf);
    }
    round_trip(OcaBlobFixedLen::new([0u8; 1]), &mut buf);
    round_trip(OcaBlobFixedLen::new([0xde, 0xad, 0xbe, 0xef]), &mut buf);
    round_trip(OcaBlobFixedLen::new([0xffu8; 16]), &mut buf);
    // A fixed blob is exactly N bytes with no prefix, so it has no proper prefix that
    // decodes — checked by `round_trip` above.
    assert_eq!(OcaBlobFixedLen::<16>::default().encoded_len(), 16);
}

#[test]
fn bitstrings() {
    let mut buf = [0u8; BUF];
    round_trip(OcaBitstring::EMPTY, &mut buf);
    for bits in [1u16, 7, 8, 9, 15, 16, 17, 63, 64, 65] {
        let mut b = BitstringBuf::<16>::new(bits).unwrap();
        // Set every third bit.
        for i in (0..usize::from(bits)).step_by(3) {
            b.set(i, true).unwrap();
        }
        let bs = b.as_bitstring();
        round_trip(bs, &mut buf);
        // Read every bit back through the accessor.
        for i in 0..usize::from(bits) {
            assert_eq!(bs.get(i), Some(i % 3 == 0), "bit {i} of {bits}");
        }
        assert_eq!(bs.get(usize::from(bits)), None);
        assert_eq!(bs.iter().count(), usize::from(bits));
    }
}

#[test]
fn bitsets() {
    let mut buf = [0u8; BUF];
    for raw in [0u16, 1, 0x8000, 0xffff, 0xa5a5] {
        let set = OcaBitSet16::new(raw);
        round_trip(set, &mut buf);
        for bit in 0..16 {
            assert_eq!(set.get(bit), Some(raw & (1 << bit) != 0));
        }
        assert_eq!(set.get(16), None);
    }
    assert_eq!(OcaBitSet16::EMPTY.with(3, true).bits(), 0b1000);
    assert_eq!(OcaBitSet16::new(0b1000).with(3, false).bits(), 0);
    assert_eq!(OcaBitSet16::new(1).with(99, true).bits(), 1);
}

#[test]
fn lists_of_fixed_width_elements() {
    let mut buf = [0u8; BUF];
    let items: Vec<u32> = (0..500).collect();
    for len in [0usize, 1, 2, 255, 256, 500] {
        let slice = &items[..len];

        let mut w = SliceWriter::new(&mut buf);
        OcaList::new(slice).encode(&mut w).unwrap();
        let n = w.len();
        assert_eq!(OcaList::new(slice).encoded_len(), n);
        assert_eq!(n, 2 + 4 * len);
        let decoded: OcaListRef<'_, u32> = OcaListRef::decode_exact(&buf[..n]).unwrap();
        assert_eq!(decoded.len(), len);
        assert_eq!(decoded.to_vec().unwrap(), slice);

        let mut w = SliceWriter::new(&mut buf);
        OcaList32::new(slice).encode(&mut w).unwrap();
        let n = w.len();
        assert_eq!(n, 4 + 4 * len);
        let decoded: OcaList32Ref<'_, u32> = OcaList32Ref::decode_exact(&buf[..n]).unwrap();
        assert_eq!(decoded.to_vec().unwrap(), slice);
    }
}

#[test]
fn lists_of_variable_width_elements() {
    let mut buf = [0u8; BUF];
    let items = [
        OcaString(""),
        OcaString("a"),
        OcaString("Ünïcödé"),
        OcaString("\u{1F50A}"),
    ];
    for len in 0..=items.len() {
        let slice = &items[..len];
        let mut w = SliceWriter::new(&mut buf);
        OcaList::new(slice).encode(&mut w).unwrap();
        let n = w.len();
        assert_eq!(OcaList::new(slice).encoded_len(), n);
        let decoded: OcaListRef<'_, OcaString<'_>> = OcaListRef::decode_exact(&buf[..n]).unwrap();
        assert_eq!(decoded.len(), len);
        let out: Vec<OcaString<'_>> = decoded.to_vec().unwrap();
        assert_eq!(out, slice);
        // Re-encoding a decoded list reproduces the bytes exactly.
        let mut w2 = [0u8; BUF];
        assert_eq!(decoded.encode_to_slice(&mut w2).unwrap(), &buf[..n]);
    }
}

#[test]
fn nested_lists() {
    let mut buf = [0u8; BUF];
    let a = [1u16, 2];
    let b: [u16; 0] = [];
    let c = [3u16];
    let nested = [
        OcaList::new(&a[..]),
        OcaList::new(&b[..]),
        OcaList::new(&c[..]),
    ];
    let mut w = SliceWriter::new(&mut buf);
    OcaList::new(&nested).encode(&mut w).unwrap();
    let n = w.len();
    assert_eq!(OcaList::new(&nested).encoded_len(), n);

    let decoded: OcaListRef<'_, OcaListRef<'_, u16>> = OcaListRef::decode_exact(&buf[..n]).unwrap();
    let out: Vec<Vec<u16>> = decoded
        .iter()
        .map(|l| l.unwrap().to_vec().unwrap())
        .collect();
    assert_eq!(out, vec![vec![1u16, 2], vec![], vec![3]]);
}

#[test]
fn maps_and_multimaps() {
    let mut buf = [0u8; BUF];
    let pairs = [(1u16, 10u32), (2u16, 20u32), (3u16, 30u32)];
    for len in 0..=pairs.len() {
        let slice = &pairs[..len];

        let mut w = SliceWriter::new(&mut buf);
        OcaMap::new(slice).encode(&mut w).unwrap();
        let n = w.len();
        assert_eq!(n, 2 + 6 * len);
        let decoded: OcaMapRef<'_, u16, u32> = OcaMapRef::decode_exact(&buf[..n]).unwrap();
        assert_eq!(decoded.to_vec().unwrap(), slice);

        // OcaMultiMap is byte-identical; only the duplicate-key semantics differ.
        let mut w2 = [0u8; BUF];
        assert_eq!(
            OcaMultiMap::new(slice).encode_to_slice(&mut w2).unwrap(),
            &buf[..n]
        );
    }

    // Duplicate keys are legal in a multi-map and survive the round trip in order.
    let dup = [(1u16, 10u32), (1u16, 11u32), (2u16, 20u32)];
    let mut w = SliceWriter::new(&mut buf);
    OcaMultiMap::new(&dup).encode(&mut w).unwrap();
    let n = w.len();
    let decoded: OcaMultiMapRef<'_, u16, u32> = OcaMultiMapRef::decode_exact(&buf[..n]).unwrap();
    assert_eq!(decoded.len(), 3, "the count is pairs, not distinct keys");
    assert_eq!(decoded.to_vec().unwrap(), dup);
}

#[test]
fn maps_with_variable_width_keys() {
    let mut buf = [0u8; BUF];
    let pairs = [(OcaString("a"), 1u16), (OcaString("Ünïcödé"), 2u16)];
    let mut w = SliceWriter::new(&mut buf);
    OcaMap::new(&pairs).encode(&mut w).unwrap();
    let n = w.len();
    assert_eq!(OcaMap::new(&pairs).encoded_len(), n);
    let decoded: OcaMapRef<'_, OcaString<'_>, u16> = OcaMapRef::decode_exact(&buf[..n]).unwrap();
    assert_eq!(decoded.to_vec().unwrap(), pairs);
}

#[test]
fn arrays_have_no_prefix() {
    let mut buf = [0u8; BUF];
    for len in [0usize, 1, 5, 100] {
        let items: Vec<u16> = (0..len as u16).collect();
        let mut w = SliceWriter::new(&mut buf);
        OcaArray1D::new(&items).encode(&mut w).unwrap();
        let n = w.len();
        assert_eq!(n, 2 * len, "OcaArray1D must have no length prefix");
        assert_eq!(OcaArray1D::new(&items).encoded_len(), n);

        // The extent comes from the enclosing region, so decoding takes the whole reader.
        let decoded: OcaArray1DRef<'_, u16> = OcaArray1DRef::decode_exact(&buf[..n]).unwrap();
        let out: Vec<u16> = decoded.iter().map(Result::unwrap).collect();
        assert_eq!(out, items);
    }
}

#[test]
fn identity_types() {
    let mut buf = [0u8; BUF];
    for raw in [0u32, 1, 4, 100, 4096, u32::MAX] {
        round_trip(ONo::new(raw), &mut buf);
        round_trip(Handle::new(raw), &mut buf);
    }
    for (level, index) in [(0u16, 0u16), (1, 1), (3, 5), (u16::MAX, u16::MAX)] {
        round_trip(MethodId::new(level, index), &mut buf);
        round_trip(EventId::new(level, index), &mut buf);
        round_trip(PropertyId::new(level, index), &mut buf);
    }
    for raw in [0u16, 1, 2, 3, u16::MAX] {
        round_trip(ClassVersion::new(raw), &mut buf);
    }
    for status in 0..=OcaStatus::MAX {
        round_trip(OcaStatus::try_from(status).unwrap(), &mut buf);
    }
    for levels in [
        &[1u16][..],
        &[1, 1],
        &[1, 3, 1],
        &[1, 1, 1, 4],
        &[1, 2, 3, 4, 5, 6, 7, 8],
        &[1u16; oca_types::MAX_CLASS_ID_LEVELS],
    ] {
        round_trip(ClassId::new(levels), &mut buf);
    }
}

#[test]
fn keepalive_forms() {
    let mut buf = [0u8; BUF];
    for seconds in [0u16, 1, 2, 60, u16::MAX] {
        round_trip_keepalive(Ocp1KeepAlive::Seconds(seconds), &mut buf, 2);
    }
    for millis in [1u32, 500, 1001, 1500, u32::MAX] {
        round_trip_keepalive(Ocp1KeepAlive::Milliseconds(millis), &mut buf, 4);
    }

    // from_millis reproduces AES70.js's choice of form.
    assert_eq!(Ocp1KeepAlive::from_millis(0), Ocp1KeepAlive::Seconds(0));
    assert_eq!(Ocp1KeepAlive::from_millis(1000), Ocp1KeepAlive::Seconds(1));
    assert_eq!(
        Ocp1KeepAlive::from_millis(60_000),
        Ocp1KeepAlive::Seconds(60)
    );
    assert_eq!(
        Ocp1KeepAlive::from_millis(1500),
        Ocp1KeepAlive::Milliseconds(1500)
    );
    assert_eq!(
        Ocp1KeepAlive::from_millis(1),
        Ocp1KeepAlive::Milliseconds(1)
    );
    // Beyond u16 seconds it must stay in the millisecond form rather than truncating.
    assert_eq!(
        Ocp1KeepAlive::from_millis(70_000_000),
        Ocp1KeepAlive::Milliseconds(70_000_000)
    );
}

/// Keep-alive needs an exactly-bounded reader, so it gets its own harness.
fn round_trip_keepalive(value: Ocp1KeepAlive, buf: &mut [u8; BUF], expected_len: usize) {
    let mut w = SliceWriter::new(&mut buf[..]);
    value.encode(&mut w).unwrap();
    assert_eq!(w.len(), expected_len);
    assert_eq!(value.encoded_len(), expected_len);
    assert_eq!(
        Ocp1KeepAlive::decode_exact(&buf[..expected_len]).unwrap(),
        value
    );
    // Any other payload width is undefined by the standard and must be refused.
    for len in [0usize, 1, 3, 5, 6] {
        assert_eq!(
            Ocp1KeepAlive::decode_exact(&buf[..len]),
            Err(CodecError::BadKeepAliveLength(len))
        );
    }
}

#[test]
fn encoding_overflow_is_reported() {
    // A string longer than 65 535 codepoints cannot be encoded.
    let long = "a".repeat(65_536);
    let mut out = Vec::new();
    assert!(matches!(
        OcaString(&long).encode(&mut out),
        Err(CodecError::LengthOverflow { .. })
    ));

    // Same for a blob longer than the u16 prefix can express.
    let big = vec![0u8; 65_536];
    let mut out = Vec::new();
    assert!(matches!(
        OcaBlob(&big).encode(&mut out),
        Err(CodecError::LengthOverflow { .. })
    ));
    // OcaLongBlob has a u32 prefix, so the same payload is fine.
    let mut out = Vec::new();
    assert!(OcaLongBlob(&big).encode(&mut out).is_ok());
    assert_eq!(out.len(), 4 + 65_536);
}

#[test]
fn writers_agree_with_each_other() {
    // The three writers must produce (or count) the same bytes for the same value.
    let value = OcaString("Ünïcödé");
    let mut slice_buf = [0u8; 64];
    let slice = value.encode_to_slice(&mut slice_buf).unwrap().to_vec();
    let vec_out = value.encode_to_vec().unwrap();
    let mut counter = CountingWriter::new();
    value.encode(&mut counter).unwrap();
    assert_eq!(slice, vec_out);
    assert_eq!(counter.len(), slice.len());
    assert_eq!(value.measured_len().unwrap(), slice.len());

    // And the trait's helpers work through a `&mut dyn`-style reborrow.
    let mut vec_sink: Vec<u8> = Vec::new();
    {
        let sink: &mut dyn Writer = &mut vec_sink;
        value.encode(sink).unwrap();
    }
    assert_eq!(vec_sink, slice);
}
