# ADR-0005: Historical mandatory-member oracle

**Status:** historical · original decision 2026-08-26

## Context

The Stack previously compared its declared properties, methods and
events against data from the OCA Compliancy Test Tool. The tool's member
records cover releases through AES70-2018. They helped identify gaps in
older device behavior and compare class identifiers. The Stack targets
AES70-2024. [OCA Compliancy Test Tool](https://github.com/OCAAlliance/OcaToolsAndDemos),
[ClassID decision](0002-classid-source-of-truth.md).

## Decision

Keep the legacy oracle in the private development history. The release
tree uses project-authored dispatch tests and fixtures with the selected
AES70-2024 protocol model. This keeps test coverage for declared
methods, events, and stubs while the scope of the upstream tool's
redistribution terms remains unclear.

## Consequences

The [dispatch contract tests](../../crates/oca-classes/tests/dispatch_contract.rs)
cover the behavior of the objects the Stack implements. The separate
controller harness exercises the wire interface over TCP. These checks
provide regression coverage. Consult the current AES70 specification
for requirements outside the implemented features.
[Conformance status](../dev/conformance-status.md),
[AES70 specifications](https://ocaalliance.github.io/aes70.html).
