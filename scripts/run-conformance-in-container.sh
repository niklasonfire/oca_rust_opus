#!/usr/bin/env bash
# The single reproduction command for issue #9 / docs/dev/zephyr-container.md:
#
#   build the pinned Zephyr container, and inside it, run the EXISTING conformance script
#   (scripts/run-conformance.sh, unmodified) against the HOST build (the oca-factory
#   binary, not a Zephyr application — this repo has no Zephyr application yet).
#
# This proves the environment: that the container the later Zephyr tickets depend on
# already has a working Rust toolchain (with the native_sim target triple), Node, and the
# AES70.js conformance clone, and that the oracle can run inside it. It builds no Zephyr
# code and does not touch scripts/run-conformance.sh.
#
# Usage: scripts/run-conformance-in-container.sh

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"

IMAGE="oca-zephyr-build:v0.29.3"

echo "building ${IMAGE} from docker/zephyr-build/Dockerfile ..." >&2
docker build -t "${IMAGE}" -f "${REPO_ROOT}/docker/zephyr-build/Dockerfile" "${REPO_ROOT}/docker/zephyr-build"

echo >&2
echo "running the host build's conformance proof inside the container ..." >&2
docker run --rm \
  -v "${REPO_ROOT}:/workdir" \
  -w /workdir \
  "${IMAGE}" \
  bash -lc '
    set -euo pipefail

    # The image bakes its own AES70.js conformance clone at /opt/aes70js-testsuite so the
    # container is self-sufficient. If the mounted repo already has a real clone under the
    # gitignored .reference/ (per docs/dev/acceptance-testing.md), leave it alone; only
    # fall back to the image copy when nothing is there yet.
    if [[ ! -f .reference/aes70js-testsuite/tests/device.js ]]; then
      echo "no .reference/aes70js-testsuite in the mounted repo; using the image'\''s own clone" >&2
      mkdir -p .reference
      ln -sfn /opt/aes70js-testsuite .reference/aes70js-testsuite
    fi
    echo "conformance clone: $(readlink -f .reference/aes70js-testsuite)" >&2
    echo "node: $(node --version), rustc: $(rustc --version)" >&2

    echo "building oca-factory (host build) ..." >&2
    cargo build -p oca-factory

    ./target/debug/oca-factory spawn crates/oca-factory/examples/realistic.yaml \
      --bind 127.0.0.1 --port 65000 --no-mdns &
    DEVICE_PID=$!
    trap "kill -INT \${DEVICE_PID} 2>/dev/null || true; wait \${DEVICE_PID} 2>/dev/null || true" EXIT

    waited=0
    until (exec 3<>/dev/tcp/127.0.0.1/65000) 2>/dev/null; do
      if ! kill -0 "${DEVICE_PID}" 2>/dev/null; then
        echo "error: the device exited before it listened on 65000" >&2
        exit 1
      fi
      if [[ "${waited}" -ge 100 ]]; then
        echo "error: nothing listening on 127.0.0.1:65000 after 10 s" >&2
        exit 1
      fi
      waited=$((waited + 1))
      sleep 0.1
    done

    scripts/run-conformance.sh 127.0.0.1:65000
  '
