//! Generates the selected Device, defaulting to the description used for the golden trace.

use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=OCA_DEVICE_YAML");
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let yaml = env::var_os("OCA_DEVICE_YAML").map_or_else(
        || repo.join("crates/oca-factory/examples/realistic.yaml"),
        |path| repo.join(path),
    );
    let _unused = oca_codegen::emit_device_tree_for_ffi(yaml, "device_tree.rs");
}
