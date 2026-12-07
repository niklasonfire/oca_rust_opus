#!/usr/bin/env bash
# The single reproduction command for issue #11 / docs/dev/zephyr-smoke.md:
#
#   inside the pinned Zephyr container, build the Rust staticlib through CMake, link it
#   into a Zephyr application, run that application on the simulator, and check that a
#   fixed input byte vector produces the PDUs in tests/golden/canned-pdus.txt.
#
# No network is involved, deliberately. Three assumptions are unverified until this runs —
# the Rust target triple, whether the staticlib and the simulator image agree about libc,
# and where a Rust panic ends up — and a failure inside a TCP test would not say which of
# the three was wrong.
#
# Usage:
#   scripts/run-zephyr-smoke.sh [options]
#
#   --board BOARD   Zephyr board to build for (default native_sim/native/64).
#   --regenerate    Rewrite tests/golden/canned-pdus.txt from the host build instead of
#                   comparing against it. Review the diff; it is the known-good vector.
#   --keep          Leave the build directories and captured output in place.
#   --no-docker     Run the work directly instead of entering the container. For a shell
#                   that is already inside it; ZEPHYR_BASE must be set.
#
# What it does, in order
#   1. builds `oca-host --canned` on the host build and captures its output
#   2. builds the Zephyr application, which builds the staticlib through CMake
#   3. runs the simulator binary and captures the canned exchange from its console
#   4. compares both against the committed known-good vector
#   5. proves the CMake dependency list is real: rebuilds untouched (nothing runs), after
#      touching a crate three levels down (cargo runs), and after an edit that changes an
#      exported constant (the image is relinked and says so)
#   6. builds a second image with CONFIG_OCA_SMOKE_PANIC_PROBE=y and proves a deliberate
#      Rust panic reaches Zephyr's fatal-error path
#
# Exit codes
#   0  everything passed
#   1  setup failed (no docker, no Zephyr tree, a build did not produce a binary, …)
#   2  the PDUs do not match the known-good vector
#   3  the CMake dependency list is not real — a stale library can be linked silently
#   4  a deliberate panic did not reach Zephyr's fatal-error path

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"

IMAGE="oca-zephyr-build:v0.29.3"
BOARD="native_sim/native/64"
GOLDEN="${REPO_ROOT}/tests/golden/canned-pdus.txt"
REGENERATE=0
KEEP=0
USE_DOCKER=1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --board) BOARD="$2"; shift 2 ;;
    --regenerate) REGENERATE=1; shift ;;
    --keep) KEEP=1; shift ;;
    --no-docker) USE_DOCKER=0; shift ;;
    -h|--help) sed -n '2,41p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown option $1" >&2; exit 1 ;;
  esac
done

# --- outer half: build the pinned image and re-enter it ---------------------------------

if [[ "${USE_DOCKER}" -eq 1 ]]; then
  if ! command -v docker >/dev/null 2>&1; then
    echo "error: docker not found; run with --no-docker from inside the container" >&2
    exit 1
  fi

  echo "building ${IMAGE} from docker/zephyr-build/Dockerfile ..." >&2
  docker build -t "${IMAGE}" -f "${REPO_ROOT}/docker/zephyr-build/Dockerfile" \
    "${REPO_ROOT}/docker/zephyr-build"

  inner=(scripts/run-zephyr-smoke.sh --no-docker --board "${BOARD}")
  [[ "${REGENERATE}" -eq 1 ]] && inner+=(--regenerate)
  [[ "${KEEP}" -eq 1 ]] && inner+=(--keep)

  echo >&2
  echo "running the smoke test inside the container ..." >&2
  exec docker run --rm -v "${REPO_ROOT}:/workdir" -w /workdir "${IMAGE}" \
    bash -lc "$(printf '%q ' "${inner[@]}")"
fi

# --- inner half: everything below runs inside the container -----------------------------

ZEPHYR_BASE="${ZEPHYR_BASE:-/opt/zephyr-workspace/zephyr}"
export ZEPHYR_BASE
if [[ ! -f "${ZEPHYR_BASE}/CMakeLists.txt" ]]; then
  echo "error: no Zephyr tree at ZEPHYR_BASE=${ZEPHYR_BASE}" >&2
  echo "the pinned image bakes one in; see docs/dev/zephyr-container.md" >&2
  exit 1
fi
WEST_TOPDIR="$(dirname "${ZEPHYR_BASE}")"

WORK="${REPO_ROOT}/target/zephyr-smoke"
BUILD_MAIN="${WORK}/build"
BUILD_PANIC="${WORK}/build-panic"
mkdir -p "${WORK}"

cleanup() {
  if [[ "${KEEP}" -eq 1 ]]; then
    echo "build directories and captured output left in ${WORK}" >&2
  fi
}
trap cleanup EXIT

echo "zephyr: $(cd "${ZEPHYR_BASE}" && git describe --tags --always 2>/dev/null || echo unknown)" >&2
echo "board:  ${BOARD}" >&2
echo "rustc:  $(rustc --version)" >&2

# The canned exchange as printed by the application, without the banner Zephyr and the
# application print around it. The markers are in zephyr/oca-smoke/src/main.c.
extract_canned() {
  awk '/^oca-smoke: begin$/ {on = 1; next} /^oca-smoke: canned rc=/ {on = 0} on'
}

build_zephyr() {
  local dir="$1"; shift
  ( cd "${WEST_TOPDIR}" && west build -b "${BOARD}" -d "${dir}" "${REPO_ROOT}/zephyr/oca-smoke" "$@" )
}

rebuild_zephyr() {
  local dir="$1"
  ( cd "${WEST_TOPDIR}" && west build -d "${dir}" )
}

# --- 1. the host build's answer ---------------------------------------------------------

echo >&2
echo "=== the same exchange on the host build ===" >&2
cargo build --locked -p oca-ffi --no-default-features
cc -std=c11 -O1 -Wall -Wextra -Werror \
  -I "${REPO_ROOT}/crates/oca-ffi/include" -I "${REPO_ROOT}/crates/oca-ffi/canned" \
  -o "${WORK}/oca-host" \
  "${REPO_ROOT}/crates/oca-ffi/host/oca-host.c" \
  "${REPO_ROOT}/crates/oca-ffi/canned/oca_canned.c" \
  "${REPO_ROOT}/target/debug/liboca_ffi.a" -lm
"${WORK}/oca-host" --canned >"${WORK}/canned-host.txt"

if [[ "${REGENERATE}" -eq 1 ]]; then
  cp "${WORK}/canned-host.txt" "${GOLDEN}"
  echo "rewrote ${GOLDEN} from the host build; review the diff before committing" >&2
fi

if [[ ! -f "${GOLDEN}" ]]; then
  echo "error: no known-good vector at ${GOLDEN} (run with --regenerate)" >&2
  exit 1
fi

if ! diff -u "${GOLDEN}" "${WORK}/canned-host.txt"; then
  echo "the host build no longer answers the canned vector the way the golden file says" >&2
  KEEP=1
  exit 2
fi
echo "host build matches the known-good vector" >&2

# --- 2. the Zephyr application ----------------------------------------------------------

echo >&2
echo "=== building the Zephyr application ===" >&2
rm -rf "${BUILD_MAIN}"
build_zephyr "${BUILD_MAIN}"

IMAGE_ELF="${BUILD_MAIN}/zephyr/zephyr.exe"
if [[ ! -x "${IMAGE_ELF}" ]]; then
  echo "error: no simulator binary at ${IMAGE_ELF}" >&2
  exit 1
fi

echo >&2
echo "=== running it on the simulator ===" >&2
"${IMAGE_ELF}" >"${WORK}/console.txt" 2>&1 || true
extract_canned <"${WORK}/console.txt" >"${WORK}/canned-zephyr.txt"

if [[ ! -s "${WORK}/canned-zephyr.txt" ]]; then
  echo "error: the application printed no canned exchange; console was:" >&2
  cat "${WORK}/console.txt" >&2
  exit 1
fi

if ! diff -u "${GOLDEN}" "${WORK}/canned-zephyr.txt"; then
  echo >&2
  echo "The Zephyr build does not answer the fixed byte vector the way the host build" >&2
  echo "does. Both ran the same exchange from crates/oca-ffi/canned/, so the difference" >&2
  echo "is between the two builds." >&2
  KEEP=1
  exit 2
fi
grep -q '^oca-smoke: canned rc=0$' "${WORK}/console.txt" || {
  echo "error: the canned run reported a failure; console was:" >&2
  cat "${WORK}/console.txt" >&2
  exit 2
}
echo "the Zephyr image answers the fixed vector byte for byte with the host build" >&2

# --- 3. is the CMake dependency list real? ----------------------------------------------
#
# CMake does not track Rust sources. If the custom command's DEPENDS list is wrong, the
# staticlib is built once and every later build links a stale one, silently — and every
# result above becomes a claim about a library nobody rebuilt.

echo >&2
echo "=== proving the dependency list ===" >&2

# (a) nothing touched: cargo must not run, or the list is so wide it is meaningless.
rebuild_zephyr "${BUILD_MAIN}" >"${WORK}/rebuild-noop.log" 2>&1
if grep -q 'cargo build -p oca-ffi' "${WORK}/rebuild-noop.log"; then
  echo "warning: an untouched rebuild still re-ran cargo; the DEPENDS list names" >&2
  echo "something that changes on every build" >&2
fi

# (b) a crate three levels down from oca-ffi: cargo must run.
PROBE_SOURCE="${REPO_ROOT}/crates/oca-core/src/lib.rs"
touch "${PROBE_SOURCE}"
rebuild_zephyr "${BUILD_MAIN}" >"${WORK}/rebuild-touch.log" 2>&1
if ! grep -q 'cargo build -p oca-ffi' "${WORK}/rebuild-touch.log"; then
  echo "FAIL touching ${PROBE_SOURCE} did not re-run cargo." >&2
  echo "The DEPENDS list in zephyr/oca-smoke/CMakeLists.txt does not cover the crates" >&2
  echo "below oca-ffi, so a stale liboca_ffi.a can be linked silently." >&2
  KEEP=1
  exit 3
fi
echo "ok   touching a crate below oca-ffi re-runs cargo" >&2

# (c) an edit with a visible effect: the image must be relinked and must say so.
#     MAX_SESSIONS is exported through the C ABI and printed by the canned run, so a
#     stale library is not merely suspected, it is read off the console.
EDITED="${REPO_ROOT}/crates/oca-ffi/src/lib.rs"
BACKUP="${WORK}/lib.rs.orig"
cp "${EDITED}" "${BACKUP}"
restore_edit() {
  if [[ -f "${BACKUP}" ]]; then
    cp "${BACKUP}" "${EDITED}"
    rm -f "${BACKUP}"
  fi
}
trap 'restore_edit; cleanup' EXIT

before="$(sha256sum "${IMAGE_ELF}" | cut -d' ' -f1)"
sed -i 's/^pub const MAX_SESSIONS: usize = 8;$/pub const MAX_SESSIONS: usize = 7;/' "${EDITED}"
if ! grep -q '^pub const MAX_SESSIONS: usize = 7;$' "${EDITED}"; then
  echo "error: the MAX_SESSIONS edit did not apply; this check needs updating" >&2
  exit 1
fi

rebuild_zephyr "${BUILD_MAIN}" >"${WORK}/rebuild-edit.log" 2>&1
after="$(sha256sum "${IMAGE_ELF}" | cut -d' ' -f1)"
"${IMAGE_ELF}" >"${WORK}/console-edited.txt" 2>&1 || true

if [[ "${before}" == "${after}" ]]; then
  echo "FAIL editing a Rust source did not relink the image (${before})." >&2
  KEEP=1
  exit 3
fi
if ! grep -q 'max_sessions=7' "${WORK}/console-edited.txt"; then
  echo "FAIL the relinked image still reports the old MAX_SESSIONS; a stale liboca_ffi.a" >&2
  echo "was linked." >&2
  KEEP=1
  exit 3
fi
echo "ok   editing a Rust source relinks the image: ${before:0:12} -> ${after:0:12}" >&2
echo "ok   and the new image reports the edited constant (max_sessions=7)" >&2

restore_edit
trap cleanup EXIT
rebuild_zephyr "${BUILD_MAIN}" >"${WORK}/rebuild-restore.log" 2>&1
"${IMAGE_ELF}" >"${WORK}/console.txt" 2>&1 || true
extract_canned <"${WORK}/console.txt" >"${WORK}/canned-zephyr.txt"
if ! diff -q "${GOLDEN}" "${WORK}/canned-zephyr.txt" >/dev/null; then
  echo "FAIL the image did not come back to the known-good vector after the edit was" >&2
  echo "reverted, so one of the two rebuilds linked something stale." >&2
  KEEP=1
  exit 3
fi
echo "ok   reverting brings the image back to the known-good vector" >&2

# --- 4. where a panic ends up -----------------------------------------------------------

echo >&2
echo "=== proving a deliberate panic reaches Zephyr's fatal-error path ===" >&2
rm -rf "${BUILD_PANIC}"
build_zephyr "${BUILD_PANIC}" -- -DCONFIG_OCA_SMOKE_PANIC_PROBE=y

PANIC_ELF="${BUILD_PANIC}/zephyr/zephyr.exe"
if [[ ! -x "${PANIC_ELF}" ]]; then
  echo "error: no simulator binary at ${PANIC_ELF}" >&2
  exit 1
fi

panic_status=0
"${PANIC_ELF}" >"${WORK}/console-panic.txt" 2>&1 || panic_status=$?

if [[ "${panic_status}" -eq 0 ]]; then
  echo "FAIL the panic image exited 0; a deliberate panic did not stop the system" >&2
  KEEP=1
  exit 4
fi
if grep -q 'BUG oca_panic_probe returned' "${WORK}/console-panic.txt"; then
  echo "FAIL oca_panic_probe() returned. The panic handler is not diverging." >&2
  KEEP=1
  exit 4
fi
if ! grep -Eqi 'panic|fatal' "${WORK}/console-panic.txt"; then
  echo "FAIL the panic image died without Zephyr reporting a fatal error:" >&2
  cat "${WORK}/console-panic.txt" >&2
  KEEP=1
  exit 4
fi
echo "ok   a Rust panic stops the system through Zephyr's fatal-error path (exit ${panic_status}):" >&2
grep -Ei 'panic|fatal|halt' "${WORK}/console-panic.txt" | sed 's/^/     /' >&2

echo >&2
echo "the Zephyr link is green: same PDUs as the host build, a real dependency list," >&2
echo "and a panic that reaches the fatal-error handler." >&2
