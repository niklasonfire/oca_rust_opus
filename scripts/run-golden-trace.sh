#!/usr/bin/env bash
# Run the AES70.js device conformance suite against a freshly spawned host-build device,
# record what the device said, and compare it with the committed golden trace.
#
# Usage:
#   scripts/run-golden-trace.sh [options]
#
#   --runs N       How many oracle runs to make (default 3). Every run after the first is
#                  compared with the first: that is the reproducibility check ADR-0008 makes
#                  a precondition of the whole Zephyr port.
#   --update       Overwrite the golden trace with run 1, once the runs agree with each
#                  other. Review the diff; it is the behaviour diff.
#   --yaml FILE    Device description to spawn (default examples/realistic.yaml).
#   --port PORT    TCP port to serve on (default 65000, the de-facto OCP.1 port).
#   --golden FILE  Golden trace to compare against (default tests/golden/conformance-trace.txt).
#   --keep         Leave the per-run traces in place and print where they are.
#
# Exit codes
#   0  every run conformed and every trace matched
#   1  setup failed (no oracle clone, the device would not start, …)
#   2  the oracle reported a failed test — propagated from scripts/run-conformance.sh
#   3  the traces are not equivalent; the report names the first command whose answers
#      differ
#
# The oracle's own exit code is never read here. `tests/device.js` exits 0 even when tests
# fail, and scripts/run-conformance.sh is the single place that knows to grep the output
# and exit 2 instead. This script calls that wrapper and reads *its* status.

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"

RUNS=3
UPDATE=0
KEEP=0
YAML="${REPO_ROOT}/crates/oca-factory/examples/realistic.yaml"
PORT=65000
GOLDEN="${REPO_ROOT}/tests/golden/conformance-trace.txt"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --runs) RUNS="$2"; shift 2 ;;
    --update) UPDATE=1; shift ;;
    --keep) KEEP=1; shift ;;
    --yaml) YAML="$2"; shift 2 ;;
    --port) PORT="$2"; shift 2 ;;
    --golden) GOLDEN="$2"; shift 2 ;;
    -h|--help) sed -n '2,27p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown option $1" >&2; exit 1 ;;
  esac
done

if [[ "${RUNS}" -lt 1 ]]; then
  echo "error: --runs must be at least 1" >&2
  exit 1
fi

FACTORY="${REPO_ROOT}/target/debug/oca-factory"
WORK="$(mktemp -d)"
DEVICE_PID=""

cleanup() {
  if [[ -n "${DEVICE_PID}" ]] && kill -0 "${DEVICE_PID}" 2>/dev/null; then
    kill -INT "${DEVICE_PID}" 2>/dev/null || true
    wait "${DEVICE_PID}" 2>/dev/null || true
  fi
  if [[ "${KEEP}" -eq 1 ]]; then
    echo "traces left in ${WORK}" >&2
  else
    rm -rf "${WORK}"
  fi
}
trap cleanup EXIT

echo "building oca-factory ..." >&2
cargo build -p oca-factory

# One oracle run: spawn the device, wait for the port, run the suite, stop the device.
# Leaves the trace at $1.
run_once() {
  local trace="$1"
  local log="${WORK}/device-$(basename "${trace}").log"

  "${FACTORY}" spawn "${YAML}" \
    --bind 127.0.0.1 --port "${PORT}" --no-mdns --trace "${trace}" >"${log}" 2>&1 &
  DEVICE_PID=$!

  # The probe runs in a subshell so the descriptor it opens is closed by the subshell
  # exiting. `exec` in *this* shell would redirect the script's own output for good.
  local waited=0
  until (exec 3<>"/dev/tcp/127.0.0.1/${PORT}") 2>/dev/null; do
    if ! kill -0 "${DEVICE_PID}" 2>/dev/null; then
      echo "error: the device exited before it listened on ${PORT}:" >&2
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

  # The oracle, through the one wrapper that knows how to read its output.
  local status=0
  "${SCRIPT_DIR}/run-conformance.sh" "127.0.0.1:${PORT}" || status=$?

  # SIGINT is what `spawn` installs a handler for; it shuts the listener down, `serve`
  # returns, and the trace is written from the main thread.
  kill -INT "${DEVICE_PID}" 2>/dev/null || true
  wait "${DEVICE_PID}" 2>/dev/null || true
  DEVICE_PID=""

  if [[ "${status}" -ne 0 ]]; then
    echo "the conformance suite did not pass; not comparing traces" >&2
    exit "${status}"
  fi
  if [[ ! -s "${trace}" ]]; then
    echo "error: the device wrote no trace to ${trace}:" >&2
    cat "${log}" >&2
    exit 1
  fi
}

FIRST="${WORK}/run-1.txt"
for ((run = 1; run <= RUNS; run++)); do
  echo >&2
  echo "=== oracle run ${run} of ${RUNS} ===" >&2
  TRACE="${WORK}/run-${run}.txt"
  run_once "${TRACE}"

  if [[ "${run}" -gt 1 ]]; then
    echo >&2
    echo "comparing run ${run} with run 1 ..." >&2
    if ! "${FACTORY}" trace-diff "${FIRST}" "${TRACE}"; then
      echo >&2
      echo "Two oracle runs did not answer the same way. Equivalence here is a multiset on" >&2
      echo "(session, ONo, MethodID) — the ordering the oracle randomises is already" >&2
      echo "normalised away, and the controller-chosen handle with it — so this is a real" >&2
      echo "non-determinism in the device, not the Promise.all fan-out described in" >&2
      echo "docs/dev/golden-trace.md." >&2
      KEEP=1
      exit 3
    fi
  fi
done

if [[ "${UPDATE}" -eq 1 ]]; then
  mkdir -p "$(dirname "${GOLDEN}")"
  cp "${FIRST}" "${GOLDEN}"
  echo >&2
  echo "wrote ${GOLDEN} — review the diff, it is the behaviour diff." >&2
  exit 0
fi

if [[ ! -f "${GOLDEN}" ]]; then
  echo >&2
  echo "error: no golden trace at ${GOLDEN}. Create it with --update." >&2
  exit 1
fi

echo >&2
echo "comparing run 1 with the golden trace ..." >&2
if ! "${FACTORY}" trace-diff "${GOLDEN}" "${FIRST}"; then
  echo >&2
  echo "The device's behaviour changed. If that was intended, re-run with --update" >&2
  echo "and commit the new golden trace alongside the change." >&2
  KEEP=1
  exit 3
fi
