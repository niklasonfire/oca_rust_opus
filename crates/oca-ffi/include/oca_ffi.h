/*
 * oca_ffi.h — the embedded seam: an AES70 (OCA) device behind a C ABI.
 *
 * ADR-0006 and ADR-0011. Hand-written and maintained.
 *
 * What this library is
 * --------------------
 * A sans-io OCP.1 device. It owns the object tree, the framing buffers and the protocol.
 * You own main(), the sockets and the clock. Nothing here allocates, nothing here blocks,
 * and nothing here knows what a socket is.
 *
 * The loop you are expected to write
 * ----------------------------------
 *   accept()                -> id = oca_session_open(now_ms());   remember (id, fd)
 *   readable                -> oca_feed(id, buf, n, now_ms(), on_pdu)
 *   idle, a few times a sec -> oca_tick(id, now_ms(), on_pdu)
 *   close / non-zero return -> oca_session_close(id);             close(fd)
 *
 * on_pdu() is called back, possibly several times, from inside oca_feed()/oca_tick(), once
 * per complete PDU. The session it names is not always the session you fed: a response
 * returns on its own connection, but an Ocp1Notification2 goes to every *other* session
 * subscribed to the object that changed. That is why output is a callback keyed by session
 * and not a return value, and it is why the only device state you hold is a session-to-
 * socket table.
 *
 * Threading
 * ---------
 * Single-threaded. Call every function below from one thread.
 *
 * Panics
 * ------
 * The library is built with panic=abort and calls abort() through its panic handler. It
 * cannot be reached by anything a peer sends; reaching it means a defect in the library.
 */

#ifndef OCA_FFI_H
#define OCA_FFI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* oca_feed()/oca_tick(): the connection may stay open. */
#define OCA_OPEN 0
/* oca_feed()/oca_tick(): close it — the peer missed three heartbeat intervals. */
#define OCA_CLOSE_PEER_TIMEOUT 1
/* oca_feed()/oca_tick(): close it — the byte stream is no longer at a PDU boundary. */
#define OCA_CLOSE_FRAMING 2
/* Any call: the session number names no open session. */
#define OCA_ERR_NO_SESSION (-1)
/* oca_notify(): `change` is not an OcaPropertyChangeType value (1..=6). */
#define OCA_ERR_BAD_CHANGE_TYPE (-2)

/*
 * Where the device's outbound PDUs go.
 *
 * `pdu` is one complete OCP.1 PDU including its SyncVal (0x3B). It borrows the library's
 * scratch buffer and is invalid the moment this callback returns, so copy if you queue.
 * Back-pressure, short writes and closed sockets are yours to absorb; there is no way to
 * report a delivery failure from here, and none is wanted — AES70-1 §9.2.3 asks a device
 * that cannot deliver to drop the subscription, not to fail the command that triggered it.
 *
 * It runs with the library's state borrowed, so it must NOT call back into any oca_* entry
 * point. Write the bytes, or copy them; do anything else after the call that provoked it
 * has returned.
 *
 * NULL is accepted everywhere a callback is taken, and discards output.
 */
typedef void (*oca_transmit_fn)(uint32_t session, const uint8_t *pdu, size_t len);

/*
 * Mint a session for a newly accepted connection.
 *
 * Returns the session number, or 0 when OCA_MAX_SESSIONS connections are already open —
 * accept and immediately close in that case, so the controller learns at once instead of
 * hanging. `now_ms` starts this session's heartbeat clock.
 */
uint32_t oca_session_open(uint64_t now_ms);

/*
 * Feed received bytes in, and put whatever they provoke on the wire through `out`.
 *
 * `bytes` may be any fragment of the stream: one byte, several whole PDUs, or half of one.
 * Arbitrary fragmentation is the normal case, not an edge case.
 *
 * Returns OCA_OPEN, OCA_CLOSE_PEER_TIMEOUT, OCA_CLOSE_FRAMING or OCA_ERR_NO_SESSION. On
 * any value other than OCA_OPEN, close the socket and call oca_session_close().
 */
int32_t oca_feed(uint32_t session, const uint8_t *bytes, size_t len, uint64_t now_ms,
                 oca_transmit_fn out);

/*
 * Advance the heartbeat: emit one if due, and report a peer that has gone silent.
 *
 * Call whenever there is nothing to feed, at least once per heartbeat period. The AES70
 * Explorer default is one second, so a few hundred milliseconds is the right cadence.
 * Return values are oca_feed()'s.
 *
 * The device must answer a controller's KeepAlive before that controller will send any
 * command, so a loop that never ticks looks like a dead device.
 */
int32_t oca_tick(uint32_t session, uint64_t now_ms, oca_transmit_fn out);

/*
 * Read a property out of the tree and notify every subscribed session.
 *
 * For a device whose state changes on its own — a front-panel knob, a sensor reading.
 * `def_level` and `index` are the PropertyID; `change` is an OcaPropertyChangeType
 * (1 = CurrentChanged, which is the one a controller watches for).
 *
 * The raw-payload entry point is deliberately absent: marshalling stays in Rust, so
 * wire-format correctness never sits in this shim where no test can see it.
 *
 * Returns the number of sessions notified (>= 0), or a negated OcaStatus: -5 unknown ONo,
 * -6 no such property on that class, -8 the class cannot produce it, -14 the payload did
 * not fit. OCA_ERR_BAD_CHANGE_TYPE for an out-of-range `change`.
 */
int32_t oca_notify(uint32_t ono, uint16_t def_level, uint16_t index, uint8_t change,
                   oca_transmit_fn out);

/*
 * Inject one bare OCP.1 value for an externally changed property.
 *
 * The library validates and stores the value and emits CurrentChanged to subscribers
 * if the value changed. Returns the number of notifications delivered (zero for a
 * duplicate or no subscribers), or a negated OcaStatus. NULL with a nonzero length
 * returns -6 (ParameterError). The caller must keep the bytes readable through the call.
 */
int32_t oca_inject_property_changed(uint32_t ono, uint16_t def_level, uint16_t index,
                                    const uint8_t *bytes, size_t len, oca_transmit_fn out);

/*
 * Tear a session down: drops every lock and every subscription it held.
 *
 * Both halves are mandatory (AES70-1 §26 rule 9, AES70-3 §6.4.2). Idempotent, and safe to
 * call for a session number that was never opened.
 */
void oca_session_close(uint32_t session);

/*
 * Facts about the generated tree, for a host that sizes its own tables from it or reports
 * a buffer margin. Read-only.
 *
 * OCA_SESSION_BUFFER is the derived size ADR-0007 computes from the object count, not
 * AES70.js's 64 KiB batching cap. A *_FORCED flag set to true means the device description
 * asked for less than the derivation and acknowledged the risk, and ADR-0008's margin gate
 * is expected to say so loudly.
 */
extern const size_t OCA_OBJECT_COUNT;
extern const size_t OCA_SESSION_BUFFER;
extern const bool OCA_SESSION_BUFFER_FORCED;
extern const size_t OCA_DEVICE_BUFFER;
extern const bool OCA_DEVICE_BUFFER_FORCED;
extern const size_t OCA_MAX_SESSIONS;

/*
 * The largest PduSize a controller may send before OCA_SESSION_BUFFER's margin is gone:
 * half the buffer, which is the safety factor the derivation multiplies by.
 */
extern const size_t OCA_SESSION_PDU_BUDGET;

/*
 * The largest PduSize any controller has declared on any session since boot, or 0 before
 * the first PDU. A size too large to accept is counted too, from the header field, so the
 * number does not stop just below the buffer it is meant to police.
 *
 * Read-only and free of side effects: it takes no session, transmits nothing, and cannot
 * change what the device answers. It is not a sixth step in the loop above — a port that
 * never calls it is complete. It exists so a host can report, and gate on, the buffer
 * margin: above OCA_SESSION_PDU_BUDGET, the next honest controller to batch a little harder
 * loses its session to a terminal framing error with no clue on its side.
 */
uint32_t oca_largest_pdu(void);

/*
 * Diagnostic, and present only when the library is built with `--features trace`.
 *
 * Reports every dispatched command: which session asked, of which object, for which method,
 * and the status the response will carry. Together with the PDUs oca_transmit_fn already
 * hands you — in the same order, because the observer is teed immediately before the
 * transport — that is the whole raw event stream `oca-factory trace-replay` normalises into
 * the golden trace ADR-0008 gates the port on.
 *
 * Not part of the shipping ABI. Pass NULL to stop reporting.
 */
#ifdef OCA_FFI_TRACE
typedef void (*oca_trace_fn)(uint32_t session, uint32_t ono, uint16_t def_level,
                             uint16_t index, uint8_t status);
void oca_trace(oca_trace_fn observer);
#endif

/*
 * Panics on purpose, and is present only when the library is built with
 * `--features panic-probe`.
 *
 * The library's panic handler calls abort(), which on an RTOS is supposed to reach the
 * fatal-error handler. A port proves that once, from a build made for the purpose, rather
 * than assuming it. Not part of the shipping ABI: a library that ships a deliberate crash
 * is a defect, not a diagnostic. Does not return.
 */
#ifdef OCA_FFI_PANIC_PROBE
void oca_panic_probe(void);
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* OCA_FFI_H */
