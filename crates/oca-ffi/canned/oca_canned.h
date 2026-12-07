/*
 * oca_canned.h — one fixed byte vector, one fake clock, and the PDUs they provoke.
 *
 * Issue #11. This is the smallest thing that can tell you whether the Rust staticlib and
 * its host agree about being a program: no sockets, no wall clock, no oracle. A canned
 * stream of OCP.1 bytes goes into oca_feed() at made-up timestamps, and every PDU the
 * Device answers with is printed as hex. The output is compared against a committed
 * known-good vector (tests/golden/canned-pdus.txt).
 *
 * It is deliberately shared between two hosts:
 *
 *   * `oca-host --canned` on the build machine, which is where the known-good vector is
 *     produced from;
 *   * the Zephyr application in zephyr/oca-smoke, which runs it on the simulator.
 *
 * One definition of the exchange, two hosts — so a difference in the output is a
 * difference between the two *builds*, never between two hand-copied test vectors.
 *
 * Nothing here allocates, nothing here formats through printf, and nothing here needs a
 * clock: the timestamps are constants in the table below. `printk` and `fputs` are both
 * satisfied by the one-argument printer this takes.
 */

#ifndef OCA_CANNED_H
#define OCA_CANNED_H

#ifdef __cplusplus
extern "C" {
#endif

/*
 * Where the run's output goes. Called with a NUL-terminated fragment of a line and no
 * newline of its own; newlines are in the text. One call never spans two lines, so a
 * host whose print routine is line-buffered (Zephyr's printk) stays readable.
 */
typedef void (*oca_canned_print_fn)(const char *text);

/*
 * Drives the canned exchange and prints what came back.
 *
 * Returns 0 when the run had the shape it is supposed to have — the session opened, every
 * feed kept the connection open, and the last tick reported the peer dead. A non-zero
 * return names the step that broke it and is printed as well, so a host can exit non-zero
 * without parsing. The bytes themselves are *not* checked here: that is the golden file's
 * job, and keeping the comparison outside means this file has no expectations baked into
 * it that could drift from the committed vector.
 */
int oca_canned_run(oca_canned_print_fn print);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* OCA_CANNED_H */
