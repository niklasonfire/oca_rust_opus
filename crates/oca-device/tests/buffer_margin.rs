//! The largest-`PduSize` counter, which is what ADR-0007's buffer derivation is judged by.
//!
//! The derivation reasons from one capture of what AES70.js batches, and the batch scales
//! with our own tree, so the constant it produces is a prediction. This counter is the
//! measurement the prediction is checked against on a real run: the conformance harness
//! reads it out through `oca_largest_pdu()` and fails when it eats into the safety factor
//! (issue #13).
//!
//! Two properties matter and neither is obvious from the name. It records the **largest**
//! size rather than the most recent one, and it records a size the buffer could **not**
//! accept — otherwise the one number that proves the buffer is too small would be the one
//! number the counter could never show.

mod common;

use common::*;
use oca_device::{CloseReason, Disposition, KeepAliveConfig, Millis, Session, SessionStats};

/// Feeds `bytes` to a session on a 512-byte buffer and returns its counters.
fn drive(bytes: &[u8]) -> (Disposition, SessionStats) {
    with_device(|device| {
        let mut buffer = [0u8; 512];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();
        let disposition = device.feed(&mut session, bytes, Millis::ZERO, &mut wire);
        (disposition, session.stats())
    })
}

#[test]
fn a_session_that_saw_nothing_reports_zero() {
    assert_eq!(drive(&[]).1.largest_pdu, 0);
}

#[test]
fn the_counter_reports_the_pdu_size_field() {
    // `PduSize` excludes the sync byte, so the 12 wire bytes of a two-byte keep-alive are 11.
    assert_eq!(drive(&keepalive_seconds(1)).1.largest_pdu, 11);
}

#[test]
fn the_counter_keeps_the_largest_size_not_the_last() {
    let mut stream = keepalive_millis(1_000);
    stream.extend_from_slice(&keepalive_seconds(1));

    assert_eq!(drive(&stream).1.largest_pdu, 13);
}

#[test]
fn a_pdu_too_large_for_the_buffer_is_counted_before_it_is_refused() {
    // 512-byte buffer in `drive`; declare 4 KiB. The connection dies, and the size that
    // killed it is exactly what the margin gate needs to see.
    let mut oversized = keepalive_seconds(1);
    oversized[3..7].copy_from_slice(&4096u32.to_be_bytes());

    let (disposition, stats) = drive(&oversized);

    assert!(matches!(
        disposition,
        Disposition::Close(CloseReason::Framing(_))
    ));
    assert_eq!(stats.largest_pdu, 4096);
}

#[test]
fn a_batch_is_measured_whole_rather_than_per_command() {
    let batch = commands_pdu(&[
        Command::rrq(1, oca_types::ONo::new(1), (1, 1)),
        Command::rrq(2, oca_types::ONo::new(1), (1, 1)),
        Command::rrq(3, oca_types::ONo::new(1), (1, 1)),
    ]);
    let expected = (batch.len() - 1) as u32;

    let stats = drive(&batch).1;

    assert_eq!(stats.largest_pdu, expected);
}
