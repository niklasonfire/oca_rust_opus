#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! The OCP.1 (AES70-3) wire codec: base-type marshalling, PDU framing, and a streaming
//! frame reader for fragmented transports.
//!
//! This is the foundation of the pure-Rust AES70 device stack. It has no dependencies
//! beyond `oca-types`, is `no_std`, never allocates unless asked to, and contains no
//! `unsafe`.
//!
//! # The shape of the API
//!
//! Three pieces:
//!
//! * [`Writer`] — a byte sink. [`SliceWriter`] over a caller-owned `&mut [u8]` for the
//!   embedded path, `Vec<u8>` under the `alloc` feature for the host path, and
//!   [`CountingWriter`] when you only want the size.
//! * [`Encode`] / [`Decode`] — the marshalling traits. [`Encode::encoded_len`] is a
//!   required method because OCP.1 writes sizes *before* the bytes they describe, so a
//!   single-pass encoder must know them up front.
//! * [`Reader`] — a bounds-checked cursor. Decoding borrows from it
//!   ([`OcaString`] is a `&'de str`, [`OcaBlob`] a `&'de [u8]`); see [`Decode`] for why.
//!
//! # Getting bytes on and off the wire
//!
//! ```
//! use oca_codec::{Encode, FrameReader, Message, Ocp1KeepAlive, PduRef};
//!
//! // Encode: the device answers the controller's keep-alive with its own.
//! let mut out = [0u8; 32];
//! let keepalive = Ocp1KeepAlive::from_millis(1000);
//! let wire = PduRef::single(&keepalive).encode_to_slice(&mut out).unwrap();
//! assert_eq!(wire, &[0x3b, 0, 4, 0, 0, 0, 0x0b, 4, 0, 1, 0, 1]);
//!
//! // Decode: feed the stream in, take whole PDUs out.
//! let mut scratch = [0u8; 1024];
//! let mut framer = FrameReader::new(&mut scratch);
//! framer.push(wire);
//! let pdu = framer.next_pdu().unwrap().unwrap();
//! for message in pdu.messages() {
//!     match message.unwrap() {
//!         Message::KeepAlive(ka) => assert_eq!(ka.as_millis(), 1000),
//!         _ => unreachable!(),
//!     }
//! }
//! ```
//!
//! # Wire facts that silently break interop
//!
//! Each has a test and a doc comment on the type that owns it:
//!
//! * `PduSize` **excludes** the sync byte. Total on the wire is `1 + PduSize`. See [`Pdu`].
//! * [`OcaString`]'s `u16` prefix counts **UTF-8 codepoints**, while the payload is UTF-8
//!   **bytes**. The two differ for every non-ASCII string.
//! * Keep-alive units are discriminated **only** by payload width: 2 bytes are seconds,
//!   4 bytes are milliseconds. See [`Ocp1KeepAlive`].
//! * `OcaClassID` goes out as `String16` (a `u16` count of big-endian `u16` levels), not
//!   as a dotted ASCII string.
//! * Everything is big-endian, with no padding or alignment anywhere.
//! * A PDU carries `MessageCount` messages, all of the same type. Batches of 21 commands
//!   have been observed in the field; handling them is not optional.
//!
//! # Robustness
//!
//! Every decode path is total over hostile input. There is no indexing, slicing,
//! unchecked arithmetic or `unwrap` on untrusted numbers anywhere in the crate: a lying
//! size field, an absurd `PduSize`, a truncated string or an unknown message type all
//! produce a [`CodecError`]. `tests/robustness.rs` feeds every truncation and every
//! single-byte corruption of a corpus of valid PDUs through the decoder and asserts it
//! never panics.
//!
//! # Features
//!
//! * `alloc` (default) — adds the `Vec<u8>` [`Writer`], [`Encode::encode_to_vec`] and the
//!   `to_vec` helpers on the decoding views. Turn it off for a target with no allocator;
//!   nothing else changes.

#[cfg(feature = "alloc")]
extern crate alloc;

mod base_types;
mod error;
mod frame;
pub mod generated;
mod identity;
mod messages;
mod pdu;
mod reader;
mod string;
mod traits;
mod writer;

pub use base_types::{
    bitstring_bytes, BitstringBuf, BitstringIter, OcaArray1D, OcaArray1DRef, OcaBitSet16,
    OcaBitstring, OcaBlob, OcaBlobFixedLen, OcaList, OcaList32, OcaList32Ref, OcaListRef,
    OcaLongBlob, OcaMap, OcaMapRef, OcaMultiMap, OcaMultiMapRef, PrefixedSeq, PrefixedSlice,
    RestIter, SeqIter,
};
pub use error::CodecError;
pub use frame::FrameReader;
pub use generated::*;
#[allow(deprecated)]
pub use messages::Ocp1Notification1;
pub use messages::{
    Message, MessageType, Notification2ExceptionType, Notification2Type, Ocp1Body, Ocp1Command,
    Ocp1KeepAlive, Ocp1Notification2, Ocp1Notification2ExceptionData, Ocp1Parameters, Ocp1Response,
};
pub use pdu::{
    MessageIter, Ocp1Header, Pdu, PduRef, DEFAULT_PROTOCOL_VERSION, HEADER_LEN, MIN_PDU_SIZE,
    PDU_PREFIX_LEN, PROTOCOL_VERSION_2015, PROTOCOL_VERSION_2018, PROTOCOL_VERSION_2023,
    PROTOCOL_VERSION_2024, SYNC_VAL,
};
pub use reader::Reader;
pub use string::OcaString;
pub use traits::{Decode, Encode};
pub use writer::{CountingWriter, SliceWriter, Writer};

/// Re-export of the identity types these encodings are defined over.
pub use oca_types;
