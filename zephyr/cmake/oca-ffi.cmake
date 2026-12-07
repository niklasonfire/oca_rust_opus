# Build the `oca-ffi` staticlib with cargo and hand it to Zephyr's link.
#
# Two applications need this — `oca-smoke` (issue #11, the canned exchange) and
# `oca-conformance` (issue #12, the oracle over TAP) — and the dependency list below is the
# one thing in either build that is silently wrong when it is wrong. Writing it twice would
# be writing the trap twice, so it lives here and both applications include it.
#
# Include after `find_package(Zephyr)` and `project()`, having optionally set:
#
#   OCA_FFI_CARGO_FEATURES   cargo features to add on top of --no-default-features
#                            (the shipping ABI). A list, e.g. "trace;panic-probe".
#
# Defines the IMPORTED library target `oca_ffi` and the custom target `oca_ffi_staticlib`.
# Link with `oca_ffi_link(app)`.

get_filename_component(OCA_REPO_ROOT "${CMAKE_CURRENT_LIST_DIR}/../.." ABSOLUTE)

# --- the Rust target triple, taken from the image rather than assumed -------------------
#
# ADR-0008 records `x86_64-unknown-linux-gnu` as "the triple native_sim needs". That is
# true of the 64-bit variant and false of the default board: `native_sim` builds a 32-bit
# x86 binary and `native_sim/native/64` builds a 64-bit one, and a staticlib built for the
# wrong one fails the link with "incompatible target". Deriving the triple from Zephyr's
# own CONFIG_64BIT means the board decides and this file cannot be wrong about it.
if(CONFIG_64BIT)
  set(OCA_RUST_TARGET "x86_64-unknown-linux-gnu")
else()
  set(OCA_RUST_TARGET "i686-unknown-linux-gnu")
endif()

# --- which library gets built ----------------------------------------------------------
#
# `--no-default-features` is the shipping ABI: five entry points, no allocator, no trace
# hook and no panic probe. Anything on top is a diagnostic build, and the caller has to ask
# for it by name so that the image which ships is never the image which was instrumented.
set(OCA_CARGO_ARGS build --locked -p oca-ffi --no-default-features)
foreach(feature IN LISTS OCA_FFI_CARGO_FEATURES)
  list(APPEND OCA_CARGO_ARGS --features ${feature})
endforeach()

# A target directory of this build's own. Sharing the workspace's would let a library
# built here with one feature set satisfy a build over there with another — the same class
# of silent staleness the DEPENDS list below exists to prevent, one level up.
set(OCA_CARGO_TARGET_DIR "${CMAKE_CURRENT_BINARY_DIR}/cargo")
set(OCA_STATICLIB "${OCA_CARGO_TARGET_DIR}/${OCA_RUST_TARGET}/debug/liboca_ffi.a")

# --- the dependency list, which is the whole trap ---------------------------------------
#
# CMake does not know that cargo has inputs. Without this list the custom command runs
# once, and every later build links whatever `.a` happens to be sitting there — a stale
# library, silently, and every result measured afterwards is a lie. cargo's own
# fingerprinting does not save us: it is never consulted, because the command is never
# re-run.
#
# The list is deliberately wider than oca-ffi's own sources. The staticlib contains all
# nine crates below it, the tree is generated at build time from a YAML description, and
# the toolchain file pins the compiler; any of those changing changes the library.
# CONFIGURE_DEPENDS re-globs at build time, so a newly added source file is picked up
# without a manual reconfigure.
file(GLOB_RECURSE OCA_RUST_SOURCES CONFIGURE_DEPENDS
     "${OCA_REPO_ROOT}/crates/*.rs"
     "${OCA_REPO_ROOT}/crates/*.toml"
     "${OCA_REPO_ROOT}/crates/oca-factory/examples/*.yaml")
list(APPEND OCA_RUST_SOURCES
     "${OCA_REPO_ROOT}/Cargo.toml"
     "${OCA_REPO_ROOT}/Cargo.lock"
     "${OCA_REPO_ROOT}/rust-toolchain.toml")

# Make the selected description both a Ninja dependency and a Cargo input.
if(OCA_DEVICE_YAML)
  get_filename_component(OCA_DEVICE_YAML "${OCA_DEVICE_YAML}" ABSOLUTE
                         BASE_DIR "${OCA_REPO_ROOT}")
  list(APPEND OCA_RUST_SOURCES "${OCA_DEVICE_YAML}")
  set(OCA_YAML_ENV "OCA_DEVICE_YAML=${OCA_DEVICE_YAML}")
else()
  set(OCA_YAML_ENV "--unset=OCA_DEVICE_YAML")
endif()

list(LENGTH OCA_RUST_SOURCES OCA_RUST_SOURCE_COUNT)
message(STATUS "oca-ffi: ${OCA_RUST_SOURCE_COUNT} Rust inputs tracked, target ${OCA_RUST_TARGET}")

add_custom_command(
  OUTPUT "${OCA_STATICLIB}"
  COMMAND ${CMAKE_COMMAND} -E env "${OCA_YAML_ENV}"
          "CARGO_TARGET_DIR=${OCA_CARGO_TARGET_DIR}"
          cargo ${OCA_CARGO_ARGS} --target ${OCA_RUST_TARGET}
  DEPENDS ${OCA_RUST_SOURCES}
  WORKING_DIRECTORY "${OCA_REPO_ROOT}"
  COMMENT "cargo build -p oca-ffi --target ${OCA_RUST_TARGET}"
  VERBATIM)

add_custom_target(oca_ffi_staticlib DEPENDS "${OCA_STATICLIB}")

add_library(oca_ffi STATIC IMPORTED GLOBAL)
set_target_properties(oca_ffi PROPERTIES IMPORTED_LOCATION "${OCA_STATICLIB}")
add_dependencies(oca_ffi oca_ffi_staticlib)

# `app` is an archive, so it has no link step of its own; the dependency and the library
# reach the final image through Zephyr's link. Both halves are needed: the interface link
# library puts the `.a` on the link line and makes the image depend on the file, and the
# explicit target dependency makes cargo run before anything tries to read it.
function(oca_ffi_link target)
  target_include_directories(${target} PRIVATE "${OCA_REPO_ROOT}/crates/oca-ffi/include")
  target_link_libraries(${target} PUBLIC oca_ffi)
  add_dependencies(${target} oca_ffi_staticlib)
endfunction()
