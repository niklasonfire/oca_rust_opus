# OCA Stack

OCA Stack implements the device side of AES70 in Rust. It serves OCP.1 over
TCP, advertises devices using DNS-SD, and builds device trees from YAML.
[OCA Router](https://github.com/niklasonfire/oca_router) uses the stack to
present amplifiers and mixers as AES70 devices.

## Run a device

Install Rust with rustup. This repository selects the stable toolchain through
`rust-toolchain.toml`.

```sh
cargo run --locked -p oca-factory -- validate crates/oca-factory/examples/minimal.yaml
cargo run --locked -p oca-factory -- spawn crates/oca-factory/examples/minimal.yaml
```

The example exposes one switch and listens on TCP port 65000. On the local
network, browse for the device with an AES70 controller such as AES70 Explorer.
See the [device YAML guide](docs/device-yaml.md) to define objects and adjust
network settings.

## Crates

| Crates | Role |
| --- | --- |
| `oca-types`, `oca-codec` | Protocol types and OCP.1 framing |
| `oca-core`, `oca-classes`, `oca-device` | Object tree, control classes, command dispatch, and sessions |
| `oca-net`, `oca-factory` | TCP and DNS-SD integration, plus a YAML-driven host application |
| `oca-codegen`, `oca-generated-tree`, `oca-ffi` | Static device trees and a C ABI for embedded targets |

## Verify changes

```sh
cargo test --locked
cargo build --locked -p oca-ffi --no-default-features
```

Build the C library in a separate Cargo invocation to preserve its
allocation-free configuration. See the [embedded integration guide](docs/dev/embedded-seam.md)
and [Zephyr conformance guide](docs/dev/zephyr-conformance.md) for the corresponding checks.

## References and licensing

Obtain the AES70 specifications and normative model from the
[OCA Alliance standards page](https://ocaalliance.com/resources/standards__specifications/).
See [reference inputs](docs/spec/README.md) for model regeneration and
dispatch checks.

The Stack's Rust code is under the [MIT License](LICENSE). The optional
JavaScript controller and vector tools carry a separate
[GPL-2.0-only license](LICENSES/GPL-2.0-only.txt).
See [third-party notices](THIRD_PARTY_NOTICES.md) for source attributions.
