//! ONo auto-assignment: starts at 4096, is deterministic, and never collides with an
//! explicit ONo — including one declared *after* the object being auto-assigned, which is
//! the case that would break a single-pass assignment strategy.

use oca_factory::DeviceSpec;

fn onos(yaml: &str) -> Vec<u32> {
    DeviceSpec::from_yaml_str(yaml)
        .unwrap_or_else(|err| panic!("expected valid YAML: {err}"))
        .objects
        .iter()
        .map(|object| object.ono)
        .collect()
}

#[test]
fn starts_at_4096_and_increments_in_declaration_order() {
    assert_eq!(
        onos(
            r#"
objects:
  - role: A
    class: OcaSwitch
  - role: B
    class: OcaSwitch
  - role: C
    class: OcaSwitch
"#
        ),
        vec![4096, 4097, 4098]
    );
}

#[test]
fn skips_an_explicit_ono_declared_earlier_in_the_file() {
    assert_eq!(
        onos(
            r#"
objects:
  - role: Pinned
    class: OcaSwitch
    ono: 4096
  - role: Auto
    class: OcaSwitch
"#
        ),
        vec![4096, 4097]
    );
}

#[test]
fn skips_an_explicit_ono_declared_later_in_the_file() {
    // `Auto` is written first but must not claim 4096, because `Pinned` — declared
    // afterwards — explicitly reserves it. This only works if every explicit ONo is
    // collected before any auto-assignment happens.
    assert_eq!(
        onos(
            r#"
objects:
  - role: Auto
    class: OcaSwitch
  - role: Pinned
    class: OcaSwitch
    ono: 4096
"#
        ),
        vec![4097, 4096]
    );
}

#[test]
fn skips_every_explicit_ono_scattered_through_the_file() {
    // A=4098 (explicit) and C=4096 (explicit) are both reserved by the first pass before
    // any auto-assignment runs, so B — auto-assigned first, with cursor starting at 4096
    // — must skip straight past 4096 (reserved by C) to 4097. D then skips past 4098
    // (reserved by A) to 4099, and E takes the next free number, 4100.
    assert_eq!(
        onos(
            r#"
objects:
  - role: A
    class: OcaSwitch
    ono: 4098
  - role: B
    class: OcaSwitch
  - role: C
    class: OcaSwitch
    ono: 4096
  - role: D
    class: OcaSwitch
  - role: E
    class: OcaSwitch
"#
        ),
        vec![4098, 4097, 4096, 4099, 4100]
    );
}

#[test]
fn assignment_is_deterministic_across_runs() {
    let yaml = r#"
objects:
  - role: A
    class: OcaSwitch
  - role: Nested
    class: OcaBlock
    objects:
      - role: Inner
        class: OcaTemperatureSensor
  - role: B
    class: OcaSwitch
    ono: 4200
  - role: C
    class: OcaSwitch
"#;
    assert_eq!(onos(yaml), onos(yaml));
}

#[test]
fn auto_assigned_onos_are_never_reused_within_the_whole_tree() {
    let spec = DeviceSpec::from_yaml_str(
        r#"
objects:
  - role: Parent
    class: OcaBlock
    objects:
      - role: Child A
        class: OcaSwitch
      - role: Child B
        class: OcaSwitch
        ono: 4097
      - role: Child C
        class: OcaSwitch
  - role: Sibling
    class: OcaTemperatureSensor
"#,
    )
    .expect("valid YAML");

    fn collect(objects: &[oca_factory::ObjectSpec], out: &mut Vec<u32>) {
        for object in objects {
            out.push(object.ono);
            if let oca_factory::ObjectClass::Block(block) = &object.class {
                collect(&block.objects, out);
            }
        }
    }
    let mut all = Vec::new();
    collect(&spec.objects, &mut all);
    let mut sorted = all.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(all.len(), sorted.len(), "duplicate ONo in {all:?}");
    assert!(all.iter().all(|&ono| ono >= 4096));
}
