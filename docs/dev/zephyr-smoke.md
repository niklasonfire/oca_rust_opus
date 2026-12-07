# Zephyr links the staticlib: the canned exchange on the simulator

ADR-0006 puts the line between Rust and the RTOS at a `staticlib` behind a C ABI, and
`docs/dev/embedded-seam.md` records that seam proved against the oracle on the build
machine. This is the next step and deliberately the smallest one: a **Zephyr application**
that links the same archive, runs on `native_sim`, and answers a fixed byte vector with the
PDUs the host build answers it with.

```bash
scripts/run-zephyr-smoke.sh        # the whole proof, inside the pinned container
```

No sockets, no wall clock, no oracle. That is the point. Three assumptions were unverified
before this ran, and inside a TCP test they would have been tested simultaneously:

1. **the Rust target triple** — does the archive match what the image is built as;
2. **libc** — do the archive and the image agree about `memcpy`, `abort` and friends;
3. **the panic path** — does a Rust panic reach Zephyr's fatal-error handling.

A failure here names which one. A failure inside a network test would not.

## What is built

| Piece | Where |
| --- | --- |
| The **canned exchange** — the fixed vector, the fake clock, the printing | `crates/oca-ffi/canned/oca_canned.c`, `.h` |
| The Zephyr application | `zephyr/oca-smoke/` — `CMakeLists.txt`, `Kconfig`, `prj.conf`, `src/main.c` |
| The staticlib glue and its dependency list | `zephyr/cmake/oca-ffi.cmake`, shared with `zephyr/oca-conformance` |
| The same exchange on the build machine | `oca-host --canned` (`crates/oca-ffi/host/oca-host.c`) |
| The known-good vector | `tests/golden/canned-pdus.txt` |
| The deliberate panic | `oca_panic_probe()`, behind the `panic-probe` cargo feature |
| The harness | `scripts/run-zephyr-smoke.sh` |
| Zephyr itself | baked into the pinned image; see `docs/dev/zephyr-container.md` |

The exchange is written once and run by two hosts. The Zephyr application and the host C
program differ in one function — `printk` against `fputs` — so a difference in the output is
a difference between the two *builds*, never between two hand-copied test vectors.

## The exchange

A single session, opened at a made-up `now_ms`, fed eleven slices of a fixed byte vector at
made-up timestamps, then ticked four times. It is small, and every part of it is there
because something can go wrong in it:

| What arrives | Why it is in the vector |
| --- | --- |
| A controller **KeepAlive** | The device must answer one before a controller sends anything. |
| `GetClassIdentification` on the root block | The shortest possible command/response round trip. |
| `GetMembers` on the root block, **split across two feeds** | The longest response in the run, arriving fragmented — the framer's job, and the normal case on a TCP stream. |
| `GetRole` and `GetPosition`, **two whole PDUs in one feed** | The other half of arbitrary fragmentation. |
| `AddSubscription2`, then `SetPosition` | Provokes an `Ocp1Notification2`, so the fan-out path is covered, and the notification is emitted *before* the response — an ordering the comparison keeps. |
| `GetPosition` again | The written value has to still be there, which is a claim about the statics in `.bss` surviving between two calls in. |
| A command to an **ONo** that does not exist | The error path answers rather than dropping the command. |
| Two commands batched in one PDU | AES70.js batches; a device that handles one message per PDU passes every single-command test and then fails on a real controller. |
| Ticks inside and outside the dead-peer window | The only timing behaviour a fake clock can pin down, and the one ADR-0008 warns gets tested by accident. |

The output is one line per call and one per PDU, and it is compared literally:

```text
feed set-position-4097 t=1500 bytes=29
pdu 1 3b00040000001d0500010000001400001001000100010000040001000201
pdu 1 3b0004000000130300010000000a000000060000
  -> 0
```

`tests/golden/canned-pdus.txt` is that output, produced by the host build. Both builds must
reproduce it byte for byte — a literal comparison, not the multiset rule ADR-0008 needs for
the oracle, because nothing here is randomised: no controller chooses handles, no clock
runs, and no TCP stack decides where to cut.

## Exit codes

| Scenario | `scripts/run-zephyr-smoke.sh` |
| --- | --- |
| Everything passed | `0` |
| Setup failed (no docker, no Zephyr tree, no binary produced) | `1` |
| The PDUs do not match the known-good vector | `2` |
| The CMake dependency list is not real — a stale library can be linked | `3` |
| A deliberate panic did not reach Zephyr's fatal-error path | `4` |

## What the three questions turned out to be

### The triple is a property of the board, not of the simulator

ADR-0008 recorded, from issue #9, that "the Rust target triple `native_sim` needs is
`x86_64-unknown-linux-gnu`". That is true of one board variant and false of the default one:

| Board | Image | Rust target |
| --- | --- | --- |
| `native_sim` | 32-bit x86 | `i686-unknown-linux-gnu` |
| `native_sim/native/64` | 64-bit x86 | `x86_64-unknown-linux-gnu` |

Both were built and both produce the same canned output. `zephyr/oca-smoke/CMakeLists.txt`
reads Zephyr's own `CONFIG_64BIT` and picks, so the board decides and the build file cannot
be wrong about it; the container installs both targets. The harness defaults to
`native_sim/native/64` and `--board native_sim` runs the other.

### The libc answer is "the same one", and that has a sting

`native_sim` is a `NATIVE_BUILD`, and Zephyr's `LIBC_IMPLEMENTATION` choice defaults to
`CONFIG_EXTERNAL_LIBC` for those — `lib/libc/common` is not compiled at all. So the
staticlib and the image agree about libc for the strongest possible reason: **both use the
host's glibc**. `memcpy`, `memset`, `memmove`, `memcmp`, `bcmp` and `fma` resolved with no
extra link flags, and the archive's own `rust_eh_personality` was accepted.

The sting is that `abort()` is the host's too, which is the next question.

### A panic reaches the fatal-error handler because the port sends it there

ADR-0006 says the `#[panic_handler]` "routes to Zephyr's fatal-error path" through
`abort()`. On an embedded libc that is exactly what happens — `CONFIG_COMMON_LIBC_ABORT`
compiles an `abort()` that calls `k_panic()`. On `native_sim` it is not: with the host libc
in play, a panic would raise `SIGABRT` and the process would die without Zephyr noticing.

`zephyr/oca-smoke/src/main.c` therefore defines `abort()` itself:

```c
FUNC_NORETURN void abort(void)
{
	printk("oca-smoke: abort() from the Rust panic handler\n");
	k_panic();
	CODE_UNREACHABLE;
}
```

That is not a workaround. Where a fatal error goes belongs to the C side, exactly like the
loop, the sockets and the clock — and a FreeRTOS port will answer it differently again. What
the probe image prints:

```text
oca-smoke: calling oca_panic_probe()
oca-smoke: abort() from the Rust panic handler
E: >>> ZEPHYR FATAL ERROR 4: Kernel panic on CPU 0
E: Halting system
Exiting due to fatal error
```

…and exits 1. The harness fails if the image exits 0, if `oca_panic_probe()` returns, or if
nothing on the console names a fatal error.

## Three more things this build settled

* **The base image ships no Zephyr source tree.** `docker/zephyr-build/Dockerfile` clones
  `zephyr` at `v4.4.2`, shallow, as a west workspace, and runs **no** `west update`: a
  `native_sim` application that uses the kernel and `printk` needs no module, and
  `scripts/zephyr_module.py` skips a project whose directory is absent rather than failing.
  A later ticket that needs one adds `west update <project>` for that project, by name.
* **`CONFIG_HEAP_MEM_POOL_SIZE=0` holds on a real image**, which is the run-time half of the
  gate `scripts/check-no-allocator.sh` enforces at link time.
* **The stack figure cannot be measured here.** Zephyr's thread analyzer
  `depends on !ARCH_POSIX`, and `native_sim` runs Zephyr threads on host pthread stacks — a
  `CONFIG_MAIN_STACK_SIZE` of 2 KiB also ran clean. `prj.conf` sets 32 KiB as headroom and
  says so. What is known is the shape: the largest single stack frame in the debug archive is
  4 KiB, several are near 3 KiB, and the tree is built through nested frames on the first
  call in. A hardware port has to measure it. **Issue #13 later measured it anyway**, on
  `oca-conformance` rather than here, by painting and scanning the host pthread stack the
  thread really runs on: 20 952 bytes, reached on the first call in. That number is x86-64's,
  so the sentence above still stands for hardware.

## The trap: CMake does not track Rust sources

`add_custom_command` runs when one of its `DEPENDS` is newer than its `OUTPUT`, and cargo's
own fingerprinting is never consulted, because the command is never re-run. So a dependency
list that is missing something does not produce an error. It produces a **stale
`liboca_ffi.a`, linked silently**, and every result measured afterwards is a claim about a
library nobody rebuilt.

`zephyr/cmake/oca-ffi.cmake` therefore globs, with `CONFIGURE_DEPENDS` so that new files are
picked up without a manual reconfigure. (It started life inside this application's
`CMakeLists.txt` and moved out when issue #12 added a second application: writing this list
twice would be writing the trap twice.) What it covers:

* every `.rs` and every `Cargo.toml` under `crates/` — the archive contains all ten crates,
  not only `oca-ffi`;
* `crates/oca-factory/examples/*.yaml` — the **generated tree** is emitted from a device
  description at build time, so the description is a source of the library;
* the workspace `Cargo.toml`, `Cargo.lock` and `rust-toolchain.toml`.

The harness does not take the list on trust. It rebuilds three times: untouched, after
touching a crate three levels below `oca-ffi`, and after an edit that changes an exported
constant — the last one is read back off the simulator's console, so a stale library is not
merely suspected but seen.

## The panic probe

The library's `#[panic_handler]` calls `abort()`. Whether that reaches an RTOS's
fatal-error handler, returns, or does something undefined is not a thing to assume, so
`oca-ffi` carries `oca_panic_probe()` behind the non-default `panic-probe` cargo feature and
`zephyr/oca-smoke` calls it under `CONFIG_OCA_SMOKE_PANIC_PROBE`. Two images: the one that
answers PDUs and the one built to crash. The shipping ABI is unchanged.
