/*
 * oca-smoke — the Zephyr side of issue #11.
 *
 * Runs the canned exchange from crates/oca-ffi/canned/ and prints every PDU the Device
 * answers with. No sockets, no wall clock, no oracle: the input is a fixed byte vector and
 * the clock is a table of constants, so the output is a function of the build alone. It is
 * compared against tests/golden/canned-pdus.txt, which the same exchange produces on the
 * host through `oca-host --canned`.
 *
 * What a failure means here is the point of the exercise. This image proves, in order:
 * that the Rust staticlib links against the Zephyr image at all (the triple), that the two
 * agree about libc (memcpy, memset, abort resolve and behave), and — in the build with
 * CONFIG_OCA_SMOKE_PANIC_PROBE — that a Rust panic lands in Zephyr's fatal-error handler.
 * Any of the three failing inside a network test would look like a protocol bug.
 */

#include <stdlib.h>

#include <zephyr/kernel.h>
#include <zephyr/sys/printk.h>

#ifdef CONFIG_ARCH_POSIX
/* native_sim's "stop the simulator" call, from the SoC's board interface. A batch run has
 * to end: Zephyr's main thread returning only puts the system in its idle loop, and on a
 * simulator that means a process that never exits and — because its stdout is a pipe, not
 * a terminal — never flushes what it printed. */
#include <posix_board_if.h>
#endif

#include "oca_canned.h"

#ifdef CONFIG_OCA_SMOKE_PANIC_PROBE
#include "oca_ffi.h"
#endif

/*
 * Where a panic inside the Rust library ends up.
 *
 * The seam's #[panic_handler] calls abort(), and ADR-0006 assumed the RTOS's libc would
 * provide one that reaches the fatal-error handler. On an embedded libc it does:
 * CONFIG_COMMON_LIBC_ABORT compiles Zephyr's own abort(), which calls k_panic(). native_sim
 * is not an embedded libc — Zephyr defaults CONFIG_EXTERNAL_LIBC=y for a NATIVE_BUILD and
 * lib/libc/common is not compiled at all — so abort() would be the host glibc's, the
 * process would die by SIGABRT, and Zephyr would never hear about it.
 *
 * The port supplies it, which is exactly the split ADR-0006 chose: everything below
 * Transmit is a C file, and where a fatal error goes is the host's decision, not the
 * library's. This definition is in the image's own objects, so it satisfies the archive's
 * undefined reference before the host libc is ever consulted.
 */
FUNC_NORETURN void abort(void)
{
	printk("oca-smoke: abort() from the Rust panic handler\n");
	k_panic();
	CODE_UNREACHABLE;
}

/* The one line that differs between this host and the C program on the build machine. */
static void print(const char *text)
{
	printk("%s", text);
}

int main(void)
{
	printk("oca-smoke: begin\n");

	int rc = oca_canned_run(print);

	printk("oca-smoke: canned rc=%d\n", rc);

#ifdef CONFIG_OCA_SMOKE_PANIC_PROBE
	/* Deliberate. The next thing on the console should be Zephyr's fatal-error banner,
	 * and this thread should not come back. */
	printk("oca-smoke: calling oca_panic_probe()\n");
	oca_panic_probe();
	printk("oca-smoke: BUG oca_panic_probe returned\n");
#endif

	printk("oca-smoke: end rc=%d\n", rc);

#ifdef CONFIG_ARCH_POSIX
	posix_exit(rc);
#endif
	return rc;
}
