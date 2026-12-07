# Reference inputs and licensing

## Build and conformance sources

Normal builds use the checked-in Rust sources. The model tables retain the
wire-level facts used by the Stack. Their regeneration starts from the
[AES70-2 and AES70-3 normative Annex A files](https://ocaalliance.github.io/aes70.html).
The extractors select the required type names, wire widths, field order,
class IDs, numbered members and signatures. Keep the two source documents
in the ignored `.reference/` directory.

Rust conformance vectors record encoder output. The Zephyr harness uses
[AES70.js](https://github.com/DeutscheSoft/AES70.js#license), licensed GPLv2,
as a separate test controller over TCP.

## Regenerate the models

Use the
[Part 2](https://github.com/OCAAlliance/ocaalliance.github.io/blob/8026cc50a0b2d08298d70d8ea141174f3545f087/downloads/AES70-2-2024-AnnexA.xmi)
and
[Part 3](https://github.com/OCAAlliance/ocaalliance.github.io/blob/8026cc50a0b2d08298d70d8ea141174f3545f087/downloads/AES70-3-2024-AnnexA.xmi)
Annex A files from the pinned OCA Alliance Techsite commit
`8026cc50a0b2d08298d70d8ea141174f3545f087`. Verify the local copies before
regenerating.

```sh
sha256sum --check <<'EOF'
d1063a30d4cc0f069772bf5f0fca5579bf9b6cd6b280e897e0ab260dadf634e8  .reference/AES70-2-2024-AnnexA.xmi
dc99badd9df9967fa986f2c88c46135efbf5274c82303ee012eb0fb7b2240682  .reference/AES70-3-2024-AnnexA.xmi
EOF
python3 tools/extract_datatypes.py --occ .reference/AES70-2-2024-AnnexA.xmi --ocp .reference/AES70-3-2024-AnnexA.xmi
python3 tools/extract_class_model.py .reference/AES70-2-2024-AnnexA.xmi
python3 tools/generate_types.py
python3 tools/generate_classes.py
```

In a clean checkout at the reviewed revision, rerunning these commands
should produce no diff. See [ADR 0002](../adr/0002-classid-source-of-truth.md)
for the historical controller compatibility decisions.

The regenerated class table covers 119 classes. Fourteen class IDs in
metadata now match the normative registry. The 24 generated object
implementations keep their existing wire IDs and dispatch behavior. The
datatype model emits 91 enums and 93 structures with the existing Rust
and OCP.1 representations. The model metadata points to published OCC
definitions where the Annex A declarations need a wire-format clarification.
The class model also provides legacy API names cross-checked against the
MIT-licensed [AES70py 1.0.2 controller declarations](https://github.com/AES70py/aes70py/tree/b034324860175d2ba8c547ef5713b6a6daa96e84/src/aes70/controller/control_classes).
The [AES70py license notice](LICENSE.AES70py) accompanies those mappings.

## Dispatch contract

The dispatch tests use the in-tree class model and project fixtures. They
exercise declared method and event behavior, including the response to a
declared stub. [ADR 0005](../adr/0005-mandatory-member-oracle.md) records the
historical comparison with the OCA Compliancy Test Tool.

```sh
cargo test --locked -p oca-classes --test dispatch_contract
```

## Licensing

The Stack's Rust code is under the [MIT License](../../LICENSE). See
[third-party notices](../../THIRD_PARTY_NOTICES.md) for the AES70py attribution
and the separately licensed optional conformance tools.
