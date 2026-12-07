//! The Rust configuration API for generated fixed properties.

use oca_classes::OcaPanBalance;
use oca_core::Role;
use oca_types::{ONo, ONO_ROOT_BLOCK};

fn pan_balance() -> OcaPanBalance {
    OcaPanBalance::new(
        ONo::new(4096),
        Role::new("Pan Balance"),
        ONO_ROOT_BLOCK,
        true,
    )
}

#[test]
fn midpoint_gain_accessor_reports_default_and_configured_values() {
    let pan = pan_balance();
    assert_eq!(pan.midpoint_gain(), -3.0);
    assert_eq!(pan.with_midpoint_gain(-4.5).midpoint_gain(), -4.5);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "MidpointGain must be finite")]
fn midpoint_gain_builder_debug_asserts_on_nan() {
    let _ = pan_balance().with_midpoint_gain(f32::NAN);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "MidpointGain must be finite")]
fn midpoint_gain_builder_debug_asserts_on_infinity() {
    let _ = pan_balance().with_midpoint_gain(f32::INFINITY);
}
