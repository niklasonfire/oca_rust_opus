# Third-party notices

## Historical model aliases

Some legacy method names in the Stack's generated registry use the
[MIT-licensed AES70py 1.0.2 controller declarations](https://github.com/AES70py/aes70py/tree/b034324860175d2ba8c547ef5713b6a6daa96e84/src/aes70/controller/control_classes).
The [original AES70py copyright and license notice](docs/spec/LICENSE.AES70py)
accompanies those mappings.

The model tables document wire facts using the sources listed in the
[reference guide](docs/spec/README.md). Obtain the normative specifications
from the [OCA Alliance](https://ocaalliance.com/resources/standards__specifications/).

## Optional controller and vector tools

The following JavaScript tools are licensed under
[GPL-2.0-only](LICENSES/GPL-2.0-only.txt):

- [Class interoperability check](scripts/check-aes70-class-interop.mjs)
- [Explorer enumeration](scripts/explorer-enumerate.mjs) and its [unit tests](scripts/explorer-enumerate.test.mjs)
- [Wire vector generator](tools/gen_ocp1_vectors.mjs)

These tools load [DeutscheSoft AES70.js](https://github.com/DeutscheSoft/AES70.js#license)
from a separate package or checkout under its GPL version 2 terms.
The TCP conformance harness runs AES70.js as a separate controller.
The Zephyr conformance image fetches its own pinned copy. Redistributing
that image requires preserving the applicable notices and meeting the source
distribution obligations for its included components.

## Rust dependencies

Cargo dependencies retain their upstream licenses. Preserve the applicable
dependency, toolchain and system-library notices for any distributed firmware
or binary artifact.
