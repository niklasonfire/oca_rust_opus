//! What AES70.js's `tests/device.js` demands of any tree, applied to the generated one.
//!
//! The spec's conformance floor is not the real bar; `CONTEXT.md`'s "What the conformance
//! suite actually demands" is. Three of its clauses are properties of the *tree* rather than
//! of the runtime, which means a generator can break them and nothing else would notice
//! until a conformance run hours later:
//!
//! * every **ONo** at or above 4096 — the suite enforces the reserved boundary;
//! * every **Role** non-empty and unique among siblings, the empty one being the root
//!   block's alone;
//! * usable limits on writable value-plus-range properties. The suite sets these
//!   properties to their advertised minimum and maximum and checks both round-trips.
//!
//! `crates/oca-device/tests/unconfigured_bounds_round_trip.rs` asserts the third for a
//! hand-built device and `crates/oca-classes/tests/generated_classes.rs` for the classes in
//! isolation. This file is the same invariant for the third construction path ADR-0007
//! added.

mod common;

use std::collections::HashSet;

use common::with_generated_device;
use oca_codec::{Ocp1Command, Ocp1Parameters};
use oca_core::{DiscardEvents, SessionId};
use oca_types::{Handle, MethodId, ONo};

/// A session number no test shares, so a lock taken by one cannot gate another.
const SESSION: SessionId = SessionId::new(1);

#[test]
fn every_application_object_is_outside_the_reserved_range() {
    let reserved = with_generated_device(|device| {
        device
            .tree()
            .topology()
            .nodes()
            .iter()
            .filter(|node| !node.is_manager() && !node.is_root_block())
            .map(|node| node.object_number())
            .filter(|ono| ono.get() < 4096)
            .collect::<Vec<ONo>>()
    });
    assert_eq!(reserved, Vec::new(), "the suite rejects a tree with these");
}

#[test]
fn only_the_root_block_has_an_empty_role() {
    let empty = with_generated_device(|device| {
        device
            .tree()
            .topology()
            .nodes()
            .iter()
            .filter(|node| node.role().is_empty() && !node.is_root_block())
            .map(|node| node.object_number())
            .collect::<Vec<ONo>>()
    });
    assert_eq!(empty, Vec::new());
}

#[test]
fn no_two_siblings_share_a_role() {
    let duplicates = with_generated_device(|device| {
        let topology = device.tree().topology();
        let mut seen: HashSet<(u32, String)> = HashSet::new();
        topology
            .nodes()
            .iter()
            .filter(|node| !seen.insert((node.owner().get(), node.role().as_str().to_owned())))
            .map(|node| node.object_number())
            .collect::<Vec<ONo>>()
    });
    assert_eq!(duplicates, Vec::new());
}

/// Value-plus-range getters advertise the property's limits. A fixed property reports
/// its value as both limits.
///
/// The three values share a type, so they share an encoded length, and the last third of the
/// response is the maximum against the middle third's minimum. Comparing the bytes rather
/// than decoding them is what lets one assertion cover `u16` positions, `f32` readings and
/// every dynamics parameter without a decoder per type.
#[test]
fn only_fixed_midpoint_gain_getters_report_equal_limits() {
    let (checked, degenerate) = with_generated_device(|device| {
        let onos: Vec<ONo> = device
            .tree()
            .topology()
            .nodes()
            .iter()
            .map(|node| node.object_number())
            .collect();

        let mut checked = 0_usize;
        let mut degenerate = Vec::new();
        for ono in onos {
            let getters = device
                .tree()
                .topology()
                .get(ono)
                .expect("the ONo came from this topology")
                .class()
                .lineage()
                .flat_map(|class| class.properties)
                .filter_map(|property| property.getter)
                .collect::<Vec<_>>();

            for getter in getters {
                let mut scratch = [0u8; 256];
                let mut parameters = Vec::new();
                let command =
                    Ocp1Command::new(true, Handle::new(1), ono, getter, Ocp1Parameters::EMPTY);
                let outcome = device
                    .tree_mut()
                    .dispatch(
                        SESSION,
                        &command,
                        &mut DiscardEvents,
                        &mut scratch,
                        &mut parameters,
                    )
                    .completed()
                    .unwrap();
                if !outcome.is_ok() || outcome.param_count != 3 || parameters.len() % 3 != 0 {
                    continue;
                }
                checked += 1;
                let width = parameters.len() / 3;
                if parameters[width..width * 2] == parameters[width * 2..] {
                    degenerate.push((ono, getter));
                }
            }
        }
        (checked, degenerate)
    });

    // Four switches, two sensors, three gains, eight compressor parameters, and two
    // Position and two MidpointGain getters on the Pan Balance controls.
    // The compressor's Threshold response uses OcaDBr for the value and f32 for the bounds.
    assert_eq!(checked, 21, "value-plus-range getters reached");
    assert_eq!(
        degenerate,
        [
            (ONo::new(5005), MethodId::new(4, 3)),
            (ONo::new(5006), MethodId::new(4, 3))
        ],
        "only GetMidpointGain reports equal limits"
    );
}
