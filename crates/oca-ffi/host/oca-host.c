/*
 * oca-host — the host proof for the embedded seam.
 *
 * A C program that owns a TCP loop and a clock, links liboca_ffi.a, and lets the AES70.js
 * conformance oracle run against it. There is no Zephyr here on purpose: a failure is a
 * seam failure and nothing else (issue #10).
 *
 * It is deliberately the least interesting program that can do the job — one poll() loop,
 * one session-to-socket table, blocking writes — because everything interesting is behind
 * the calls into the library. A FreeRTOS or Zephyr port replaces this file and
 * nothing else.
 *
 * Usage:
 *   oca-host [--bind ADDR] [--port PORT] [--trace FILE]
 *   oca-host --selftest
 *   oca-host --canned
 *
 * --trace writes the raw event log `oca-factory trace-replay` normalises into the golden
 * trace (needs the library built with --features trace).
 * --selftest drives the device entry points, including notification and injection, without a controller.
 * --canned runs the fixed byte vector in crates/oca-ffi/canned/ against a fake clock and
 * prints the PDUs it provokes — the same exchange the Zephyr application runs (issue #11),
 * and the way tests/golden/canned-pdus.txt is produced.
 */

/* clock_gettime(), CLOCK_MONOTONIC and poll() are POSIX, not C11. */
#define _POSIX_C_SOURCE 200809L

#include "oca_canned.h"
#include "oca_ffi.h"

#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>

/* Bytes read from a socket in one go. Any fragment is legal input to oca_feed(). */
#define READ_CHUNK 4096

/* How long poll() waits before every session is ticked, in milliseconds. The device's own
 * heartbeat period is a second, so this is comfortably inside it. */
#define TICK_MS 100

/* The one piece of device state a host holds: session number -> socket. */
struct link {
    uint32_t session; /* 0 when the slot is free */
    int fd;
};

static struct link links[16];
static size_t link_count;

static FILE *trace_file;
static volatile sig_atomic_t stopping;

/* ------------------------------------------------------------------------------------ */

static uint64_t now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)(ts.tv_nsec / 1000000);
}

static void on_signal(int signal)
{
    (void)signal;
    stopping = 1;
}

static int fd_for(uint32_t session)
{
    for (size_t at = 0; at < link_count; at++) {
        if (links[at].session == session) {
            return links[at].fd;
        }
    }
    return -1;
}

static void write_all(int fd, const uint8_t *bytes, size_t len)
{
    size_t sent = 0;
    while (sent < len) {
        ssize_t wrote = send(fd, bytes + sent, len - sent, 0);
        if (wrote > 0) {
            sent += (size_t)wrote;
            continue;
        }
        if (wrote < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK)) {
            continue;
        }
        /* The peer is gone. Back-pressure and short writes are the transport's problem,
         * and there is nothing to report back: the library's Transmit cannot fail. */
        return;
    }
}

/*
 * Every PDU the device emits, routed by the session it names.
 *
 * Not always the session that was fed: a response comes back on its own connection, but an
 * Ocp1Notification2 goes to every *other* session subscribed to the object that changed.
 */
static void on_pdu(uint32_t session, const uint8_t *pdu, size_t len)
{
    if (trace_file != NULL) {
        fprintf(trace_file, "pdu %u ", session);
        for (size_t at = 0; at < len; at++) {
            fprintf(trace_file, "%02x", pdu[at]);
        }
        fputc('\n', trace_file);
    }

    int fd = fd_for(session);
    if (fd >= 0) {
        write_all(fd, pdu, len);
    }
}

#ifdef OCA_FFI_TRACE
/* Every command the device dispatched. Logged verbatim; the normalisation rules live in
 * oca_factory::trace, which replays this log, and nowhere else. */
static void on_command(uint32_t session, uint32_t ono, uint16_t def_level, uint16_t index,
                       uint8_t status)
{
    if (trace_file != NULL) {
        fprintf(trace_file, "cmd %u %u %u %u %u\n", session, ono, def_level, index, status);
    }
}
#endif

static void drop_link(size_t at)
{
    close(links[at].fd);
    oca_session_close(links[at].session);
    links[at] = links[link_count - 1];
    link_count--;
}

/* ------------------------------------------------------------------------------------ */

static int listen_on(const char *address, uint16_t port)
{
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    if (listener < 0) {
        perror("socket");
        return -1;
    }

    int one = 1;
    setsockopt(listener, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);

    struct sockaddr_in bound;
    memset(&bound, 0, sizeof bound);
    bound.sin_family = AF_INET;
    bound.sin_port = htons(port);
    if (inet_pton(AF_INET, address, &bound.sin_addr) != 1) {
        fprintf(stderr, "oca-host: %s is not an IPv4 address\n", address);
        close(listener);
        return -1;
    }
    if (bind(listener, (struct sockaddr *)&bound, sizeof bound) < 0) {
        perror("bind");
        close(listener);
        return -1;
    }
    if (listen(listener, 8) < 0) {
        perror("listen");
        close(listener);
        return -1;
    }
    return listener;
}

static void accept_one(int listener)
{
    int fd = accept(listener, NULL, NULL);
    if (fd < 0) {
        return;
    }

    int one = 1;
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);

    /* The session is minted here, at accept, so session numbers follow connection order —
     * and they are part of the golden trace's key, so this is not a free choice. */
    uint32_t session = oca_session_open(now_ms());
    if (session == 0 || link_count == sizeof links / sizeof links[0]) {
        /* Full: accept and close at once, so the controller learns instead of hanging. */
        oca_session_close(session);
        close(fd);
        return;
    }
    links[link_count].session = session;
    links[link_count].fd = fd;
    link_count++;
}

static int serve(const char *address, uint16_t port)
{
    int listener = listen_on(address, port);
    if (listener < 0) {
        return 1;
    }
    fprintf(stderr, "oca-host: listening on %s:%u, %zu objects, %zu-byte session buffers\n",
            address, (unsigned)port, OCA_OBJECT_COUNT, OCA_SESSION_BUFFER);

    while (!stopping) {
        struct pollfd watched[1 + sizeof links / sizeof links[0]];
        size_t watched_links = link_count;
        watched[0].fd = listener;
        watched[0].events = POLLIN;
        watched[0].revents = 0;
        for (size_t at = 0; at < watched_links; at++) {
            watched[at + 1].fd = links[at].fd;
            watched[at + 1].events = POLLIN;
            watched[at + 1].revents = 0;
        }

        int ready = poll(watched, (nfds_t)(watched_links + 1), TICK_MS);
        if (ready < 0 && errno != EINTR) {
            perror("poll");
            break;
        }

        if (ready > 0 && (watched[0].revents & POLLIN) != 0) {
            accept_one(listener);
        }

        /* Backwards, and only over what poll() actually watched: dropping a link moves the
         * table's last entry into the hole, and going backwards means that entry has
         * already been serviced. A link accept_one() added just now is not in `watched` at
         * all, and is picked up on the next pass — at most TICK_MS later. */
        for (size_t at = watched_links; at-- > 0;) {
            if (at >= link_count) {
                continue;
            }
            short revents = watched[at + 1].revents;
            int disposition = OCA_OPEN;

            if ((revents & POLLIN) != 0) {
                uint8_t chunk[READ_CHUNK];
                ssize_t got = recv(links[at].fd, chunk, sizeof chunk, 0);
                if (got > 0) {
                    disposition = oca_feed(links[at].session, chunk, (size_t)got, now_ms(),
                                           on_pdu);
                } else if (got == 0 || (got < 0 && errno != EINTR && errno != EAGAIN)) {
                    drop_link(at);
                    continue;
                }
            } else if ((revents & (POLLHUP | POLLERR | POLLNVAL)) != 0) {
                drop_link(at);
                continue;
            }

            if (disposition == OCA_OPEN) {
                disposition = oca_tick(links[at].session, now_ms(), on_pdu);
            }
            if (disposition != OCA_OPEN) {
                drop_link(at);
            }
        }
    }

    while (link_count > 0) {
        drop_link(link_count - 1);
    }
    close(listener);
    return 0;
}

/* ------------------------------------------------------------------------------------ */

/* What the selftest saw, so it can check the device answered at all. */
static size_t selftest_pdus;
static uint8_t selftest_first_type;
static uint8_t selftest_last_pdu[64];
static size_t selftest_last_len;
static uint32_t selftest_last_session;

static void count_pdu(uint32_t session, const uint8_t *pdu, size_t len)
{
    if (selftest_pdus == 0 && len > 7) {
        selftest_first_type = pdu[7]; /* SyncVal, ProtocolVersion, PduSize, then PduType */
    }
    selftest_pdus++;
    selftest_last_len = len;
    selftest_last_session = session;
    if (len <= sizeof selftest_last_pdu) {
        memcpy(selftest_last_pdu, pdu, len);
    }
}

static int failed(const char *what)
{
    fprintf(stderr, "oca-host: selftest FAILED: %s\n", what);
    return 1;
}

static int selftest_injection(uint32_t session)
{
    /* AddSubscription2 (3.8) on ONo 4 for PropertyChanged (1.1) on switch 4097. */
    static const uint8_t subscribe[] = {
        0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x25, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x1c,
        0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x04, 0x00, 0x03, 0x00, 0x08, 0x03, 0x00,
        0x00, 0x10, 0x01, 0x00, 0x01, 0x00, 0x01, 0x01, 0x00, 0x00,
    };
    static const uint8_t event[] = {
        0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x1d, 0x05, 0x00, 0x01, 0x00, 0x00, 0x00, 0x14,
        0x00, 0x00, 0x10, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00,
        0x02, 0x01,
    };
    static const uint8_t position[] = {0, 2};

    if (oca_feed(session, subscribe, sizeof subscribe, 1200, count_pdu) != OCA_OPEN) {
        return failed("injection selftest could not feed the subscription command");
    }
    const size_t before = selftest_pdus;
    if (oca_inject_property_changed(4097, 4, 1, position, sizeof position, count_pdu) != 1
        || selftest_pdus != before + 1 || selftest_last_session != session
        || selftest_last_len != sizeof event || memcmp(selftest_last_pdu, event, sizeof event)) {
        return failed("injection did not deliver the expected PropertyChanged PDU");
    }
    if (oca_inject_property_changed(4097, 4, 1, position, sizeof position, count_pdu) != 0
        || oca_inject_property_changed(4097, 4, 1, position, 1, count_pdu) != -6
        || oca_inject_property_changed(4097, 4, 1, NULL, 1, count_pdu) != -6
        || selftest_pdus != before + 1) {
        return failed("duplicate or malformed injection produced an unexpected result");
    }
    return 0;
}

/* Drive the device entry points without a controller process. */
static int selftest(void)
{
    /* A KeepAlive PDU with a two-second interval: SyncVal, ProtocolVersion 4, PduSize 11,
     * PduType 4, MessageCount 1, then the u16 interval in seconds. The device must answer
     * one before a controller will send anything, so this is the first thing to get right. */
    static const uint8_t keepalive[] = {0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b,
                                        0x04, 0x00, 0x01, 0x00, 0x02};

    uint32_t session = oca_session_open(1000);
    if (session == 0) {
        return failed("oca_session_open returned 0 on a fresh device");
    }

    if (oca_feed(session, keepalive, sizeof keepalive, 1000, count_pdu) != OCA_OPEN) {
        return failed("oca_feed on a KeepAlive did not keep the connection open");
    }
    if (selftest_pdus == 0) {
        return failed("the device did not answer a KeepAlive");
    }
    if (selftest_first_type != 4) {
        return failed("the device's answer to a KeepAlive was not a KeepAlive");
    }

    if (oca_tick(session, 1100, count_pdu) != OCA_OPEN) {
        return failed("oca_tick closed a session whose peer was just heard from");
    }

    /* ONo 4097 is the "Mute" OcaSwitch; PropertyID 4.1 is its Position. Nobody is
     * subscribed, so nothing is delivered — but the tree lookup and the marshalling ran. */
    if (oca_notify(4097, 4, 1, 1, count_pdu) != 0) {
        return failed("oca_notify on an unsubscribed property did not deliver zero");
    }
    if (oca_notify(9999, 4, 1, 1, count_pdu) != -5) {
        return failed("oca_notify on an unknown ONo did not report BadONo");
    }
    if (oca_notify(4097, 99, 99, 1, count_pdu) >= 0) {
        return failed("oca_notify on an undeclared property reported success");
    }
    if (oca_notify(4097, 4, 1, 0, count_pdu) != OCA_ERR_BAD_CHANGE_TYPE) {
        return failed("oca_notify accepted change type 0, which is not a defined value");
    }
    /* A NULL callback discards output; it must not be a crash. */
    if (oca_notify(4097, 4, 1, 1, NULL) != 0) {
        return failed("oca_notify with a NULL callback did not deliver zero");
    }

    if (selftest_injection(session) != 0) {
        return 1;
    }
    if (oca_tick(session, 100000, count_pdu) != OCA_CLOSE_PEER_TIMEOUT) {
        return failed("oca_tick did not report a peer silent for 100 s as dead");
    }

    oca_session_close(session);
    oca_session_close(session); /* idempotent */
    if (oca_feed(session, keepalive, sizeof keepalive, 2000, count_pdu) != OCA_ERR_NO_SESSION) {
        return failed("oca_feed on a closed session did not report OCA_ERR_NO_SESSION");
    }
    if (oca_tick(session, 2000, count_pdu) != OCA_ERR_NO_SESSION) {
        return failed("oca_tick on a closed session did not report OCA_ERR_NO_SESSION");
    }

    /* The slot must come back, or a long-running device runs out after OCA_MAX_SESSIONS
     * connections. */
    for (size_t round = 0; round < OCA_MAX_SESSIONS + 2; round++) {
        uint32_t again = oca_session_open(3000);
        if (again == 0) {
            return failed("a session slot was not released by oca_session_close");
        }
        oca_session_close(again);
    }

    printf("oca-host: selftest OK (%zu PDUs, %zu objects, %zu-byte session buffers, "
           "%zu sessions)\n",
           selftest_pdus, OCA_OBJECT_COUNT, OCA_SESSION_BUFFER, OCA_MAX_SESSIONS);
    return 0;
}

/* ------------------------------------------------------------------------------------ */

/* Where the canned exchange's output goes on this host. `fputs` and Zephyr's `printk`
 * differ only in this one line, which is the whole point of sharing the exchange. */
static void print_to_stdout(const char *text)
{
    fputs(text, stdout);
}

/* ------------------------------------------------------------------------------------ */

int main(int argc, char **argv)
{
    const char *address = "127.0.0.1";
    uint16_t port = 65000;
    const char *trace_path = NULL;

    for (int at = 1; at < argc; at++) {
        if (strcmp(argv[at], "--selftest") == 0) {
            return selftest();
        }
        if (strcmp(argv[at], "--canned") == 0) {
            return oca_canned_run(print_to_stdout);
        }
        if (strcmp(argv[at], "--bind") == 0 && at + 1 < argc) {
            address = argv[++at];
        } else if (strcmp(argv[at], "--port") == 0 && at + 1 < argc) {
            port = (uint16_t)strtoul(argv[++at], NULL, 10);
        } else if (strcmp(argv[at], "--trace") == 0 && at + 1 < argc) {
            trace_path = argv[++at];
        } else {
            fprintf(stderr,
                    "usage: %s [--bind ADDR] [--port PORT] [--trace FILE]\n"
                    "       %s --selftest\n"
                    "       %s --canned\n",
                    argv[0], argv[0], argv[0]);
            return 1;
        }
    }

    if (trace_path != NULL) {
#ifndef OCA_FFI_TRACE
        fprintf(stderr, "oca-host: --trace needs the library built with --features trace\n");
        return 1;
#else
        trace_file = fopen(trace_path, "w");
        if (trace_file == NULL) {
            perror("fopen");
            return 1;
        }
        oca_trace(on_command);
#endif
    }

    /* A controller that vanishes mid-write must not take the device down. */
    signal(SIGPIPE, SIG_IGN);
    signal(SIGINT, on_signal);
    signal(SIGTERM, on_signal);

    int status = serve(address, port);

    /* The buffer margin, in the same words the Zephyr shim uses (issue #13). On stderr,
     * because stdout is the canned exchange's output and a trace goes to its own file. */
    fprintf(stderr, "oca-margin: largest-pdu %u budget %zu buffer %zu forced %d\n",
            oca_largest_pdu(), OCA_SESSION_PDU_BUDGET, OCA_SESSION_BUFFER,
            OCA_SESSION_BUFFER_FORCED ? 1 : 0);

    if (trace_file != NULL) {
        fflush(trace_file);
        fclose(trace_file);
    }
    return status;
}
