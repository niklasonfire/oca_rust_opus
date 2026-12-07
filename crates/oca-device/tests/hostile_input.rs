//! Everything a peer controls, made hostile. The bar is: **never panic**, and never lose
//! the framing on input that is merely malformed rather than misframed.
//!
//! Two classes of failure, treated differently on purpose:
//!
//! * **Terminal** — a bad `SyncVal`, a `PduSize` below the header, or one larger than the
//!   session buffer. The stream is no longer at a PDU boundary (AES70-3 §6.2.1.1 requires
//!   closing on the first) or can never complete, and there is no resynchronisation rule.
//!   The runtime asks for the connection to be closed.
//! * **Skippable** — a well-delimited PDU whose contents do not decode: an unknown message
//!   type, a lying inner size field, a keep-alive claiming two messages. The stream is
//!   still synchronised, so the PDU is dropped and counted and the connection survives.

mod common;

use common::*;
use oca_codec::CodecError;
use oca_device::{CloseReason, Device, Disposition, KeepAliveConfig, Millis, Session};

fn drive(bytes: &[u8]) -> (Disposition, SessionOutcome) {
    with_device(|device| {
        let mut buffer = [0u8; 512];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();
        let disposition = device.feed(&mut session, bytes, Millis::ZERO, &mut wire);
        (
            disposition,
            SessionOutcome {
                stats: session.stats(),
                sent: wire.sent.len(),
            },
        )
    })
}

struct SessionOutcome {
    stats: oca_device::SessionStats,
    sent: usize,
}

#[test]
fn a_truncated_pdu_is_buffered_not_rejected() {
    let whole = keepalive_seconds(1);
    for cut in 0..whole.len() {
        let (disposition, outcome) = drive(&whole[..cut]);
        assert_eq!(disposition, Disposition::Open, "cut at {cut}");
        assert_eq!(outcome.sent, 0, "cut at {cut}");
        assert_eq!(outcome.stats.pdus, 0);
        assert_eq!(outcome.stats.malformed, 0);
    }
    // …and the same bytes, complete, do produce the reply.
    let (disposition, outcome) = drive(&whole);
    assert_eq!(disposition, Disposition::Open);
    assert_eq!(outcome.sent, 1);
}

#[test]
fn a_bad_sync_byte_closes_the_connection() {
    let mut bad = keepalive_seconds(1);
    bad[0] = 0x3C;
    assert_eq!(
        drive(&bad).0,
        Disposition::Close(CloseReason::Framing(CodecError::BadSync(0x3C)))
    );
    // Even a single byte is enough: the sync value is checked as soon as it exists.
    assert!(matches!(
        drive(&[0x00]).0,
        Disposition::Close(CloseReason::Framing(CodecError::BadSync(0)))
    ));
}

#[test]
fn an_absurd_pdu_size_is_refused_rather_than_stalled_forever() {
    let mut absurd = keepalive_seconds(1);
    absurd[3..7].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(matches!(
        drive(&absurd).0,
        Disposition::Close(CloseReason::Framing(CodecError::PduTooLarge { .. }))
    ));

    let mut tiny = keepalive_seconds(1);
    tiny[3..7].copy_from_slice(&3u32.to_be_bytes());
    assert_eq!(
        drive(&tiny).0,
        Disposition::Close(CloseReason::Framing(CodecError::PduTooShort(3)))
    );
}

#[test]
fn a_pdu_larger_than_the_session_buffer_closes_instead_of_wedging() {
    // 512-byte session buffer in `drive`; declare 4 KiB of body.
    let mut oversized = keepalive_seconds(1);
    oversized[3..7].copy_from_slice(&4096u32.to_be_bytes());
    assert!(matches!(
        drive(&oversized).0,
        Disposition::Close(CloseReason::Framing(CodecError::PduTooLarge { .. }))
    ));
}

#[test]
fn a_malformed_but_well_framed_pdu_is_skipped_and_the_connection_survives() {
    // PduType 6: no such message type.
    let mut unknown = keepalive_seconds(1);
    unknown[7] = 6;
    let (disposition, outcome) = drive(&unknown);
    assert_eq!(disposition, Disposition::Open);
    assert_eq!(outcome.stats.malformed, 1);
    assert_eq!(outcome.sent, 0);

    // A keep-alive claiming two messages; AES70.js rejects the same.
    let mut batched = keepalive_seconds(1);
    batched[8..10].copy_from_slice(&2u16.to_be_bytes());
    assert_eq!(drive(&batched).0, Disposition::Open);

    // A keep-alive body of three bytes is neither seconds nor milliseconds.
    let odd = pdu(4, 1, &[0x00, 0x01, 0x00]);
    let (disposition, outcome) = drive(&odd);
    assert_eq!(disposition, Disposition::Open);
    assert_eq!(outcome.stats.malformed, 1);

    // And the stream is still synchronised: a valid PDU right after one is answered.
    let mut stream = unknown.clone();
    stream.extend_from_slice(&keepalive_seconds(1));
    let (disposition, outcome) = drive(&stream);
    assert_eq!(disposition, Disposition::Open);
    assert_eq!(outcome.stats.malformed, 1);
    assert_eq!(outcome.stats.keepalives_rx, 1);
    assert_eq!(outcome.sent, 1);
}

#[test]
fn a_lying_inner_size_field_is_skipped() {
    let mut command = commands_pdu(&[Command::rrq(0, SWITCH, (1, 5))]);
    // CommandSize sits right after the 10-byte PDU prefix. Claim more than is there.
    command[10..14].copy_from_slice(&64u32.to_be_bytes());
    let (disposition, outcome) = drive(&command);
    assert_eq!(disposition, Disposition::Open);
    assert_eq!(outcome.stats.malformed, 1);
    assert_eq!(outcome.sent, 0);

    // A parameter count of zero paired with a non-empty payload is rejected too.
    let bogus = commands_pdu(&[Command::rrq(1, SWITCH, (4, 2)).with_params(0, vec![0, 1])]);
    assert_eq!(drive(&bogus).0, Disposition::Open);
}

#[test]
fn a_response_or_notification_sent_to_a_device_is_ignored_not_fatal() {
    // A Response body: u32 size | u32 handle | u8 status | u8 count.
    let mut body = Vec::new();
    body.extend_from_slice(&10u32.to_be_bytes());
    body.extend_from_slice(&7u32.to_be_bytes());
    body.push(0);
    body.push(0);
    let (disposition, outcome) = drive(&pdu(3, 1, &body));
    assert_eq!(disposition, Disposition::Open);
    assert_eq!(outcome.stats.ignored, 1);
    assert_eq!(outcome.sent, 0);
}

#[test]
fn every_single_byte_corruption_of_a_real_exchange_is_survivable() {
    let mut script = keepalive_seconds(1);
    script.extend_from_slice(&commands_pdu(&[
        Command::rrq(0, SUBSCRIPTION_MANAGER, (3, 8))
            .with_params(3, subscription2_params(SWITCH, (1, 1))),
        Command::rrq(1, ROOT_BLOCK, (3, 5)),
    ]));
    script.extend_from_slice(&commands_pdu(&[
        Command::rrq(2, SWITCH, (4, 2)).with_params(1, vec![0x00, 0x02])
    ]));

    for index in 0..script.len() {
        for flip in [0x01u8, 0x80, 0xFF] {
            let mut corrupt = script.clone();
            corrupt[index] ^= flip;
            // The only requirement is that this returns at all.
            let _ = drive(&corrupt);
            // And that it survives arbitrary re-fragmentation too.
            with_device(|device| {
                let mut buffer = [0u8; 512];
                let id = device.open_session();
                let mut session =
                    Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
                let mut wire = Wire::default();
                for byte in &corrupt {
                    if !device
                        .feed(&mut session, &[*byte], Millis::ZERO, &mut wire)
                        .is_open()
                    {
                        break;
                    }
                }
            });
        }
    }
}

#[test]
fn pseudo_random_noise_never_panics() {
    // A tiny LCG, so the corpus is reproducible without a dependency.
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as u8
    };

    for round in 0..256 {
        let len = 1 + (usize::from(next()) % 200);
        let mut noise: Vec<u8> = (0..len).map(|_| next()).collect();
        // Half the rounds start with a valid sync byte, so the header path is exercised
        // rather than every round bouncing off `BadSync`.
        if round % 2 == 0 {
            noise[0] = 0x3B;
        }
        let _ = drive(&noise);
    }
}

#[test]
fn an_empty_feed_is_a_no_op() {
    with_device(|device| {
        let mut buffer = [0u8; 512];
        let id = device.open_session();
        let mut session = Session::new(id, &mut buffer, KeepAliveConfig::DEFAULT, Millis::ZERO);
        let mut wire = Wire::default();
        assert_eq!(
            device.feed(&mut session, &[], Millis::ZERO, &mut wire),
            Disposition::Open
        );
        assert!(wire.is_empty());
        assert_eq!(session.buffered(), 0);
        let _: &Device<'_> = device;
    });
}
