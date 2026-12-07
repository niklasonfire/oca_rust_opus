#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![no_std]
//! Device trees generated from YAML at build time — Seam 2's other half.
//!
//! Nothing here is written by hand. `build.rs` runs `oca-codegen` over device
//! descriptions and this crate compiles the result, which is the only way to find out
//! whether generated code is *code*: a generator with a test suite but no consumer proves
//! its output is a string, not that it builds a device.
//!
//! `#![no_std]` and no allocator, deliberately. ADR-0006's target holds one of these in a
//! `static` on a device with neither, so a dependency that quietly needs a heap has to be
//! caught here rather than at link time on the target.
//!
//! The equivalence itself is asserted in `tests/seam.rs`: one description, built once
//! through `oca-factory` at run time and once from the code below, compared object by
//! object and property by property. It needs no container and no Node, and it runs in about
//! a second — which is the whole reason ADR-0007 put a seam here.

/// The tree generated from `crates/oca-factory/examples/realistic.yaml`.
///
/// The same file `scripts/run-conformance.sh` spawns the host device from, so the tree
/// below is the tree the oracle sees — not a copy of it that could drift.
pub mod realistic {
    include!(concat!(env!("OUT_DIR"), "/realistic.rs"));
}

/// The tree generated from `tests/fixtures/forced-buffers.yaml`.
///
/// Its `SESSION_BUFFER` is below the derived size, forced by the description's
/// acknowledgement key. That this module compiles at all is half the proof; `SESSION_BUFFER_FORCED`
/// being `true` is the other half.
pub mod forced_buffers {
    include!(concat!(env!("OUT_DIR"), "/forced_buffers.rs"));
}

/// The tree generated from `crates/oca-factory/examples/backed-values.yaml`.
pub mod backed_values {
    include!(concat!(env!("OUT_DIR"), "/backed_values.rs"));
}
