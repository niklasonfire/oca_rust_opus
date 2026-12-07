# oca-conformance — the Zephyr application the AES70.js oracle runs against (issue #12).
#
# The thing the whole spec exists for: an OCP.1 **Device** answering an unmodifiable
# controller over Zephyr's own TCP/IP stack, on a TAP interface, in real time. The C in
# here is the shim ADR-0006 reserved for the port — the loop, the sockets and the clock —
# and it is deliberately the same program as `crates/oca-ffi/host/oca-host.c` with the
# host's `poll`/`recv`/`send` replaced by Zephyr's.
#
# See docs/dev/zephyr-conformance.md.

cmake_minimum_required(VERSION 3.20.0)

find_package(Zephyr REQUIRED HINTS $ENV{ZEPHYR_BASE})
project(oca_conformance LANGUAGES C)

# The staticlib, its target triple and its dependency list — shared with oca-smoke.
#
# `trace` adds the sixth entry point ADR-0006's amendment describes: a hook that reports
# every dispatched command, which together with the PDUs the transmit callback already
# hands us is the **raw event log** the golden trace is normalised from. It is not part of
# the shipping ABI, so the image that carries it is asked for by name.
if(CONFIG_OCA_CONFORMANCE_TRACE)
  set(OCA_FFI_CARGO_FEATURES trace)
endif()
include("${CMAKE_CURRENT_LIST_DIR}/../cmake/oca-ffi.cmake")

target_sources(app PRIVATE src/main.c)

if(CONFIG_OCA_CONFORMANCE_TRACE)
  target_compile_definitions(app PRIVATE OCA_FFI_TRACE)
endif()

oca_ffi_link(app)
