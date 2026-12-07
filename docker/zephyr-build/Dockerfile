# Pinned Zephyr build environment for the OCA/AES70 conformance harness (issue #9).
#
# ADR-0008 makes the pin a correctness requirement, not a preference: the pass criterion
# for the Zephyr port is a (normalised) matching trace against the host build, so a base
# image that moves underneath the build is indistinguishable from a regression in our own
# code. Never change FROM to a floating tag.
#
#   Base image:   ghcr.io/zephyrproject-rtos/zephyr-build
#   Tag:          v0.29.3   (zephyrproject-rtos/docker-image's own release numbering —
#                            NOT a Zephyr version; see docs/dev/zephyr-container.md)
#   Digest:       sha256:2dc9b50ad87e8d4691fbccb9471d9386062b084fd801c5c15821cc42d0712dba
#   Zephyr SDK:   1.0.1 (ZSDK_VERSION baked into the image)
#   Zephyr release this SDK version targets: v4.4.2
#     (confirmed via https://github.com/zephyrproject-rtos/zephyr/blob/v4.4.2/SDK_VERSION,
#     which pins SDK 1.0.1 — the same value this image's ZSDK_VERSION carries)
#
# Full pin record and the single reproduction command: docs/dev/zephyr-container.md
FROM ghcr.io/zephyrproject-rtos/zephyr-build:v0.29.3@sha256:2dc9b50ad87e8d4691fbccb9471d9386062b084fd801c5c15821cc42d0712dba

# Commit of DeutscheSoft/AES70.js the baked-in conformance clone is pinned to (master,
# resolved when this Dockerfile was written — see docs/dev/zephyr-container.md to update).
ARG AES70JS_COMMIT=bb92bb16decea3d2c5eb090d9c5e69e0d8d23338

# The Zephyr release this image's SDK targets. The base image ships the SDK and the tools
# but no Zephyr source tree, and issue #11 needs one to build an application.
ARG ZEPHYR_REF=v4.4.2

USER root

# The base image already ships Node (nodejs + npm, via apt) and its own rustup (as root,
# targeting only Zephyr's bare-metal triples) — see docs/dev/zephyr-container.md for how
# that differs from what ADR-0008 assumed. What genuinely needs adding is the AES70.js
# conformance clone itself, which we bake into the image (not the mounted workdir) so the
# proof doesn't depend on whatever a contributor's host happens to have under the
# gitignored .reference/ directory.
RUN set -eux; \
    git clone https://github.com/DeutscheSoft/AES70.js.git /opt/aes70js-testsuite; \
    cd /opt/aes70js-testsuite; \
    git checkout "${AES70JS_COMMIT}"; \
    npm ci; \
    chown -R user:user /opt/aes70js-testsuite

# Zephyr itself, as a west workspace. Pinned to the release the image's SDK targets and
# cloned shallow.
#
# No `west update`. The Zephyr modules are separate repositories — HALs, crypto, file
# systems, GUI toolkits — and none of them is reachable from a native_sim application that
# uses the kernel and printk and nothing else. `scripts/zephyr_module.py` skips a project
# whose directory does not exist rather than failing, so the build simply has no modules,
# which is verified rather than assumed: `scripts/run-zephyr-smoke.sh` builds and links the
# application in exactly this image. Cloning them anyway costs gigabytes and an hour of
# network for code that is never compiled. A later ticket that needs one (mbedtls for TLS,
# say) adds `west update <project>` for that project, by name.
#
# `west` lives in the base image's Python venv and is not on root's PATH, hence the
# absolute path. ZEPHYR_BASE is exported so a CMake `find_package(Zephyr)` finds the tree
# without the caller having to know where it lives.
ENV ZEPHYR_BASE=/opt/zephyr-workspace/zephyr
RUN set -eux; \
    mkdir -p /opt/zephyr-workspace; \
    git clone --depth 1 --branch "${ZEPHYR_REF}" \
        https://github.com/zephyrproject-rtos/zephyr /opt/zephyr-workspace/zephyr; \
    cd /opt/zephyr-workspace; \
    /opt/python/venv/bin/west init -l zephyr; \
    chown -R user:user /opt/zephyr-workspace

USER user

# rustup for the `user` account, with both target triples native_sim can produce.
# native_sim links a native Linux binary (this image is Ubuntu 24.04/amd64, glibc), so the
# Rust staticlib and the Zephyr image must agree on libc (ADR-0006). *Which* triple that is
# depends on the board variant, which issue #11 measured: `native_sim` builds a 32-bit x86
# image and needs i686-unknown-linux-gnu, `native_sim/native/64` builds a 64-bit one and
# needs x86_64-unknown-linux-gnu. Both are installed so zephyr/oca-smoke/CMakeLists.txt can
# pick from Zephyr's own CONFIG_64BIT instead of the caller having to know.
#
# The project's rust-toolchain.toml pins the toolchain channel itself (stable, with rustfmt
# + clippy); rustup honours it automatically once invoked inside the repo, so it is not
# hardcoded again here.
ENV RUSTUP_HOME=/home/user/.rustup \
    CARGO_HOME=/home/user/.cargo \
    PATH=/home/user/.cargo/bin:$PATH
RUN set -eux; \
    wget -q -O- https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable; \
    rustup target add x86_64-unknown-linux-gnu i686-unknown-linux-gnu; \
    rustup component add rustfmt clippy

WORKDIR /workdir
