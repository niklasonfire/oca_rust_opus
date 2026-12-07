/*
 * oca-conformance — the Zephyr side of issue #12.
 *
 * An OCP.1 Device on native_sim, answering the unmodifiable AES70.js oracle over Zephyr's
 * own TCP/IP stack on a TAP interface. This file is the C shim ADR-0006 reserved for the
 * port: it owns main(), the sockets, the clock and the session-to-socket table, and the
 * Rust staticlib owns the object tree, the framing and the protocol.
 *
 * It is deliberately the same program as crates/oca-ffi/host/oca-host.c — one poll loop,
 * one table, blocking writes — with the host's poll/recv/send replaced by Zephyr's. That
 * is the claim ADR-0006 made when it chose a staticlib over a west module ("a FreeRTOS port
 * is a C file"), and keeping the two files legibly the same program is how the claim stays
 * checkable.
 *
 * Two things here are not incidental:
 *
 *   - The sockets are zsock_*, never the host libc's. native_sim links against the host
 *     glibc, so a bare `socket()` would compile, link and work — against the *host's*
 *     network stack, testing nothing. ADR-0008 rejected offloaded sockets for exactly this
 *     reason: the oracle's fragmentation proxy is only an adversary against a real stack.
 *   - The clock is k_uptime_get(), Zephyr's, and it reaches the library only through the
 *     now_ms argument of oca_session_open/oca_feed/oca_tick. That is what keeps the
 *     simulator's notion of time containable to one place (ADR-0006), and it is why
 *     CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME is the setting the whole run hangs on.
 */

#ifdef CONFIG_OCA_CONFORMANCE_TIMING
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#include <time.h>
#endif

#include <stdlib.h>
#include <string.h>

#include <zephyr/kernel.h>
#include <zephyr/net/socket.h>
#include <zephyr/sys/printk.h>

#ifdef CONFIG_ARCH_POSIX
#include <posix_board_if.h>
#endif

#include "oca_ffi.h"

/* Bytes read from a socket in one go. Any fragment is legal input to oca_feed(). */
#define READ_CHUNK 1024

/* How long the poll waits before every session is ticked, in milliseconds. The device's own
 * heartbeat period is a second, so this is comfortably inside it. */
#define TICK_MS 100

/* Sockets the loop watches: the listener plus one per session slot. */
#define MAX_LINKS 8
BUILD_ASSERT(MAX_LINKS <= CONFIG_ZVFS_POLL_MAX - 1, "poll table larger than ZVFS_POLL_MAX");

/* The one piece of Device state a host holds: session number -> socket. */
struct link {
	uint32_t session; /* 0 when the slot is free */
	int fd;
};

static struct link links[MAX_LINKS];
static size_t link_count;

#ifdef CONFIG_OCA_CONFORMANCE_TIMING
struct phase {
	uint64_t us;
	unsigned calls;
};

static struct {
	struct phase poll, recv, feed, send;
	unsigned nodelay_errors;
} timing;

static uint64_t wall_us(void)
{
	struct timespec now;

	(void)clock_gettime(CLOCK_MONOTONIC, &now);
	return (uint64_t)now.tv_sec * 1000000 + (uint64_t)now.tv_nsec / 1000;
}

static void measure(struct phase *phase, uint64_t start)
{
	phase->us += wall_us() - start;
	phase->calls++;
}

static void report_timing(void)
{
	printk("oca-timing: poll-us=%llu poll-calls=%u recv-us=%llu recv-calls=%u "
	       "feed-us=%llu feed-calls=%u send-us=%llu send-calls=%u nodelay-errors=%u\n",
	       (unsigned long long)timing.poll.us, timing.poll.calls,
	       (unsigned long long)timing.recv.us, timing.recv.calls,
	       (unsigned long long)timing.feed.us, timing.feed.calls,
	       (unsigned long long)timing.send.us, timing.send.calls, timing.nodelay_errors);
	memset(&timing, 0, sizeof timing);
}
#endif

/* ------------------------------------------------------------------------------------ */

/*
 * Where a panic inside the Rust library ends up.
 *
 * The seam's #[panic_handler] calls abort(), and ADR-0006 assumed the RTOS's libc would
 * provide one that reaches the fatal-error handler. native_sim is a NATIVE_BUILD, where
 * Zephyr defaults CONFIG_EXTERNAL_LIBC=y and does not compile lib/libc/common at all, so
 * abort() would be the host glibc's: the process would die by SIGABRT and Zephyr would
 * never hear about it. Issue #11 measured that and proved this definition works; without it
 * a defect in the library would look like the simulator vanishing mid-run, which is the
 * single most confusing thing that can happen inside a network test.
 */
FUNC_NORETURN void abort(void)
{
	printk("oca-conformance: abort() from the Rust panic handler\n");
	k_panic();
	CODE_UNREACHABLE;
}

/* ------------------------------------------------------------------------------------ */

#ifdef CONFIG_OCA_CONFORMANCE_TRACE
/*
 * The raw event log, on the console.
 *
 * A TraceRecorder has to be installed on a live Device and this one is behind a C ABI on a
 * simulator, so the two event streams leave as text and `oca-factory trace-replay`
 * normalises them through the same recorder the host build uses. The format is
 * docs/dev/embedded-seam.md's, verbatim; the `oca-trace: ` prefix is only so the harness
 * can tell them from Zephyr's own console output.
 *
 * Printed a chunk at a time rather than a byte at a time: a GetMembersRecursive response
 * fills the 5 KiB session buffer, and ten thousand printk() calls per PDU is enough work to
 * be visible in a run that has to keep up with wall time.
 */
#define HEX_CHUNK 64

static void trace_pdu(const uint8_t *pdu, size_t len)
{
	char hex[HEX_CHUNK * 2 + 1];
	static const char digits[] = "0123456789abcdef";

	for (size_t at = 0; at < len; at += HEX_CHUNK) {
		size_t run = MIN((size_t)HEX_CHUNK, len - at);

		for (size_t byte = 0; byte < run; byte++) {
			hex[byte * 2] = digits[pdu[at + byte] >> 4];
			hex[byte * 2 + 1] = digits[pdu[at + byte] & 0x0f];
		}
		hex[run * 2] = '\0';
		printk("%s", hex);
	}
}

/* Every command the device dispatched. Logged verbatim; the normalisation rules live in
 * oca_factory::trace, which replays this log, and nowhere else. */
static void on_command(uint32_t session, uint32_t ono, uint16_t def_level, uint16_t index,
		       uint8_t status)
{
	printk("oca-trace: cmd %u %u %u %u %u\n", session, ono, def_level, index, status);
}
#endif /* CONFIG_OCA_CONFORMANCE_TRACE */

/* ------------------------------------------------------------------------------------ */

/*
 * The two numbers issue #13 asks this run to produce.
 *
 * Both are printed from the poll loop, and only when they grow, so the console carries a
 * monotone record whose last line is the answer. That matters because the harness stops the
 * simulator with SIGTERM: there is no orderly shutdown to print a summary from, and a report
 * that only existed at exit would be a report that a crash throws away.
 */

/* --- the buffer margin ---------------------------------------------------------------- */

/*
 * The largest PduSize the controller has sent, against the budget the generated
 * SESSION_BUFFER allows it.
 *
 * The library counts it (SessionStats::largest_pdu); this only reports it. The comparison is
 * the harness's, not the device's — an over-long PDU is already a terminal framing error at
 * OCA_SESSION_BUFFER, and the point of the gate is the *honest* controller whose legal batch
 * would not fit, which no device can detect about itself.
 */
static uint32_t reported_pdu;

static void report_margin(void)
{
	uint32_t largest = oca_largest_pdu();

	if (largest <= reported_pdu) {
		return;
	}
	reported_pdu = largest;
	printk("oca-margin: largest-pdu %u budget %zu buffer %zu forced %d\n", largest,
	       OCA_SESSION_PDU_BUDGET, OCA_SESSION_BUFFER, OCA_SESSION_BUFFER_FORCED ? 1 : 0);
}

/* --- the stack high-water mark -------------------------------------------------------- */

/*
 * Zephyr's thread analyzer `depends on !ARCH_POSIX`, so the facility the ADR asked for does
 * not exist on this target. This is the honest substitute, and it is the analyzer's own
 * method: paint a known pattern over the stack, run, then find the deepest byte that still
 * carries it (kernel/thread.c, z_stack_space_get).
 *
 * What makes it work here is that on ARCH_POSIX a Zephyr thread runs on a *host pthread's*
 * stack and ignores the Zephyr-allocated one entirely (arch/posix/core/thread.c: "we cheat
 * quite a bit"). That is why the analyzer is excluded, and it is also why nothing paints the
 * memory this thread actually runs on — CONFIG_INIT_STACKS fills the wrong region. So the
 * application paints its own, below its own frame, and scans it.
 *
 * Read the number for what it is: the real stack this code path consumes when compiled for
 * x86-64 by the host toolchain. It bounds the call depth and it prices the first call in,
 * which is the one that builds the object tree. It does not transfer to a Cortex-M — a
 * different ABI and a different code generator give different frames — so a hardware port
 * still has to measure, and there it can simply switch the thread analyzer on.
 */
#define STACK_PAINT 0xaaU
/* Painted below the current frame. Far more than the tree build needs, far less than the
 * host's default 8 MiB pthread stack, so painting cannot reach the guard page. */
#define STACK_PROBE_BYTES (256 * 1024)
/* Left unpainted immediately below the frame that paints, so memset()'s own call does not
 * scribble on the pattern it just wrote. The measurement is short by at most this much. */
#define STACK_PROBE_GUARD 128

static uint8_t *probe_low;
static uint8_t *probe_high;
static size_t reported_stack;

static void paint_stack(void)
{
	/* __builtin_frame_address rather than the address of a local: taking a local's address
	 * and subtracting from it is pointer arithmetic outside that object, which GCC reports
	 * under -Warray-bounds and is entitled to. A frame address belongs to no object. */
	uint8_t *frame = (uint8_t *)__builtin_frame_address(0);
	uint8_t *top = frame - STACK_PROBE_GUARD;
	uint8_t *low = top - STACK_PROBE_BYTES;

#ifdef CONFIG_THREAD_STACK_INFO
	const struct k_thread *self = k_current_get();
	uint8_t *bottom = (uint8_t *)self->stack_info.start;
	size_t span = self->stack_info.size;

	/* Only believe the bounds if this frame is inside them. Without
	 * CONFIG_ARCH_POSIX_UPDATE_STACK_INFO they describe the vestigial Zephyr stack object
	 * rather than the pthread stack, and comparing unrelated pointers would be worse than
	 * not clamping at all. */
	if (frame >= bottom && frame < bottom + span) {
		printk("oca-stack: real stack %zu bytes at %p (CONFIG_MAIN_STACK_SIZE=%d is "
		       "not it: on ARCH_POSIX the thread runs on a host pthread stack)\n",
		       span, (void *)bottom, CONFIG_MAIN_STACK_SIZE);
		if (low < bottom) {
			low = bottom;
		}
	} else {
		printk("oca-stack: thread stack bounds do not contain this frame; painting "
		       "blind\n");
	}
#endif

	if (low >= top) {
		return;
	}
	(void)memset(low, STACK_PAINT, (size_t)(top - low));
	probe_low = low;
	probe_high = top;
	printk("oca-stack: painted %zu bytes below %p\n", (size_t)(top - low), (void *)top);
}

/*
 * Bytes of stack consumed below the paint point, i.e. by everything main() calls.
 *
 * Scanned from the bottom up and stopping at the first byte that still carries the pattern,
 * so the cost is the *unused* part of the window: about 250 KiB of byte compares, once per
 * poll timeout. That is nothing next to a run that has to keep pace with wall time.
 */
static size_t stack_high_water(void)
{
	uint8_t *at = probe_low;

	if (probe_low == NULL) {
		return 0;
	}
	while (at < probe_high && *at == STACK_PAINT) {
		at++;
	}
	return (size_t)(probe_high - at);
}

static void report_stack(void)
{
	size_t used = stack_high_water();

	if (used <= reported_stack) {
		return;
	}
	reported_stack = used;
	printk("oca-stack: high-water %zu bytes of %zu painted%s\n", used,
	       (size_t)(probe_high - probe_low),
	       used >= (size_t)(probe_high - probe_low) ? " (WINDOW EXHAUSTED)" : "");
}

/* ------------------------------------------------------------------------------------ */

static uint64_t now_ms(void)
{
	return (uint64_t)k_uptime_get();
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
#ifdef CONFIG_OCA_CONFORMANCE_TIMING
		uint64_t start = wall_us();
#endif
		ssize_t wrote = zsock_send(fd, bytes + sent, len - sent, 0);

#ifdef CONFIG_OCA_CONFORMANCE_TIMING
		measure(&timing.send, start);
#endif
		if (wrote > 0) {
			sent += (size_t)wrote;
			continue;
		}
		if (wrote < 0 && (errno == EINTR || errno == EAGAIN)) {
			continue;
		}
		/* The peer is gone. Back-pressure and short writes are the transport's
		 * problem, and there is nothing to report back: the library's Transmit
		 * cannot fail. */
		return;
	}
}

/*
 * Every PDU the device emits, routed by the session it names.
 *
 * Not always the session that was fed: a response comes back on its own connection, but an
 * Ocp1Notification2 goes to every *other* session subscribed to the object that changed.
 * That is the whole reason output is a callback keyed by session, and it is why this shim
 * holds a table at all.
 */
static void on_pdu(uint32_t session, const uint8_t *pdu, size_t len)
{
#ifdef CONFIG_OCA_CONFORMANCE_TRACE
	printk("oca-trace: pdu %u ", session);
	trace_pdu(pdu, len);
	printk("\n");
#endif

	int fd = fd_for(session);

	if (fd >= 0) {
		write_all(fd, pdu, len);
	}
}

/*
 * Close a connection and the session behind it.
 *
 * oca_session_close() is what releases the locks and the subscriptions the session held
 * (AES70-1 §26 rule 9, AES70-3 §6.4.2). The oracle's Locking test depends on it directly:
 * it takes a total lock on one connection, expects Locked on a second, and then drops the
 * first — and if the lock outlives the socket, every later test on that object fails.
 */
static void drop_link(size_t at)
{
	zsock_close(links[at].fd);
	oca_session_close(links[at].session);
	links[at] = links[link_count - 1];
	link_count--;
#ifdef CONFIG_OCA_CONFORMANCE_TIMING
	if (link_count == 0) {
		report_timing();
	}
#endif
}

/* ------------------------------------------------------------------------------------ */

static int listen_on(uint16_t port)
{
	int listener = zsock_socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);

	if (listener < 0) {
		printk("oca-conformance: socket() failed, errno %d\n", errno);
		return -1;
	}

	struct sockaddr_in bound;

	(void)memset(&bound, 0, sizeof bound);
	bound.sin_family = AF_INET;
	bound.sin_port = htons(port);
	bound.sin_addr.s_addr = htonl(INADDR_ANY);

	if (zsock_bind(listener, (struct sockaddr *)&bound, sizeof bound) < 0) {
		printk("oca-conformance: bind() failed, errno %d\n", errno);
		zsock_close(listener);
		return -1;
	}
	if (zsock_listen(listener, MAX_LINKS) < 0) {
		printk("oca-conformance: listen() failed, errno %d\n", errno);
		zsock_close(listener);
		return -1;
	}
	return listener;
}

static void accept_one(int listener)
{
	int fd = zsock_accept(listener, NULL, NULL);

	if (fd < 0) {
		return;
	}

	int one = 1;

	int nodelay = zsock_setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
#ifdef CONFIG_OCA_CONFORMANCE_TIMING
	timing.nodelay_errors += nodelay < 0;
#else
	(void)nodelay;
#endif

	/* The session is minted here, at accept, so session numbers follow connection order.
	 * They are part of the golden trace's key, so this is not a free choice: the harness
	 * probes the port once before starting the oracle and that probe consumes session 1,
	 * exactly as it does on the host build. */
	uint32_t session = oca_session_open(now_ms());

	if (session == 0 || link_count == MAX_LINKS) {
		/* Full: accept and close at once, so the controller learns instead of
		 * hanging. */
		oca_session_close(session);
		zsock_close(fd);
		return;
	}
	links[link_count].session = session;
	links[link_count].fd = fd;
	link_count++;
}

static int serve(uint16_t port)
{
	int listener = listen_on(port);

	if (listener < 0) {
		return 1;
	}
	printk("oca-conformance: listening on 0.0.0.0:%u, %zu objects, %zu-byte session "
	       "buffers, %zu sessions\n",
	       (unsigned)port, OCA_OBJECT_COUNT, OCA_SESSION_BUFFER, OCA_MAX_SESSIONS);

	for (;;) {
		struct zsock_pollfd watched[1 + MAX_LINKS];
		size_t watched_links = link_count;

		watched[0].fd = listener;
		watched[0].events = ZSOCK_POLLIN;
		watched[0].revents = 0;
		for (size_t at = 0; at < watched_links; at++) {
			watched[at + 1].fd = links[at].fd;
			watched[at + 1].events = ZSOCK_POLLIN;
			watched[at + 1].revents = 0;
		}

#ifdef CONFIG_OCA_CONFORMANCE_TIMING
		uint64_t poll_start = wall_us();
#endif
		int ready = zsock_poll(watched, (int)(watched_links + 1), TICK_MS);

#ifdef CONFIG_OCA_CONFORMANCE_TIMING
		if (watched_links != 0) {
			measure(&timing.poll, poll_start);
		}
#endif
		if (ready < 0 && errno != EINTR) {
			printk("oca-conformance: poll() failed, errno %d\n", errno);
			break;
		}

		if (ready > 0 && (watched[0].revents & ZSOCK_POLLIN) != 0) {
			accept_one(listener);
		}

		/* Backwards, and only over what poll() actually watched: dropping a link moves
		 * the table's last entry into the hole, and going backwards means that entry
		 * has already been serviced. A link accept_one() added just now is not in
		 * `watched` at all, and is picked up on the next pass — at most TICK_MS
		 * later. */
		for (size_t at = watched_links; at-- > 0;) {
			if (at >= link_count) {
				continue;
			}
			short revents = watched[at + 1].revents;
			int disposition = OCA_OPEN;

			if ((revents & ZSOCK_POLLIN) != 0) {
				uint8_t chunk[READ_CHUNK];
#ifdef CONFIG_OCA_CONFORMANCE_TIMING
				uint64_t start = wall_us();
#endif
				ssize_t got = zsock_recv(links[at].fd, chunk, sizeof chunk, 0);

#ifdef CONFIG_OCA_CONFORMANCE_TIMING
				measure(&timing.recv, start);
#endif
				if (got > 0) {
#ifdef CONFIG_OCA_CONFORMANCE_TIMING
					start = wall_us();
#endif
					disposition = oca_feed(links[at].session, chunk,
							       (size_t)got, now_ms(), on_pdu);
#ifdef CONFIG_OCA_CONFORMANCE_TIMING
					measure(&timing.feed, start);
#endif
				} else if (got == 0 ||
					   (got < 0 && errno != EINTR && errno != EAGAIN)) {
					drop_link(at);
					continue;
				}
			} else if ((revents & (ZSOCK_POLLHUP | ZSOCK_POLLERR |
					       ZSOCK_POLLNVAL)) != 0) {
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

		/* Once per pass, after the deepest call of the pass has returned. Both print
		 * only when their number grows, so this is silent for nearly every pass and
		 * the console ends up carrying a monotone record whose last line is the
		 * answer. */
		report_margin();
		report_stack();
	}

	while (link_count > 0) {
		drop_link(link_count - 1);
	}
	zsock_close(listener);
	return 0;
}

/* ------------------------------------------------------------------------------------ */

int main(void)
{
	printk("oca-conformance: begin\n");

#ifdef CONFIG_OCA_CONFORMANCE_TRACE
	oca_trace(on_command);
	printk("oca-conformance: raw event log on this console, prefix `oca-trace: `\n");
#endif

	/* Before serve(), so that everything the device does — the first call in, which builds
	 * the object tree, included — happens below the paint point and is measured. */
	paint_stack();

	/* Never returns on its own; the harness stops the simulator with SIGTERM, which
	 * native_sim turns into a graceful exit that flushes the console. */
	int status = serve((uint16_t)CONFIG_OCA_CONFORMANCE_PORT);

	printk("oca-conformance: end rc=%d\n", status);

#ifdef CONFIG_ARCH_POSIX
	posix_exit(status);
#endif
	return status;
}
