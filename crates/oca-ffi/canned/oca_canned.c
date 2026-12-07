/*
 * The canned exchange: a fixed OCP.1 byte vector, a fake clock, and the PDUs they provoke.
 *
 * See oca_canned.h for why this is shared between the host program and the Zephyr
 * application. The commands below are written out as literal bytes rather than assembled,
 * because "a fixed input byte vector" is the point of the exercise: nothing between the
 * committed hex and oca_feed() can quietly change what was sent.
 *
 * The OCP.1 shapes, for anyone reading the hex (AES70-3 §6.2, all big-endian):
 *
 *   header    0x3B ‖ u16 ProtocolVersion ‖ u32 PduSize ‖ u8 PduType ‖ u16 MessageCount
 *   command   u32 CommandSize ‖ u32 Handle ‖ u32 TargetONo ‖ u16 DefLevel ‖ u16 Index
 *             ‖ u8 ParameterCount ‖ parameters
 *
 * PduSize excludes the SyncVal byte and CommandSize includes itself, so a whole
 * single-command PDU is `1 + PduSize` bytes and `PduSize == 9 + CommandSize`.
 */

#include "oca_canned.h"

#include "oca_ffi.h"

#include <stddef.h>
#include <stdint.h>

/* ------------------------------------------------------------------------------------ */
/* The fixed input byte vector                                                           */
/* ------------------------------------------------------------------------------------ */

/* A controller's KeepAlive, 2-second interval. The device must answer one before any
 * controller sends a command, so it is the first thing to get right. */
static const uint8_t KEEPALIVE_2S[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b, 0x04, 0x00, 0x01, 0x00, 0x02,
};

/* OcaRoot.GetClassIdentification (1.1) on the root block, ONo 100. Handle 1. */
static const uint8_t GET_CLASS_ID_100[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1a, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x11,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x64, 0x00, 0x01, 0x00, 0x01, 0x00,
};

/* OcaBlock.GetMembers (3.5) on ONo 100 — the longest response in the run, and the one
 * tree discovery depends on. Handle 2. */
static const uint8_t GET_MEMBERS_100[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1a, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x11,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x64, 0x00, 0x03, 0x00, 0x05, 0x00,
};

/* OcaRoot.GetRole (1.5) on ONo 4097, the "Mute" OcaSwitch. Handle 3. */
static const uint8_t GET_ROLE_4097[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1a, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x11,
    0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x10, 0x01, 0x00, 0x01, 0x00, 0x05, 0x00,
};

/* OcaSwitch.GetPosition (4.1) on ONo 4097 — value, min and max. Handle 4. */
static const uint8_t GET_POSITION_4097[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1a, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x11,
    0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x10, 0x01, 0x00, 0x04, 0x00, 0x01, 0x00,
};

/* OcaSubscriptionManager.AddSubscription2 (3.8) on ONo 4: subscribe this session to
 * OcaRoot's PropertyChanged event (1.1) on ONo 4097, reliable delivery, empty destination
 * blob. Handle 5. Three parameters: OcaEvent, OcaNotificationDeliveryMode, OcaBlob. */
static const uint8_t ADD_SUBSCRIPTION2_4097[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x25, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x1c,
    0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x04, 0x00, 0x03, 0x00, 0x08, 0x03, 0x00,
    0x00, 0x10, 0x01, 0x00, 0x01, 0x00, 0x01, 0x01, 0x00, 0x00,
};

/* OcaSwitch.SetPosition (4.2) on ONo 4097 to 2 — the switch reports 1..2, and it starts at
 * 1, so this is a value the next GetPosition can only report if the write stuck. Provokes
 * the Ocp1Notification2 the
 * subscription above asked for, so the fan-out path is in the vector too. Handle 6. */
static const uint8_t SET_POSITION_4097[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1c, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x13,
    0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x10, 0x01, 0x00, 0x04, 0x00, 0x02, 0x01, 0x00,
    0x02,
};

/* GetPosition again, so the answer proves the write above survived in `.bss` across two
 * separate calls into the library. Handle 7. */
static const uint8_t GET_POSITION_4097_AGAIN[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1a, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x11,
    0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x10, 0x01, 0x00, 0x04, 0x00, 0x01, 0x00,
};

/* GetClassIdentification on ONo 9999, which the tree does not contain: the error path has
 * to answer, not drop the command. Handle 8. */
static const uint8_t GET_CLASS_ID_MISSING[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1a, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x11,
    0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x27, 0x0f, 0x00, 0x01, 0x00, 0x01, 0x00,
};

/* Two commands in one PDU (MessageCount 2): GetRole on ONo 4098 and on ONo 4099. AES70.js
 * batches, so a device that only handles one message per PDU passes every single-command
 * test and then fails on a real controller. Handles 9 and 10. */
static const uint8_t BATCHED_ROLES[] = {
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x2b, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x11,
    0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x10, 0x02, 0x00, 0x01, 0x00, 0x05, 0x00, 0x00,
    0x00, 0x00, 0x11, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x10, 0x03, 0x00, 0x01, 0x00,
    0x05, 0x00,
};

/* ------------------------------------------------------------------------------------ */
/* How the vector is cut up and when it arrives                                          */
/* ------------------------------------------------------------------------------------ */

/*
 * One oca_feed() call: a slice of one of the arrays above, at a made-up timestamp.
 *
 * The slice is what makes fragmentation part of the vector rather than a separate test.
 * GET_MEMBERS_100 arrives in two pieces that split it mid-header, and GET_ROLE_4097 and
 * GET_POSITION_4097 arrive as one feed of two whole PDUs — both are the normal case on a
 * TCP stream, and both are what a framing bug shows up in first.
 */
struct oca_canned_feed {
    const char *what;
    const uint8_t *bytes;
    size_t from;
    size_t len;
    uint64_t now_ms;
};

#define WHOLE(array) (array), 0, sizeof(array)

static const struct oca_canned_feed FEEDS[] = {
    {"keepalive", WHOLE(KEEPALIVE_2S), 1000},
    {"get-class-id-100", WHOLE(GET_CLASS_ID_100), 1100},
    /* One PDU, two feeds, split five bytes in — inside the header. */
    {"get-members-100-head", GET_MEMBERS_100, 0, 5, 1200},
    {"get-members-100-tail", GET_MEMBERS_100, 5, sizeof(GET_MEMBERS_100) - 5, 1250},
    /* Two whole PDUs, one feed. */
    {"get-role-4097", WHOLE(GET_ROLE_4097), 1300},
    {"get-position-4097", WHOLE(GET_POSITION_4097), 1300},
    {"add-subscription2-4097", WHOLE(ADD_SUBSCRIPTION2_4097), 1400},
    {"set-position-4097", WHOLE(SET_POSITION_4097), 1500},
    {"get-position-4097-again", WHOLE(GET_POSITION_4097_AGAIN), 1600},
    {"get-class-id-missing", WHOLE(GET_CLASS_ID_MISSING), 1700},
    {"batched-roles", WHOLE(BATCHED_ROLES), 1800},
};

/*
 * The fake clock's tick schedule, in milliseconds.
 *
 * The controller was last heard from at 1800 and negotiated a 2-second heartbeat, so the
 * first two ticks are inside the dead-peer window and the last one is far outside it. The
 * device is expected to report the peer dead on that last tick and on no earlier one —
 * which is the whole of the timing behaviour this vector can pin down without a real
 * clock, and exactly the part ADR-0008 warns gets tested by accident otherwise.
 */
static const uint64_t TICKS[] = {2000, 3000, 5000, 20000};

/* ------------------------------------------------------------------------------------ */
/* Printing                                                                              */
/* ------------------------------------------------------------------------------------ */

static oca_canned_print_fn printer;
static char pending[96];
static size_t pending_len;
static size_t pdus_seen;

static void flush(void)
{
    if (pending_len == 0) {
        return;
    }
    pending[pending_len] = '\0';
    pending_len = 0;
    printer(pending);
}

static void put(const char *text)
{
    for (; *text != '\0'; text++) {
        if (pending_len + 1 >= sizeof pending) {
            flush();
        }
        pending[pending_len++] = *text;
    }
}

static void put_hex(const uint8_t *bytes, size_t len)
{
    static const char DIGITS[] = "0123456789abcdef";
    char pair[3] = {0, 0, 0};

    for (size_t at = 0; at < len; at++) {
        pair[0] = DIGITS[bytes[at] >> 4];
        pair[1] = DIGITS[bytes[at] & 0x0f];
        put(pair);
    }
}

static void put_u64(uint64_t value)
{
    char digits[21];
    size_t at = sizeof digits;

    digits[--at] = '\0';
    do {
        digits[--at] = (char)('0' + (value % 10u));
        value /= 10u;
    } while (value != 0 && at > 0);
    put(&digits[at]);
}

static void put_i32(int32_t value)
{
    if (value < 0) {
        put("-");
        put_u64((uint64_t)-(int64_t)value);
        return;
    }
    put_u64((uint64_t)value);
}

/* Every PDU the device emits, hex, one per line. Not always the session that was fed: an
 * Ocp1Notification2 is addressed to whoever subscribed. */
static void on_pdu(uint32_t session, const uint8_t *pdu, size_t len)
{
    pdus_seen++;
    put("pdu ");
    put_u64(session);
    put(" ");
    put_hex(pdu, len);
    put("\n");
    flush();
}

/* ------------------------------------------------------------------------------------ */

int oca_canned_run(oca_canned_print_fn print)
{
    printer = print;
    pending_len = 0;
    pdus_seen = 0;

    /* Facts about the generated tree, so a mismatch caused by a different device
     * description is named here instead of showing up as unexplained hex. */
    put("tree objects=");
    put_u64(OCA_OBJECT_COUNT);
    put(" session_buffer=");
    put_u64(OCA_SESSION_BUFFER);
    put(" device_buffer=");
    put_u64(OCA_DEVICE_BUFFER);
    put(" max_sessions=");
    put_u64(OCA_MAX_SESSIONS);
    put("\n");
    flush();

    uint32_t session = oca_session_open(FEEDS[0].now_ms);
    put("open ");
    put_u64(session);
    put("\n");
    flush();
    if (session == 0) {
        put("FAILED oca_session_open returned 0 on a fresh device\n");
        flush();
        return 1;
    }

    /* Announced before the call and answered after it, so every `pdu` line sits under the
     * call that provoked it. That ordering is part of the comparison: a notification is
     * emitted before the response to the command that raised it. */
    for (size_t at = 0; at < sizeof FEEDS / sizeof FEEDS[0]; at++) {
        const struct oca_canned_feed *feed = &FEEDS[at];
        put("feed ");
        put(feed->what);
        put(" t=");
        put_u64(feed->now_ms);
        put(" bytes=");
        put_u64(feed->len);
        put("\n");
        flush();

        int32_t rc = oca_feed(session, feed->bytes + feed->from, feed->len, feed->now_ms,
                             on_pdu);
        put("  -> ");
        put_i32(rc);
        put("\n");
        flush();
        if (rc != OCA_OPEN) {
            put("FAILED a feed did not keep the connection open\n");
            flush();
            return 2;
        }
    }

    for (size_t at = 0; at < sizeof TICKS / sizeof TICKS[0]; at++) {
        put("tick t=");
        put_u64(TICKS[at]);
        put("\n");
        flush();

        int32_t rc = oca_tick(session, TICKS[at], on_pdu);
        put("  -> ");
        put_i32(rc);
        put("\n");
        flush();

        int last = (at + 1 == sizeof TICKS / sizeof TICKS[0]);
        if (!last && rc != OCA_OPEN) {
            put("FAILED a tick inside the dead-peer window closed the session\n");
            flush();
            return 3;
        }
        if (last && rc != OCA_CLOSE_PEER_TIMEOUT) {
            put("FAILED the last tick did not report the peer as dead\n");
            flush();
            return 4;
        }
    }

    oca_session_close(session);
    put("close ");
    put_u64(session);
    put("\n");

    put("canned ");
    put_u64(pdus_seen);
    put(" pdus\n");
    flush();
    return 0;
}
