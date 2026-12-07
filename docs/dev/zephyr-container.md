# The pinned Zephyr build container

ADR-0008 requires the Zephyr port's pass criterion — a (normalised) trace match against the
host build — to run in a container pinned by both release tag and digest, never a floating
tag: if the base image can move underneath the build, a base-image bump becomes
indistinguishable from a regression in our own code.

This ticket (issue #9) builds **no Zephyr application**. It delivers the pinned image and one
proof: the existing conformance script, unmodified, passing against the **host** build (the
`oca-factory` binary) from inside the container. Linking the Rust `staticlib` into an actual
Zephyr app is issue #11; answering the oracle over the simulator's TAP interface is #12.

> **Issue #11 added the Zephyr source tree itself.** The base image ships the SDK and the
> tools but no Zephyr, and an application cannot be built without one. The `Dockerfile` now
> also clones `zephyr` at `v4.4.2` — shallow, as a west workspace, with the module groups a
> `native_sim` build cannot use filtered out — and exports `ZEPHYR_BASE`. See
> `docs/dev/zephyr-smoke.md`; the rest of this document is unchanged.

## The pin

| | |
| --- | --- |
| Base image | `ghcr.io/zephyrproject-rtos/zephyr-build` |
| Tag | `v0.29.3` |
| Digest | `sha256:2dc9b50ad87e8d4691fbccb9471d9386062b084fd801c5c15821cc42d0712dba` |
| Zephyr SDK baked in | `1.0.1` (the image's `ZSDK_VERSION`) |
| Zephyr release this SDK targets | **v4.4.2** |
| Zephyr source tree, baked in | `zephyrproject-rtos/zephyr` @ `v4.4.2`, as a west workspace at `/opt/zephyr-workspace` (`ZEPHYR_BASE=/opt/zephyr-workspace/zephyr`) |
| AES70.js conformance clone, baked in | `DeutscheSoft/AES70.js` @ `bb92bb16decea3d2c5eb090d9c5e69e0d8d23338` (master) |

`docker/zephyr-build/Dockerfile` is `FROM
ghcr.io/zephyrproject-rtos/zephyr-build:v0.29.3@sha256:2dc9b50ad87e8d4691fbccb9471d9386062b084fd801c5c15821cc42d0712dba`
— tag and digest together, per ADR-0008.

**Zephyr v4.4.2 is the release this image was matched against**, not read off the image tag
(the two version numbers are unrelated — see below). It was confirmed by comparing the
image's `ZSDK_VERSION` build arg (`1.0.1`) against Zephyr's own
[`SDK_VERSION`](https://github.com/zephyrproject-rtos/zephyr/blob/v4.4.2/SDK_VERSION) file at
the `v4.4.2` tag, which pins the identical SDK version. v4.4.2 was also the latest Zephyr
release at the time this ticket was done. Re-verify this pairing (both files are one `curl`
away) before assuming it still holds for a later image tag.

## Where this ticket's premises turned out to differ from ADR-0008

Three things were "unverified, to be confirmed on first contact" per ADR-0008's Consequences
section. All three are now confirmed, and two came back different from what the ADR assumed:

1. **The image tag does not encode a Zephyr version.** ADR-0008 assumed pinning "a release
   tag" pins a Zephyr release. `zephyrproject-rtos/docker-image` (the repo that builds this
   image) versions itself independently — `v0.29.3` is that repo's own release number, not
   Zephyr's. The Zephyr release an image build actually targets has to be cross-referenced
   via the SDK version, as above; it is not visible in the tag. **This ADR is amended below.**
2. **The image already ships two of the "three tools."** ADR-0008 said the image "ships the
   Zephyr SDK and neither of the other two tools" (Rust, Node). In fact
   `zephyrproject-rtos/docker-image`'s own `Dockerfile.base` already installs `nodejs`/`npm`
   via apt, and a `rustup` toolchain — but as **root**, targeting only Zephyr's own bare-metal
   triples (`riscv32i-unknown-none-elf`, `thumbv7em-none-eabi`, …, plus the implicit host
   target), not on the `user` account's `PATH`, and without `x86_64-unknown-linux-gnu` added
   explicitly. The derived `Dockerfile` installs its own `rustup` for `user` anyway — the
   root one is not usable from the account the container actually runs builds as — and adds
   `x86_64-unknown-linux-gnu` explicitly, since that is the target `native_sim` actually needs
   (see below). Node is left as the image already provides it (Ubuntu 24.04's apt `nodejs`
   satisfies `docs/dev/acceptance-testing.md`'s "Node 18+").
3. **The Rust target triple `native_sim` needs, confirmed here:** `x86_64-unknown-linux-gnu`.
   `native_sim` links a native Linux binary, and this image is Ubuntu 24.04/amd64 (glibc). The
   staticlib and the Zephyr image therefore agree on libc (both glibc) as long as the
   staticlib is built for this triple — which is what `docker/zephyr-build/Dockerfile` adds.
   **This is what issue #11 needs to know**, since it links that staticlib into an actual
   Zephyr build: target `x86_64-unknown-linux-gnu`, produced by this image's `rustup`, under
   the `user` account, toolchain channel taken from the project's own
   `rust-toolchain.toml` (stable + rustfmt + clippy).

The real-time clock config symbol ADR-0008 also flagged unverified
(`CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME`) is not settled here — it only matters once a
`native_sim` build exists, which is #12's job, not this ticket's. **It is settled now:** the
symbol is real, it is defined in `boards/native/native_sim/Kconfig` in the v4.4.2 tree this
image bakes in, and `scripts/run-zephyr-conformance.sh` sets it *and* passes the equivalent
`--rt` switch. See `docs/dev/zephyr-conformance.md`.

> **Issue #12 needs two more things from a container run**, and they are supplied by
> `scripts/run-zephyr-conformance.sh` rather than by the image: `--cap-add=NET_ADMIN` with
> `--device=/dev/net/tun`, so that a TAP interface can be created, and `--user root`, because
> creating one is privileged and the image's default account is not. The container's own
> network namespace keeps `zeth` invisible outside it. CI (#14) has to reproduce all three.

## Reproduce the proof

One command, from the repo root, with Docker available:

```bash
scripts/run-conformance-in-container.sh
```

This builds `docker/zephyr-build/Dockerfile` (tagged `oca-zephyr-build:v0.29.3`), then inside
a container from it: builds `oca-factory` (the host build, not Zephyr) with the container's
`rustup`-installed stable toolchain, spawns it against `crates/oca-factory/examples/realistic.yaml`
on `127.0.0.1:65000`, and runs `scripts/run-conformance.sh` **unmodified** against it — the
same script `docs/dev/acceptance-testing.md` documents for a bare host run. It never reads the
oracle's raw exit code; `run-conformance.sh` is the one place that does that translation (see
its header and `docs/dev/acceptance-testing.md`'s exit-code table).

The repo is bind-mounted into the container at `/workdir`, so `target/` build artifacts land
in the normal place on the host. If the mounted repo already has a real
`.reference/aes70js-testsuite` clone (per `docs/dev/acceptance-testing.md`'s host setup), the
container uses it as-is; otherwise it symlinks in the copy baked into the image at
`/opt/aes70js-testsuite`, so the proof does not depend on host-side setup.

## Result

```
All conformance tests reported OK.
```

(both the plain-TCP and packet-fragmentation passes; see `scripts/run-conformance-in-container.sh`
output for the full run). This proves the container environment — Rust, Node, the conformance
clone, and the oracle itself all working inside the pinned image — before issue #11 depends on
all three at once. It does **not** prove anything about Zephyr's own network stack; that is
issue #12, over the `native_sim` TAP interface (`zeth`), which this ticket does not touch.
