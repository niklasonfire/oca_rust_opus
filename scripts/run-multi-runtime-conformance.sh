#!/usr/bin/env bash
# Run the AES70.js suite against two device runtimes in one host process.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"
SUITE_DIR="${REPO_ROOT}/.reference/aes70js-testsuite"
IMAGE_SUITE="/opt/aes70js-testsuite"
WRAPPER="${SCRIPT_DIR}/run-conformance.sh"

if [[ ! -f "${SUITE_DIR}/tests/device.js" && ! -f "${IMAGE_SUITE}/tests/device.js" ]]; then
  echo "error: AES70.js oracle missing. Looked for tests/device.js under:" >&2
  echo "  ${SUITE_DIR}" >&2
  echo "  ${IMAGE_SUITE}" >&2
  exit 1
fi

WORK="$(mktemp -d)"
DEVICE_PID=
READY=0
cleanup() {
  if [[ -n "${DEVICE_PID}" ]]; then
    if [[ "${READY}" == 1 ]]; then
      kill -INT "${DEVICE_PID}" 2>/dev/null || true
    else
      kill -TERM "${DEVICE_PID}" 2>/dev/null || true
    fi
    wait "${DEVICE_PID}" 2>/dev/null || true
  fi
  rm -rf "${WORK}"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if [[ ! -f "${SUITE_DIR}/tests/device.js" ]]; then
  echo "using the pinned image's oracle at ${IMAGE_SUITE}" >&2
  # The wrapper expects .reference next to scripts/. Recreate that layout in
  # the temporary directory so the repository can be mounted read-only.
  mkdir -p "${WORK}/scripts" "${WORK}/.reference"
  cp "${WRAPPER}" "${WORK}/scripts/"
  ln -s "${IMAGE_SUITE}" "${WORK}/.reference/aes70js-testsuite"
  WRAPPER="${WORK}/scripts/run-conformance.sh"
fi

cd "${REPO_ROOT}"
cargo build --locked -p oca-factory --example multi_runtime --target-dir "${WORK}/target"
ADDRESSES="${WORK}/addresses"
"${WORK}/target/debug/examples/multi_runtime" >"${ADDRESSES}" &
DEVICE_PID=$!

for ((attempt = 0; ; attempt++)); do
  if ! kill -0 "${DEVICE_PID}" 2>/dev/null; then
    status=0
    wait "${DEVICE_PID}" || status=$?
    DEVICE_PID=
    echo "error: the runtime process exited before reporting its listening addresses (exit ${status})" >&2
    exit 1
  fi
  # The background process opens the file. read succeeds only once the whole
  # readiness line, including its terminating newline, is present.
  if [[ -s "${ADDRESSES}" ]] && read -r -a targets <"${ADDRESSES}"; then
    READY=1
    break
  fi
  if ((attempt == 100)); then
    echo "error: the runtime process did not report its listening addresses within 10 seconds" >&2
    exit 1
  fi
  sleep 0.1
done
if [[ "${#targets[@]}" != 2 || "${targets[0]}" == "${targets[1]}" ]]; then
  echo "error: expected two distinct listening addresses" >&2
  exit 1
fi

status=0
for target in "${targets[@]}"; do
  "${WRAPPER}" "${target}" || status=$?
done
exit "${status}"
