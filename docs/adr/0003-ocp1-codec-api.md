# ADR-0003: The OCP.1 codec API, and where AES70.js overrules the standard

**Status:** accepted · 2026-08-25
**Supersedes:** nothing · **Affects:** `oca-types`, `oca-codec`

## Context

`oca-codec` is the bottom of the stack: every other crate marshals through its traits, so
their shape is load-bearing. Two constraints pull against each other.

1. ADR-0001 requires `no_std` with no allocator, because the device runtime must run on
   bare metal. Verified: `cargo build -p oca-codec --target thumbv7em-none-eabihf`,
   with and without `--no-default-features`.
2. OCP.1 puts **sizes before the bytes they describe**. `Ocp1Header.PduSize` precedes the
   message bodies; `CommandSize`, `ResponseSize` and `NotificationSize` each precede their
   own payload. A single-pass encoder over a non-seekable sink cannot back-patch.

And the acceptance criterion is not the standard. It is AES70.js, the library AES70
Explorer runs on. Reading it closely turned up four places where it and AES70-3-2024
disagree.

## Decision

### The traits

```rust
pub trait Writer {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError>;
    // + big-endian defaults: write_u8/u16/u32/u64, i8/i16/i32/i64, f32/f64, bool
}

pub trait Encode {
    fn encode<W: Writer + ?Sized>(&self, w: &mut W) -> Result<(), CodecError>;
    fn encoded_len(&self) -> usize;
}

pub trait Decode<'de>: Sized {
    fn decode(r: &mut Reader<'de>) -> Result<Self, CodecError>;
}
```

`encoded_len` is a **required** method, not a convenience. It is what makes constraint 2
satisfiable in one pass, and it is what lets an embedded caller size a stack buffer
exactly. Every type's implementation is checked against a `CountingWriter` in the test
suite.

`Writer` has three implementations: `SliceWriter` over a caller-owned `&mut [u8]`,
`CountingWriter`, and `Vec<u8>` behind the default-on `alloc` feature. `Reader` is a
concrete bounds-checked cursor rather than a trait — it must hand out sub-slices that
outlive the `&mut self` borrow, and it must produce cheap bounded sub-readers for
size-delimited regions. Streaming input is handled *before* decoding, by `FrameReader`.

### Zero-copy decoding: yes

`Decode<'de>` carries the input lifetime so `OcaString` is a `&'de str` and `OcaBlob` a
`&'de [u8]`. The alternative — copying into a caller-supplied scratch buffer — would tax
every user on every platform to serve the one that cannot allocate. A device's own usage
is *decode, dispatch, drop*: command parameters are read, acted on, and never outlive the
frame buffer. OCP.1 payloads are contiguous and unescaped, so the borrow is always sound.
Callers who want ownership pay for it visibly (`to_vec`, `to_string`), at the call site.

### Two families for the variable-length containers

A `no_std` decoder has nowhere to put `count` decoded `T`s. So containers appear twice:
an **encoding view** borrowing a slice the caller already has (`OcaList<'a, T>`,
`OcaMap<'a, K, V>`, `OcaArray1D<'a, T>`), and a **decoding view** borrowing the wire bytes
and decoding lazily (`OcaListRef`, `OcaMapRef`, `OcaArray1DRef`). Decoding validates the
whole extent up front, so iteration cannot desynchronise the outer reader. Both implement
`Encode`, so a decoded value re-emits byte-identically.

`OcaMap` and `OcaMultiMap` are *aliases of the same type*, because their wire forms are
identical; only the duplicate-key semantics differ.

### Robustness

Decoding is total over hostile input: no indexing, slicing, unchecked arithmetic or
`unwrap` on untrusted numbers anywhere in the crate. A sequence count larger than the
bytes remaining is rejected in O(1) rather than walked, since every OCP.1 element occupies
at least one byte. `tests/robustness.rs` truncates, bit-flips and byte-corrupts the whole
golden corpus and feeds it pseudo-random noise; a panic fails the suite.

## Where AES70.js overrules AES70-3-2024

Per STACK-CONFORMANCE.md, AES70.js wins. Recorded here as required.

### 1. `ProtocolVersion` is 4, not 1

The header description in AES70-3 §2.1 gives `1`. The AES70.js controller's
version assignments are 2015→1, 2018→2, 2023→3,
**2024→4**, and `encode_message.js` writes `PROTOCOL_VERSION_2024`. The captured
controller keep-alive `3b 0004 0000000b 04 0001 0001` confirms `4` on the wire.

**Resolution:** `DEFAULT_PROTOCOL_VERSION = 4`. Low stakes in practice — AES70.js's
decoder skips the two version bytes entirely (`decode_message.js:23`), and this crate
likewise records the received version without acting on it. Overridable via
`PduRef::with_protocol_version`.

### 2. `OcaStatus` has 18 members, not 15

The wire-protocol table at AES70-3 §4.2 stops at `BufferOverflow` = 14.
The controller also recognizes
`PermissionDenied` = 15, `OutOfMemory` = 16, `Busy` = 17.

**Resolution:** `OcaStatus` covers 0..=17. Undefined bytes are rejected on decode rather
than widened, because a device that cannot name a status has no safe way to act on it.

### 3. `OcaString`'s length prefix counts codepoints — confirmed, not merely inferred

AES70-3 §6.3.2.3 defines the prefix in codepoints. A single Unicode scalar
outside the basic multilingual plane counts as one even though it occupies
multiple bytes in UTF-8. Controller interoperability confirmed this
interpretation. [Stack string tests](../../crates/oca-codec/src/string.rs).

**Resolution:** implemented as AES70.js does, including the same lead-byte table, plus
full UTF-8 validation on decode (AES70.js trusts continuation bytes; a device should not).
`"Ünïcödé"` goes out as prefix `7` with `11` payload bytes; an emoji as prefix `1` with
`4`. A peer that emits a byte count is *detected* — the codepoint walk runs off the end
and yields `CodecError::Truncated` — but not accommodated, because guessing would corrupt
legitimate strings.

### 4. `OcaList2D` writes rows before columns

Table 2 of AES70-3 describes `OcaList2D` as "column list outermost". AES70.js's
`OcaList2D.js` writes `rows` then `columns`.

**Resolution:** noted, not implemented. `OcaList2D` is not in the codec's scope and no
class in the conformance floor uses it. When it is added, follow AES70.js.

## Consequences

- The `'de` lifetime propagates into anything that stores decoded strings or blobs. That
  is a real API cost, paid deliberately for the no-allocator guarantee.
- Golden vectors are generated by running AES70.js (`tools/gen_ocp1_vectors.mjs`), not
  hand-derived, so the differential test is against the real acceptance target. 87
  vectors are committed at `crates/oca-codec/tests/fixtures/aes70js_vectors.rs`.
- `ClassId` is a bounded inline `[u16; 16]` rather than a `&'static [u16]`, so it stays
  `Copy` and `const`-constructible without infecting the class registry with a lifetime.
