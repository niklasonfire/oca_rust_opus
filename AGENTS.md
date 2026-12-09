# OCA stack contributor instructions

Use the linked issue or contributor request as the scope. Submit changes in
a focused pull request from a branch or fork. Leave merging and issue
closure to maintainers.

Include third-party material in commits, PR descriptions, or attachments
only when redistribution is permitted. For AES standards and vendor manuals,
link to the publisher, cite the relevant section, and describe the behavior
in your own words. Identify the source and license of any third-party
material you include.

## Agent skills

### Issue tracker

Track requests and specs in GitHub Issues on `niklasonfire/oca_rust`.
See [Issue tracker](docs/agents/issue-tracker.md).

### Triage labels

Use the default Matt Pocock triage labels. See the
[triage label mapping](docs/agents/triage-labels.md).

### Domain docs

Use [GLOSSARY.md](GLOSSARY.md) for stack vocabulary in issues, code, tests,
and docs. Read the relevant ADRs before changing behavior. See [Domain docs](docs/agents/domain.md) for the
single-context layout.

## Verification

Run the checks relevant to the change and report results and skipped checks
in the PR. For wire behavior, consult the
[conformance notes](STACK-CONFORMANCE.md) and
[Zephyr conformance workflow](.github/workflows/zephyr-conformance.yml).
For class metadata and code generation, follow
[model regeneration](docs/spec/README.md).
