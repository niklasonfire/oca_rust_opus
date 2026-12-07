//! The acknowledged override, proven by compilation rather than by string matching.
//!
//! `crates/oca-codegen/tests/diagnostics.rs` asserts that the generator *writes*
//! `SESSION_BUFFER_FORCED: bool = true` when the description acknowledges an undersized
//! size. That is an assertion about a string. This file is the same claim about a program:
//! `tests/fixtures/forced-buffers.yaml` states a session buffer below its derived size,
//! `build.rs` generates from it, and the crate compiles — so if the acknowledgement key
//! ever stopped being honoured, this build would fail before any test ran.

use oca_generated_tree::forced_buffers;

#[test]
fn the_forced_constant_is_the_size_the_description_asked_for() {
    assert_eq!(forced_buffers::SESSION_BUFFER, 1024);
}

#[test]
fn the_forced_constant_is_marked_forced() {
    const { assert!(forced_buffers::SESSION_BUFFER_FORCED) }
}

/// The stated size is genuinely below what the object count implies — otherwise the fixture
/// would be proving nothing, and would keep passing if the derivation changed.
#[test]
fn the_forced_constant_is_below_its_derived_size() {
    let derived = oca_codegen::derive(forced_buffers::OBJECT_COUNT).session;
    assert!(forced_buffers::SESSION_BUFFER < derived);
}

/// Only the size the description stated is forced. The device buffer was never mentioned,
/// so it keeps its derived value and its unforced flag.
#[test]
fn the_unstated_constant_stays_derived() {
    let derived = oca_codegen::derive(forced_buffers::OBJECT_COUNT).device;
    assert_eq!(
        (
            forced_buffers::DEVICE_BUFFER,
            forced_buffers::DEVICE_BUFFER_FORCED
        ),
        (derived, false)
    );
}
