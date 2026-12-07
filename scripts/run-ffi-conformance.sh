#!/usr/bin/env bash
# The proof for the embedded seam: the oracle, green against a host C program that links
# the `oca-ffi` staticlib, and a behaviour trace that matches the committed golden file.
#
# No Zephyr is involved (issue #10). The C program owns a TCP loop and a clock and drives
# the library through its five entry points; a failure here is a seam failure and nothing
# else.
#
# Usage:
#   scripts/run-ffi-conformance.sh [options]
#
#   --port PORT    TCP port to serve on (default 65000, the de-facto OCP.1 port).
#   --golden FILE  Golden trace to compare against (default tests/golden/conformance-trace.txt).
#   --keep         Leave the build products and the traces in place and print where they are.
#   --skip-plain   Only run the traced build. Halves the runtime; gives up the evidence that
#                  the *default*, five-entry-point library passes the oracle unchanged.
#
# What it does, in order
#   1. builds the staticlib twice — with no default features, and with `trace`
#   2. `nm`s both for allocator symbols (scripts/check-no-allocator.sh)
#   3. compiles the C program against each
#   4. runs the C program's own selftest, which drives all five entry points and
#      oca_notify(), which no controller ever asks for, and its canned exchange, which is
#      the vector the Zephyr build is gated on
#   5. runs the oracle against the default build
#   6. runs the oracle against the traced build, then normalises its raw event log and
#      compares it with the golden trace
#
# Exit codes
#   0  everything passed
#   1  setup failed (no compiler, no oracle clone, the device would not start, …)
#   2  the oracle reported a failed test — propagated from scripts/run-conformance.sh
#   3  the trace is not equivalent to the golden file; the report names the first command
#      whose answers differ
#   4  the library links an allocator, or the C program's selftest failed
#
# The oracle's own exit code is never read here. `tests/device.js` exits 0 even when tests
# fail, and scripts/run-conformance.sh is the single place that knows to grep the output
# and exit 2 instead. This script calls that wrapper, unmodified, and reads *its* status.

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"

PORT=65000
GOLDEN="${REPO_ROOT}/tests/golden/conformance-trace.txt"
KEEP=0
SKIP_PLAIN=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --port) PORT="$2"; shift 2 ;;
    --golden) GOLDEN="$2"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    --skip-plain) SKIP_PLAIN=1; shift ;;
    -h|--help) sed -n '2,40p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown option $1" >&2; exit 1 ;;
  esac
done

CC="${CC:-cc}"
if ! command -v "${CC}" >/dev/null 2>&1; then
  echo "error: no C compiler (set CC)" >&2
  exit 1
fi

FACTORY="${REPO_ROOT}/target/debug/oca-factory"
SOURCE="${REPO_ROOT}/crates/oca-ffi/host/oca-host.c"
# The canned exchange issue #11 added: shared with the Zephyr application so that the
# known-good vector is produced by the same code on both hosts, and reached here through
# `oca-host --canned`.
CANNED="${REPO_ROOT}/crates/oca-ffi/canned/oca_canned.c"
HEADERS="${REPO_ROOT}/crates/oca-ffi/include"
CANNED_HEADERS="${REPO_ROOT}/crates/oca-ffi/canned"
WORK="$(mktemp -d)"
DEVICE_PID=""

cleanup() {
  if [[ -n "${DEVICE_PID}" ]] && kill -0 "${DEVICE_PID}" 2>/dev/null; then
    kill -INT "${DEVICE_PID}" 2>/dev/null || true
    wait "${DEVICE_PID}" 2>/dev/null || true
  fi
  if [[ "${KEEP}" -eq 1 ]]; then
    echo "build products and traces left in ${WORK}" >&2
  else
    rm -rf "${WORK}"
  fi
}
trap cleanup EXIT

# --- 1. the staticlib, twice -----------------------------------------------------------

echo "building oca-factory (for trace-replay and trace-diff) ..." >&2
cargo build --locked -p oca-factory

echo "building the staticlib with no default features ..." >&2
cargo build --locked -p oca-ffi --no-default-features
cp "${REPO_ROOT}/target/debug/liboca_ffi.a" "${WORK}/liboca_ffi-plain.a"

echo "building the staticlib with --features trace ..." >&2
cargo build --locked -p oca-ffi --no-default-features --features trace
cp "${REPO_ROOT}/target/debug/liboca_ffi.a" "${WORK}/liboca_ffi-trace.a"

# --- 2. no allocator, proved with nm ---------------------------------------------------

echo >&2
if ! "${SCRIPT_DIR}/check-no-allocator.sh" \
      "${WORK}/liboca_ffi-plain.a" "${WORK}/liboca_ffi-trace.a"; then
  exit 4
fi

# --- 3. the C program, once per library ------------------------------------------------

echo >&2
echo "compiling ${SOURCE} ..." >&2
"${CC}" -std=c11 -O1 -Wall -Wextra -Werror -I "${HEADERS}" -I "${CANNED_HEADERS}" \
  -o "${WORK}/oca-host-plain" "${SOURCE}" "${CANNED}" "${WORK}/liboca_ffi-plain.a" -lm
"${CC}" -std=c11 -O1 -Wall -Wextra -Werror -DOCA_FFI_TRACE -I "${HEADERS}" -I "${CANNED_HEADERS}" \
  -o "${WORK}/oca-host-trace" "${SOURCE}" "${CANNED}" "${WORK}/liboca_ffi-trace.a" -lm

# --- 4. the seam's own selftest --------------------------------------------------------

echo >&2
if ! "${WORK}/oca-host-plain" --selftest; then
  echo "the C program's selftest failed; not running the oracle" >&2
  KEEP=1
  exit 4
fi

# The canned exchange the Zephyr build is gated on (issue #11) runs on this build too, and
# checking it here keeps the known-good vector honest without needing a container: a change
# to the device description that moves the PDUs shows up in both golden files at once.
CANNED_GOLDEN="${REPO_ROOT}/tests/golden/canned-pdus.txt"
if [[ -f "${CANNED_GOLDEN}" ]]; then
  "${WORK}/oca-host-plain" --canned >"${WORK}/canned.txt"
  if ! diff -u "${CANNED_GOLDEN}" "${WORK}/canned.txt"; then
    echo "the canned exchange no longer matches tests/golden/canned-pdus.txt" >&2
    echo "see docs/dev/zephyr-smoke.md; regenerate with run-zephyr-smoke.sh --regenerate" >&2
    KEEP=1
    exit 4
  fi
  echo "ok   the canned exchange matches tests/golden/canned-pdus.txt"
fi

# --- the oracle, once per build --------------------------------------------------------

# Spawn $1, wait for the port, run the suite through the unmodified wrapper, stop it.
# Remaining arguments go to the program.
run_oracle() {
  local program="$1"; shift
  local log="${WORK}/$(basename "${program}").log"

  "${program}" --bind 127.0.0.1 --port "${PORT}" "$@" >"${log}" 2>&1 &
  DEVICE_PID=$!

  # Byte for byte how scripts/run-golden-trace.sh waits, and that is not a style choice:
  # the probe is a connection like any other, so it consumes session 1 and shifts every
  # session number in the trace. SessionId is part of the golden file's key.
  local waited=0
  until (exec 3<>"/dev/tcp/127.0.0.1/${PORT}") 2>/dev/null; do
    if ! kill -0 "${DEVICE_PID}" 2>/dev/null; then
      echo "error: ${program} exited before it listened on ${PORT}:" >&2
      cat "${log}" >&2
      exit 1
    fi
    if [[ "${waited}" -ge 100 ]]; then
      echo "error: nothing listening on 127.0.0.1:${PORT} after 10 s" >&2
      exit 1
    fi
    waited=$((waited + 1))
    sleep 0.1
  done

  local status=0
  "${SCRIPT_DIR}/run-conformance.sh" "127.0.0.1:${PORT}" || status=$?

  kill -INT "${DEVICE_PID}" 2>/dev/null || true
  wait "${DEVICE_PID}" 2>/dev/null || true
  DEVICE_PID=""

  # The buffer margin the seam saw, reported but not gated here (issue #13). The gate lives
  # in scripts/run-zephyr-conformance.sh, against the build whose RAM the derivation is
  # about; this host runs the same library and the number is worth seeing beside it.
  grep '^oca-margin: ' "${log}" | tail -n 1 >&2 || true

  if [[ "${status}" -ne 0 ]]; then
    echo "the conformance suite did not pass against ${program}" >&2
    KEEP=1
    exit "${status}"
  fi
}

# --- 5. the default build, which is the one that ships ---------------------------------

if [[ "${SKIP_PLAIN}" -eq 0 ]]; then
  echo >&2
  echo "=== oracle against the default build (five entry points, no trace hook) ===" >&2
  run_oracle "${WORK}/oca-host-plain"
fi

# --- 6. the traced build, and the golden trace -----------------------------------------

echo >&2
echo "=== oracle against the traced build ===" >&2
run_oracle "${WORK}/oca-host-trace" --trace "${WORK}/raw.log"

if [[ ! -s "${WORK}/raw.log" ]]; then
  echo "error: the C program wrote no raw event log" >&2
  exit 1
fi

echo >&2
echo "normalising the raw event log ..." >&2
"${FACTORY}" trace-replay "${WORK}/raw.log" "${WORK}/trace.txt"

if [[ ! -f "${GOLDEN}" ]]; then
  echo "error: no golden trace at ${GOLDEN}" >&2
  exit 1
fi

echo >&2
echo "comparing with the golden trace ..." >&2
if ! "${FACTORY}" trace-diff "${GOLDEN}" "${WORK}/trace.txt"; then
  echo >&2
  echo "The C program's device does not answer like the host build. Equivalence here is a" >&2
  echo "multiset on (session, ONo, MethodID); see docs/dev/golden-trace.md." >&2
  KEEP=1
  exit 3
fi

echo >&2
echo "the embedded seam is green: no allocator, selftest OK, oracle OK, trace matches." >&2
