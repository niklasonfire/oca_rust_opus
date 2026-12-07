# oca-smoke — a Zephyr application that links the `oca-ffi` staticlib and runs the canned
# exchange on the simulator (issue #11).
#
# There is no network here on purpose. This build answers three questions that would
# otherwise be answered simultaneously, and confusingly, inside a TCP test:
#
#   1. does the Rust target triple match what the Zephyr image is built as,
#   2. do the Rust staticlib and the image agree about libc,
#   3. does a Rust panic reach Zephyr's fatal-error path?
#
# A failure here names which one. See docs/dev/zephyr-smoke.md.

cmake_minimum_required(VERSION 3.20.0)

find_package(Zephyr REQUIRED HINTS $ENV{ZEPHYR_BASE})
project(oca_smoke LANGUAGES C)

get_filename_component(OCA_REPO_ROOT "${CMAKE_CURRENT_LIST_DIR}/../.." ABSOLUTE)

# The staticlib, its target triple and its dependency list: shared with oca-conformance,
# because getting the DEPENDS list wrong is silent and writing it twice would be writing
# the trap twice. The panic probe is an entry point that exists only to be crashed on
# purpose, and it is behind a Kconfig option so that the image which proves the fatal-error
# path is a different image from the one that produces PDUs.
if(CONFIG_OCA_SMOKE_PANIC_PROBE)
  set(OCA_FFI_CARGO_FEATURES panic-probe)
endif()
include("${CMAKE_CURRENT_LIST_DIR}/../cmake/oca-ffi.cmake")

# --- the application --------------------------------------------------------------------

target_sources(app PRIVATE
  src/main.c
  "${OCA_REPO_ROOT}/crates/oca-ffi/canned/oca_canned.c")

target_include_directories(app PRIVATE "${OCA_REPO_ROOT}/crates/oca-ffi/canned")

if(CONFIG_OCA_SMOKE_PANIC_PROBE)
  target_compile_definitions(app PRIVATE OCA_FFI_PANIC_PROBE)
endif()

oca_ffi_link(app)
