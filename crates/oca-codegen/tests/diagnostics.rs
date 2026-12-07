//! What the generator refuses, and what it says when it does.
//!
//! Every failure here reaches a developer as a Cargo panic from a build script, which is a
//! worse reading environment than a terminal the tool was invoked in. That makes the exact
//! text load-bearing rather than cosmetic, and it is why these are assertions on messages
//! rather than on `is_err()`.

use oca_codegen::{generate_from_path, generate_from_yaml_str, CodegenError};
use oca_factory::DeviceSpec;

fn example(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../oca-factory/examples")
        .join(name)
}

/// ADR-0007: "a tree that `oca-factory` rejects at run time must fail the build, not fail
/// the oracle" — and it must fail it saying the same thing, because a second wording is a
/// second validator's worth of drift waiting to happen.
#[test]
fn a_rejected_description_fails_with_the_factorys_own_diagnostic() {
    let factory = DeviceSpec::from_path(example("invalid.yaml"))
        .expect_err("invalid.yaml is deliberately broken");
    let generator =
        generate_from_path(example("invalid.yaml")).expect_err("the generator rejects it too");
    assert_eq!(generator.to_string(), factory.to_string());
}

#[test]
fn a_valid_description_generates() {
    let source = generate_from_path(example("minimal.yaml")).expect("minimal.yaml is valid");
    assert!(source.contains("pub const OBJECT_COUNT: usize = 4;"));
}

#[test]
fn a_device_message_is_carried_into_the_generated_tree() {
    let source = generate_from_yaml_str("device:\n  message: Ready to serve").unwrap();
    assert!(
        source.contains("object.message = oca_classes::storage::Text::new(\"Ready to serve\");")
    );
}

/// One switch: four objects, whose derived `SESSION_BUFFER` is well above 512 bytes.
const UNDERSIZED: &str = "
buffers:
  session: 512
objects:
  - role: Switch
    class: OcaSwitch
";

/// The same description, with the acknowledgement key ADR-0007 requires.
const FORCED: &str = "
buffers:
  session: 512
  accept_undersized: true
objects:
  - role: Switch
    class: OcaSwitch
";

#[test]
fn an_undersized_override_names_the_derived_value() {
    let error = generate_from_yaml_str(UNDERSIZED).expect_err("512 bytes is below the derivation");
    let derived = oca_codegen::derive(4).session;
    assert!(error.to_string().contains(&derived.to_string()), "{error}");
}

#[test]
fn an_undersized_override_names_the_key_that_would_allow_it() {
    let error = generate_from_yaml_str(UNDERSIZED).expect_err("512 bytes is below the derivation");
    assert!(
        error.to_string().contains("buffers.accept_undersized"),
        "{error}"
    );
}

#[test]
fn an_undersized_override_is_reported_against_the_right_constant() {
    let error = generate_from_yaml_str(UNDERSIZED).expect_err("512 bytes is below the derivation");
    assert!(
        matches!(
            error,
            CodegenError::UndersizedBuffer {
                kind: oca_codegen::BufferKind::Session,
                stated: 512,
                objects: 4,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn the_acknowledgement_key_lets_the_undersized_value_through() {
    let source = generate_from_yaml_str(FORCED).expect("the risk was acknowledged");
    assert!(source.contains("pub const SESSION_BUFFER: usize = 512;"));
}

#[test]
fn a_forced_constant_says_so() {
    let source = generate_from_yaml_str(FORCED).expect("the risk was acknowledged");
    assert!(source.contains("pub const SESSION_BUFFER_FORCED: bool = true;"));
}

/// Forcing one constant must not quietly force the other: the acknowledgement key is about
/// the sizes the description states, not a licence over both buffers.
#[test]
fn forcing_one_constant_leaves_the_other_derived() {
    let source = generate_from_yaml_str(FORCED).expect("the risk was acknowledged");
    assert!(source.contains("pub const DEVICE_BUFFER_FORCED: bool = false;"));
}
