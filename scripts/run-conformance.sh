#!/usr/bin/env bash
# Run the AES70.js device conformance suite against a running OCP.1 device.
#
# Usage:
#   scripts/run-conformance.sh [host:port]
#
# host:port defaults to 127.0.0.1:65000 (the de-facto OCP.1 TCP port).
#
# Requires the AES70.js conformance-testing clone at .reference/aes70js-testsuite/
# (a SEPARATE clone from .reference/AES70.js — see docs/dev/acceptance-testing.md).
#
# Exit code note: tests/device.js exits 0 even when individual tests fail
# ("failed" / ERROR lines in the output) — it only exits non-zero (1) on
# infrastructure-level failures (bad usage, unsupported connection scheme).
# You MUST read the output, not just the exit code, to know whether the
# device passed. This script greps for "failed" lines and exits 2 if any
# are found, so it can still be used as a pass/fail gate in CI.

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"
SUITE_DIR="${REPO_ROOT}/.reference/aes70js-testsuite"

TARGET="${1:-127.0.0.1:65000}"

if [[ ! -d "${SUITE_DIR}" ]]; then
  echo "error: AES70.js conformance-testing clone not found at:" >&2
  echo "  ${SUITE_DIR}" >&2
  echo "Clone it first:" >&2
  echo "  git clone https://github.com/DeutscheSoft/AES70.js.git ${SUITE_DIR}" >&2
  echo "  (cd ${SUITE_DIR} && npm ci)" >&2
  echo "See docs/dev/acceptance-testing.md for details." >&2
  exit 1
fi

if [[ ! -f "${SUITE_DIR}/tests/device.js" ]]; then
  echo "error: ${SUITE_DIR} exists but tests/device.js is missing." >&2
  echo "The clone may be incomplete or a different version. Re-clone it." >&2
  exit 1
fi

echo "Running AES70.js device conformance suite against tcp:${TARGET} ..." >&2
echo >&2

cd "${SUITE_DIR}"

OUTPUT_FILE="$(mktemp)"
trap 'rm -f "${OUTPUT_FILE}"' EXIT

# Tee output so the user sees it live, while we also grep it for failures.
node tests/device.js "tcp:${TARGET}" 2>&1 | tee "${OUTPUT_FILE}"

if grep -q $'\tfailed' "${OUTPUT_FILE}"; then
  echo >&2
  echo "One or more conformance tests reported 'failed'. See output above." >&2
  exit 2
fi

echo >&2
echo "All conformance tests reported OK." >&2
