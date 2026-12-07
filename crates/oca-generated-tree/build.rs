//! Generates the device trees this crate exposes.
//!
//! Fixtures for the supported device tree shapes:
//!
//! * `realistic.yaml` is the file `scripts/run-conformance.sh` spawns the host device from.
//!   Generating from *that* file, rather than from a copy kept next to this crate, is what
//!   makes `tests/seam.rs` a comparison of two builds of one device instead of two devices.
//! * `forced-buffers.yaml` states a `SESSION_BUFFER` below the derived size and
//!   acknowledges it. It is here so the acknowledged path is *compiled*, not merely
//!   asserted about: if the acknowledgement key ever stopped working, this build would
//!   fail.
//! * `backed-values.yaml` covers the numeric, text and structured value classes.
//! * `large-tree.yaml` exercises the generated buffers and tree at 3,003 objects.

fn main() {
    let descriptions = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let _unused = oca_codegen::emit_device_tree(
        descriptions.join("../oca-factory/examples/realistic.yaml"),
        "realistic.rs",
    );
    let _unused = oca_codegen::emit_device_tree(
        descriptions.join("tests/fixtures/forced-buffers.yaml"),
        "forced_buffers.rs",
    );
    let _unused = oca_codegen::emit_device_tree(
        descriptions.join("../oca-factory/examples/backed-values.yaml"),
        "backed_values.rs",
    );
    let _unused = oca_codegen::emit_device_tree(
        descriptions.join("../oca-factory/tests/fixtures/large-tree.yaml"),
        "large_tree.rs",
    );
}
