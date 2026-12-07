#!/usr/bin/env bash
# The single reproduction command for issue #12 / docs/dev/zephyr-conformance.md:
#
#   inside the pinned Zephyr container, build the Rust staticlib through CMake, link it
#   into a networked Zephyr application, bring up a TAP interface, run the application on
#   the simulator in real time, and let the unmodifiable AES70.js oracle talk to it over
#   Zephyr's own TCP/IP stack — then check that the run's normalised trace matches
#   tests/golden/conformance-trace.txt.
#
# This is the thing the whole spec exists for. Everything before it was a rehearsal: #10
# proved the seam against a host C program, #11 proved the archive links into a Zephyr image
# and answers a fixed byte vector, and this proves the two together over a real stack.
#
# Usage:
#   scripts/run-zephyr-conformance.sh [options]
#
#   --board BOARD   Zephyr board to build for (default native_sim/native/64).
#   --port PORT     TCP port the device serves on (default 65000).
#   --iface NAME    TAP interface to create in the container (default zeth).
#   --golden FILE   Golden trace to compare against, relative to the repo root
#                   (default tests/golden/conformance-trace.txt).
#   --yaml FILE     Generate the device from FILE (default crates/oca-factory/examples/realistic.yaml).
#   --no-golden     Run the shipping ABI's oracle and memory gates without trace comparison.
#   --enumerate     Run the AES70.js Explorer proxy on Zephyr and on the host factory.
#                   Implies --no-golden and skips the oracle for this invocation.
#   --sweep         Run the no-golden oracle and gates for 503, 1003, 1503, 2003 and 3003 objects.
#   --property-load Compare original and tuned Zephyr TCP timings before the no-golden oracle.
#   --skip-plain    Only run the traced build. Halves the runtime; gives up the evidence
#                   that the *default*, five-entry-point library passes the oracle unchanged.
#   --keep          Copy both simulator consoles, the raw event log and the normalised
#                   trace into target/zephyr-conformance/. Set automatically on a failure.
#   --no-docker     Run the work directly instead of entering the container. For a shell
#                   that is already inside it, with NET_ADMIN and /dev/net/tun.
#
# What it does, in order
#   1. builds the Zephyr application twice — the shipping ABI, and the traced build
#   2. `nm`s both staticlibs for allocator symbols (scripts/check-no-allocator.sh)
#   3. creates the TAP interface and gives the host end an address on the device's subnet
#   4. runs the simulator in real time, waits for the port, and calls the EXISTING
#      scripts/run-conformance.sh — unmodified, not copied — with the simulator's address
#   5. reads the two memory gates off the same run's console (issue #13): the largest
#      PduSize a controller sent, against the generated SESSION_BUFFER's budget, and the
#      stack high-water mark
#   6. repeats for the traced build, then normalises its console into a raw event log and
#      compares it with the golden trace
#   7. tears the simulator and the interface down, on success and on failure
#
# Exit codes
#   0  everything passed
#   1  setup failed (no docker, no Zephyr tree, no TAP interface, the device would not start)
#   2  the oracle reported a failed test — propagated from scripts/run-conformance.sh
#   3  the trace is not equivalent to the golden file; the report names the first command
#      whose answers differ
#   4  a staticlib links an allocator
#   5  the buffer margin is gone: the largest PduSize the controller sent is above the
#      budget the generated SESSION_BUFFER allows (ADR-0007's safety factor, half the buffer)
#   6  the stack high-water mark could not be measured from this run
#
# The oracle's own exit code is never read here. `tests/device.js` exits 0 even when tests
# fail, and scripts/run-conformance.sh is the single place that knows to grep the output
# and exit 2 instead. This script calls that wrapper, unmodified, and reads *its* status.

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"

# The pinned image, the Zephyr tree and the application build, shared with the interactive
# path scripts/run-zephyr-device.sh (issue #15). The docker *run* invocation is not shared:
# this one publishes no port, and that is the difference between the two scripts.
# shellcheck source=scripts/lib/zephyr-build.sh
source "${SCRIPT_DIR}/lib/zephyr-build.sh"
source "${SCRIPT_DIR}/lib/large-tree-oracle.sh"

IMAGE="${OCA_ZEPHYR_IMAGE}"
BOARD="native_sim/native/64"
PORT=65000
IFACE="zeth"
# Resolved against the repo root in the inner half, so that the path is the container's when
# the run is inside the container and the caller's when it is not.
GOLDEN="tests/golden/conformance-trace.txt"
YAML=""
NO_GOLDEN=0
ENUMERATE=0
SWEEP=0
PROPERTY_LOAD=0
SKIP_PLAIN=0
KEEP=0
USE_DOCKER=1

# Zephyr's own convention for `zeth`, from samples/net/sockets/echo_server: the simulator is
# 192.0.2.1 and the host end of the TAP pair is 192.0.2.2. ADR-0008 wrote the two the other
# way round; the application's prj.conf is the authority and the check below keeps this
# script from drifting away from it.
DEVICE_IP="192.0.2.1"
HOST_IP="192.0.2.2"
PREFIX=24

while [[ $# -gt 0 ]]; do
  case "$1" in
    --board) BOARD="$2"; shift 2 ;;
    --port) PORT="$2"; shift 2 ;;
    --iface) IFACE="$2"; shift 2 ;;
    --golden) GOLDEN="$2"; shift 2 ;;
    --yaml) YAML="$(realpath -e -- "$2")"; shift 2 ;;
    --no-golden) NO_GOLDEN=1; shift ;;
    --enumerate) ENUMERATE=1; NO_GOLDEN=1; shift ;;
    --sweep) SWEEP=1; NO_GOLDEN=1; shift ;;
    --property-load) PROPERTY_LOAD=1; NO_GOLDEN=1; shift ;;
    --skip-plain) SKIP_PLAIN=1; shift ;;
    --keep) KEEP=1; shift ;;
    --no-docker) USE_DOCKER=0; shift ;;
    -h|--help) sed -n '2,50p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown option $1" >&2; exit 1 ;;
  esac
done

# A YAML supplied explicitly to this harness is the only selection for a Zephyr run.
unset OCA_DEVICE_YAML

if [[ "${PROPERTY_LOAD}" -eq 1 && ( "${ENUMERATE}" -eq 1 || "${SWEEP}" -eq 1 ) ]]; then
  echo "error: --property-load runs with a single description" >&2
  exit 1
fi

if [[ "${SWEEP}" -eq 1 && ( "${ENUMERATE}" -eq 1 || -n "${YAML}" ) ]]; then
  echo "error: --sweep uses the generator for its own descriptions" >&2
  exit 1
fi

if [[ "${NO_GOLDEN}" -eq 1 && "${SKIP_PLAIN}" -eq 1 ]]; then
  echo "error: --skip-plain requires the traced build and golden comparison" >&2
  exit 1
fi

APP="${REPO_ROOT}/zephyr/oca-conformance"

# --- outer half: build the pinned image and re-enter it ---------------------------------

if [[ "${USE_DOCKER}" -eq 1 ]]; then
  oca_zephyr_build_image "${REPO_ROOT}" || exit 1

  inner=(scripts/run-zephyr-conformance.sh --no-docker
         --board "${BOARD}" --port "${PORT}" --iface "${IFACE}" --golden "${GOLDEN}")
  [[ "${SKIP_PLAIN}" -eq 1 ]] && inner+=(--skip-plain)
  [[ "${KEEP}" -eq 1 ]] && inner+=(--keep)
  [[ "${NO_GOLDEN}" -eq 1 ]] && inner+=(--no-golden)
  [[ "${ENUMERATE}" -eq 1 ]] && inner+=(--enumerate)
  [[ "${SWEEP}" -eq 1 ]] && inner+=(--sweep)
  [[ "${PROPERTY_LOAD}" -eq 1 ]] && inner+=(--property-load)
  yaml_mount=()
  if [[ "${YAML}" == "${REPO_ROOT}/"* ]]; then
    inner+=(--yaml "/workdir/${YAML#"${REPO_ROOT}/"}")
  elif [[ -n "${YAML}" ]]; then
    yaml_mount=(-v "${YAML}:/tmp/oca-device.yaml:ro")
    inner+=(--yaml /tmp/oca-device.yaml)
  fi

  # NET_ADMIN and /dev/net/tun are the price ADR-0008 knowingly paid for testing the real
  # stack, and `--user root` is the rest of it: creating a TAP interface is a privileged
  # operation. The container has its own network namespace, so `zeth` is isolated to it and
  # nothing on the developer's machine is touched. Everything the run writes goes to /tmp
  # inside the container rather than into the bind-mounted repo, so a root-owned artefact
  # cannot be left behind on the host.
  echo >&2
  echo "running the conformance harness inside the container ..." >&2
  exec docker run --rm \
    --user root \
    --cap-add=NET_ADMIN \
    --device=/dev/net/tun \
    -e OCA_ZEPHYR_LARGE_BUILD_DIR -e OCA_LARGE_HOST_CARGO_DIR \
    "${yaml_mount[@]}" -v "${REPO_ROOT}:/workdir" -w /workdir "${IMAGE}" \
    bash -lc "$(printf '%q ' "${inner[@]}")"
fi

# --- inner half: everything below runs inside the container ------------------------------

oca_zephyr_require_tree || exit 1

# The address in prj.conf is what the image actually answers on. Reading it back rather than
# trusting this script's copy means a change to one of the two cannot leave the harness
# dialling an address nothing is listening on.
if ! grep -q "^CONFIG_NET_CONFIG_MY_IPV4_ADDR=\"${DEVICE_IP}\"$" "${APP}/prj.conf"; then
  echo "error: ${APP}/prj.conf does not configure ${DEVICE_IP}; this script and the" >&2
  echo "application disagree about the device's address." >&2
  exit 1
fi

GOLDEN="${REPO_ROOT}/${GOLDEN#/}"

# Out of the bind mount: this half runs as root, and a root-owned target/ on a developer's
# machine is a nasty parting gift. The Zephyr build directories carry their own cargo target
# directory (zephyr/cmake/oca-ffi.cmake), so nothing lands in the repo either.
WORK="${OCA_CONFORMANCE_WORK:-/tmp/oca-zephyr-conformance}"
rm -rf "${WORK}"
mkdir -p "${WORK}"

# --keep has to cross the container boundary to be useful: WORK is inside a --rm container
# and goes with it. The evidence a failure needs — both consoles, the raw event log and the
# normalised trace — is copied into the repo instead, owned by whoever owns the repo rather
# than by the root this half runs as.
KEPT="${REPO_ROOT}/target/zephyr-conformance"
BUILD_ROOT="${WORK}"
if [[ "${NO_GOLDEN}" -eq 1 ]]; then
  BUILD_ROOT="${OCA_ZEPHYR_LARGE_BUILD_DIR:-${WORK}}"
  if [[ "${ENUMERATE}" -eq 1 ]]; then
    KEPT+=/large-explorer
  elif [[ "${SWEEP}" -eq 1 ]]; then
    KEPT+=/large-zephyr-sweep
  else
    KEPT+=/large-zephyr
  fi
fi

keep_artifacts() {
  [[ "${KEEP}" -eq 1 ]] || return 0
  mkdir -p "${KEPT}"
  for artifact in "${WORK}"/*console.txt "${WORK}"/*stderr.txt "${WORK}/raw.log" \
                  "${WORK}/trace.txt" "${WORK}/oracle.log" "${WORK}"/workload-*.log; do
    [[ -f "${artifact}" ]] && cp "${artifact}" "${KEPT}/"
  done
  chown -R --reference="${REPO_ROOT}" "${KEPT}" 2>/dev/null || true
  echo "consoles and traces copied to target/zephyr-conformance/" >&2
}

SIM_PID=""
HOST_PID=""
IFACE_UP=0
SUMMARY_EMITTED=0
stop_simulator() {
  if [[ -n "${SIM_PID}" ]] && kill -0 "${SIM_PID}" 2>/dev/null; then
    # SIGTERM, not SIGKILL: native_sim turns it into a graceful nsi_exit(), which flushes
    # the console. The raw event log lives on that console, so killing the process outright
    # would throw the trace away.
    kill -TERM "${SIM_PID}" 2>/dev/null || true
    wait "${SIM_PID}" 2>/dev/null || true
  fi
  SIM_PID=""
}

stop_host() {
  if [[ -n "${HOST_PID}" ]]; then
    kill -TERM "${HOST_PID}" 2>/dev/null || true
    wait "${HOST_PID}" 2>/dev/null || true
    HOST_PID=""
  fi
}

cleanup() {
  local status=$?
  stop_simulator
  stop_host
  if [[ "${NO_GOLDEN}" -eq 1 && "${SUMMARY_EMITTED}" -eq 0 ]]; then
    printf 'LARGE-TREE runtime=zephyr setup-exit=%s tests=unavailable\n' "${status}"
  fi
  if [[ "${IFACE_UP}" -eq 1 ]]; then
    ip link del "${IFACE}" 2>/dev/null || true
    IFACE_UP=0
  fi
  keep_artifacts
  return "${status}"
}
trap cleanup EXIT

echo "zephyr: $(cd "${ZEPHYR_BASE}" && git describe --tags --always 2>/dev/null || echo unknown)" >&2
echo "board:  ${BOARD}" >&2
echo "rustc:  $(rustc --version)" >&2

# --- the oracle's own clone --------------------------------------------------------------

if [[ "${NO_GOLDEN}" -eq 0 && ! -f "${REPO_ROOT}/.reference/aes70js-testsuite/tests/device.js" ]]; then
  echo "no .reference/aes70js-testsuite in the repo; using the image's own clone" >&2
  mkdir -p "${REPO_ROOT}/.reference"
  ln -sfn /opt/aes70js-testsuite "${REPO_ROOT}/.reference/aes70js-testsuite"
fi

# The golden path needs the factory for trace tooling. The Explorer proxy
# uses the same release build as the host oracle step.
if [[ "${ENUMERATE}" -eq 1 ]]; then
  cargo_host="${OCA_LARGE_HOST_CARGO_DIR:-${WORK}/cargo-host}"
  CARGO_TARGET_DIR="${cargo_host}" cargo build --locked --release -p oca-factory
  FACTORY="${cargo_host}/release/oca-factory"
elif [[ "${NO_GOLDEN}" -eq 0 ]]; then
  echo >&2
  echo "building oca-factory (for trace-replay and trace-diff) ..." >&2
  CARGO_TARGET_DIR="${WORK}/cargo-host" cargo build --locked -p oca-factory
  FACTORY="${WORK}/cargo-host/debug/oca-factory"
else
  oca_large_prepare_oracle "${REPO_ROOT}" "${WORK}/oracle"
  if [[ "${PROPERTY_LOAD}" -eq 1 ]]; then
    cargo_host="${OCA_LARGE_HOST_CARGO_DIR:-${WORK}/cargo-host}"
    CARGO_TARGET_DIR="${cargo_host}" cargo build --locked --release -p oca-factory --example property_load
    LOAD="${cargo_host}/release/examples/property_load"
  fi
fi

# --- build a Zephyr image ------------------------------------------------------------------

build_image() {
  local dir="$1"; shift
  local network=()
  if [[ "${NO_GOLDEN}" -eq 1 ]]; then
    # Explicitly restore the tuned settings after a baseline build. Removing
    # the CMake cache entries alone can leave west using the old .config.
    network+=("-DCONFIG_OCA_CONFORMANCE_TIMING=y"
              "-DCONFIG_ETH_NATIVE_TAP_RX_TIMEOUT=1" "-DCONFIG_SYS_CLOCK_TICKS_PER_SEC=1000")
  fi
  oca_zephyr_west_build "${dir}" "${APP}" "${BOARD}" \
    "-DCONFIG_OCA_CONFORMANCE_PORT=${PORT}" "-DOCA_DEVICE_YAML=${YAML}" "${network[@]}" "$@"
}

if [[ "${SWEEP}" -eq 0 && "${SKIP_PLAIN}" -eq 0 && "${PROPERTY_LOAD}" -eq 0 ]]; then
  echo >&2
  echo "=== building the Zephyr application (shipping ABI) ===" >&2
  build_image "${BUILD_ROOT}/build-plain" || exit $?
fi

if [[ "${NO_GOLDEN}" -eq 0 ]]; then
  echo >&2
  echo "=== building the Zephyr application (traced) ===" >&2
  build_image "${WORK}/build-trace" "-DCONFIG_OCA_CONFORMANCE_TRACE=y" || exit $?
fi

# --- the TAP interface ---------------------------------------------------------------------
#
# The simulator's ethernet driver attaches to this interface with TUNSETIFF; creating it here,
# persistent and already addressed, is what net-tools' net_setup.sh does and it removes the
# race in the other order (Zephyr creating the interface, the harness racing to configure it
# before the oracle dials). The container has its own network namespace, so nothing outside
# it sees `zeth`.

echo >&2
echo "=== bringing up ${IFACE} (${HOST_IP}/${PREFIX}, device on ${DEVICE_IP}) ===" >&2
ip link del "${IFACE}" 2>/dev/null || true
if ! ip tuntap add mode tap dev "${IFACE}"; then
  echo "error: could not create the TAP interface ${IFACE}." >&2
  echo "The container needs --cap-add=NET_ADMIN and --device=/dev/net/tun (ADR-0008)." >&2
  exit 1
fi
IFACE_UP=1
ip address add "${HOST_IP}/${PREFIX}" dev "${IFACE}"
ip link set dev "${IFACE}" up
ip -o address show "${IFACE}" >&2

# --- the oracle, once per image --------------------------------------------------------------

start_simulator() {
  local dir="$1"
  local name; name="$(basename "${dir}")"
  local elf="${dir}/zephyr/zephyr.exe"

  # `--rt` is CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME's command-line half
  # (scripts/native_simulator/native/src/timer_model.c). The Kconfig symbol already turns it
  # on; passing the switch as well means a build whose configuration silently lost the
  # symbol still runs against wall time instead of failing as a protocol bug.
  "${elf}" --rt >"${WORK}/${name}-console.txt" 2>"${WORK}/${name}-stderr.txt" &
  SIM_PID=$!

  # Byte for byte how scripts/run-golden-trace.sh and scripts/run-ffi-conformance.sh wait,
  # and that is not a style choice: the probe is a connection like any other, so it consumes
  # session 1 and shifts every session number in the trace. SessionId is part of the golden
  # file's key, so a different wait invalidates the golden file wholesale.
  local waited=0
  until (exec 3<>"/dev/tcp/${DEVICE_IP}/${PORT}") 2>/dev/null; do
    if ! kill -0 "${SIM_PID}" 2>/dev/null; then
      echo "error: the simulator exited before it listened on ${DEVICE_IP}:${PORT}:" >&2
      cat "${WORK}/${name}-console.txt" "${WORK}/${name}-stderr.txt" >&2
      KEEP=1
      return 1
    fi
    if [[ "${waited}" -ge 300 ]]; then
      echo "error: nothing listening on ${DEVICE_IP}:${PORT} after 30 s" >&2
      cat "${WORK}/${name}-console.txt" "${WORK}/${name}-stderr.txt" >&2
      KEEP=1
      return 1
    fi
    waited=$((waited + 1))
    sleep 0.1
  done
}

run_oracle() {
  local dir="$1"
  local name; name="$(basename "${dir}")"
  start_simulator "${dir}"

  local status=0
  "${SCRIPT_DIR}/run-conformance.sh" "${DEVICE_IP}:${PORT}" || status=$?
  stop_simulator
  if [[ "${status}" -ne 0 ]]; then
    echo "the conformance suite did not pass against ${name}" >&2
    KEEP=1
    exit "${status}"
  fi
}

explorer_read() {
  local runtime="$1" host="$2" port="$3" expected="$4" pid="$5"
  local deadline=120s
  if [[ "${runtime}" == zephyr ]]; then deadline=180s; fi
  timeout "${deadline}" node "${SCRIPT_DIR}/explorer-enumerate.mjs" "${host}" "${port}" "${expected}" "${pid}" \
    2> >(tee "${WORK}/${runtime}-explorer-stderr.txt" >&2) |
    awk '/^enum-ms=[0-9]+ objects=[0-9]+ property-reads=[0-9]+ not-implemented=[0-9]+ known-gap=[0-9]+ optional=[0-9]+ not-implemented-by-method=[^ ]+ failures=[0-9]+ peak-kib=/ {line=$0} END {if (line) print line}'
}

run_enumeration() {
  local dir="${BUILD_ROOT}/build-plain" expected="" host_address
  local zephyr_result="" host_result="" zephyr_status=0 host_status=0
  "${FACTORY}" spawn "${YAML:-${REPO_ROOT}/crates/oca-factory/examples/realistic.yaml}" \
    --bind 127.0.0.1 --port 0 --no-mdns >"${WORK}/host-console.txt" 2>&1 &
  HOST_PID=$!
  for ((attempt = 0; attempt < 300; attempt++)); do
    if grep -q '^ready ' "${WORK}/host-console.txt"; then break; fi
    if ! kill -0 "${HOST_PID}" 2>/dev/null; then break; fi
    sleep 0.1
  done
  if grep -q '^ready ' "${WORK}/host-console.txt"; then
    host_address="$(awk '/^listening on / {print $3; exit}' "${WORK}/host-console.txt")"
    expected="$(awk '/^[0-9]+ objects:$/ {print $1; exit}' "${WORK}/host-console.txt")"
    host_result="$(explorer_read host "${host_address%:*}" "${host_address##*:}" "${expected}" "${HOST_PID}")" ||
      host_status=$?
  else
    tail -40 "${WORK}/host-console.txt" >&2
    host_status=1
  fi

  stop_host

  # Use the factory's count for both enumerations. This also catches a Zephyr
  # image built for a different description.
  if [[ -n "${expected}" ]] && start_simulator "${dir}"; then
    zephyr_result="$(explorer_read zephyr "${DEVICE_IP}" "${PORT}" "${expected}" "${SIM_PID}")" ||
      zephyr_status=$?
  else
    zephyr_status=1
  fi
  stop_simulator

  if [[ -z "${zephyr_result}" && "${zephyr_status}" -eq 0 ]]; then zephyr_status=1; fi
  if [[ -z "${host_result}" && "${host_status}" -eq 0 ]]; then host_status=1; fi
  local unavailable="enum-ms=unavailable objects=unavailable property-reads=unavailable not-implemented=unavailable known-gap=unavailable optional=unavailable not-implemented-by-method=unavailable failures=unavailable peak-kib=unavailable"
  zephyr_result="${zephyr_result:-${unavailable}}"
  host_result="${host_result:-${unavailable}}"
  printf 'LARGE-TREE explorer-zephyr-exit=%s zephyr-%s explorer-host-exit=%s host-%s\n' \
    "${zephyr_status}" "${zephyr_result// / zephyr-}" "${host_status}" "${host_result// / host-}"
  SUMMARY_EMITTED=1
  if ((zephyr_status != 0 || host_status != 0)); then
    KEEP=1
    return 1
  fi
}

if [[ "${ENUMERATE}" -eq 1 ]]; then
  run_enumeration
  exit 0
fi

# --- the two memory gates, read off the run that just happened ------------------------------
#
# Issue #13. Both numbers come out of the console the oracle run already produced: no second
# device, no second oracle pass, no measurement build. The device counts the PduSize
# (SessionStats::largest_pdu, reached through oca_largest_pdu()) and paints its own stack; the
# shim prints each number when it grows, so the last line of each kind is the answer.

report_gates() {
  local dir="$1"
  local name; name="$(basename "${dir}")"
  local console="${WORK}/${name}-console.txt"

  # --- buffer margin ---------------------------------------------------------------------
  #
  # The threshold is not a new number. ADR-0007 derives SESSION_BUFFER as the worst batch its
  # model expects times a safety factor of two, and ADR-0008 asks for a gate that fires when
  # "the margin against the generated SESSION_BUFFER falls below ~50 %" — the same factor,
  # read from the other end. So the budget is half the buffer, and the library exports it as
  # OCA_SESSION_PDU_BUDGET rather than letting this script re-derive it.
  local margin
  margin="$(grep '^oca-margin: ' "${console}" | tail -n 1 || true)"
  if [[ -z "${margin}" ]]; then
    echo "error: ${name} reported no buffer margin. The shim prints 'oca-margin: ' lines" >&2
    echo "from its poll loop; see zephyr/oca-conformance/src/main.c." >&2
    KEEP=1
    exit 5
  fi

  local largest budget buffer forced
  read -r largest budget buffer forced <<<"$(awk '{print $3, $5, $7, $9}' <<<"${margin}")"

  awk -v largest="${largest}" -v budget="${budget}" -v buffer="${buffer}" -v name="${name}" \
    'BEGIN {
       printf "buffer margin (%s): largest PduSize %d B, budget %d B, session buffer %d B\n",
              name, largest, budget, buffer
       printf "                    %.1f %% of the buffer used, %d B of margin left\n",
              100 * largest / buffer, buffer - largest
     }' >&2

  if [[ "${forced}" -ne 0 ]]; then
    echo "warning: SESSION_BUFFER is FORCED below its derived size by the device" >&2
    echo "description's acknowledgement key. The margin above is what that bought." >&2
  fi

  if [[ "${largest}" -gt "${budget}" ]]; then
    echo >&2
    echo "error: the buffer margin is gone. A controller sent ${largest} bytes against a" >&2
    echo "budget of ${budget} — half the generated ${buffer}-byte session buffer, which is" >&2
    echo "the safety factor ADR-0007's derivation multiplies by. The derivation rests on one" >&2
    echo "capture and scales with our own tree, so this means the tree has outgrown it. The" >&2
    echo "failure being guarded against is not memory exhaustion; it is the honest controller" >&2
    echo "whose legal batch does not fit and loses its session with no clue on its side." >&2
    KEEP=1
    exit 5
  fi

  # --- stack high-water mark --------------------------------------------------------------
  #
  # Not Zephyr's thread analyzer: it `depends on !ARCH_POSIX`, because a Zephyr thread on this
  # board runs on a host pthread's stack and ignores the Zephyr-allocated one. The application
  # therefore paints and scans the stack it really runs on, which is the analyzer's own
  # method applied to the right memory. The number is x86-64's and does not transfer to a
  # Cortex-M; see docs/dev/zephyr-conformance.md.
  local stack
  stack="$(grep '^oca-stack: high-water ' "${console}" | tail -n 1 || true)"
  if [[ -z "${stack}" ]]; then
    echo "error: ${name} reported no stack high-water mark. The shim paints its stack" >&2
    echo "before serve() and scans it from the poll loop; see main.c and prj.conf" >&2
    echo "(CONFIG_THREAD_STACK_INFO, CONFIG_ARCH_POSIX_UPDATE_STACK_INFO)." >&2
    KEEP=1
    exit 6
  fi
  if [[ "${stack}" == *"WINDOW EXHAUSTED"* ]]; then
    echo "error: the stack probe window was filled, so ${stack#oca-stack: } is a lower" >&2
    echo "bound rather than a measurement. Raise STACK_PROBE_BYTES in main.c and re-run." >&2
    KEEP=1
    exit 6
  fi
  echo "stack high-water (${name}): ${stack#oca-stack: high-water }" >&2
  grep '^oca-stack: real stack ' "${console}" | tail -n 1 >&2 || true
}

run_large_case() {
  local dir="$1" log="$2" status=0
  OCA_ORACLE_RESULT=startup-failed
  OCA_ORACLE_MS=unavailable
  OCA_ORACLE_TESTS=unavailable
  LARGE_GATE=unavailable
  if start_simulator "${dir}"; then
    oca_large_run_oracle "${DEVICE_IP}:${PORT}" "${log}" || status=$?
  else
    status=1
  fi
  stop_simulator
  local gate_status=0
  (report_gates "${dir}") || gate_status=$?
  case "${gate_status}" in
    0) LARGE_GATE=pass ;;
    5) LARGE_GATE=pdu-gate ;;
    6) LARGE_GATE=stack-gate ;;
    *) LARGE_GATE=error ;;
  esac
  if [[ "${status}" -eq 0 ]]; then status="${gate_status}"; fi
  return "${status}"
}

read_large_console() {
  local console="$1"
  LARGE_PDU="$(awk '/^oca-margin: / {value=$3} END {print value ? value : "unavailable"}' "${console}")"
  LARGE_STACK="$(awk '/^oca-stack: high-water / {value=$3} END {print value ? value : "unavailable"}' "${console}")"
  LARGE_OBJECTS="$(awk '/^oca-conformance: listening / {print $5; exit}' "${console}")"
}

if [[ "${SWEEP}" -eq 1 ]]; then
  largest_pass=0
  status=0
  cases=()
  mkdir -p "${KEPT}"
  # This is the build left by the oracle and Explorer steps. Use it first.
  for groups in 60 10 20 30 40; do
    objects=$((groups * 50 + 3))
    if [[ "${groups}" -eq 60 ]]; then
      YAML="${REPO_ROOT}/crates/oca-factory/tests/fixtures/large-tree.yaml"
    else
      YAML="${WORK}/device-${objects}.yaml"
      python3 "${REPO_ROOT}/tools/generate_large_tree.py" --groups "${groups}" >"${YAML}"
    fi
    dir="${BUILD_ROOT}/build-plain"
    if build_image "${dir}"; then
      if run_large_case "${dir}" "${KEPT}/oracle-${objects}.log"; then
        if ((objects > largest_pass)); then largest_pass="${objects}"; fi
      else
        status=1
      fi
      read_large_console "${WORK}/build-plain-console.txt"
      cases+=("${objects}:${OCA_ORACLE_RESULT}@${OCA_ORACLE_MS}:${LARGE_GATE}:${LARGE_PDU}:${LARGE_STACK}[${OCA_ORACLE_TESTS}]")
      cp "${WORK}/build-plain-console.txt" "${KEPT}/device-${objects}.log"
      cp "${WORK}/build-plain-stderr.txt" "${KEPT}/device-${objects}.stderr"
    else
      status=1
      cases+=("${objects}:build-failed")
    fi
  done
  chown -R --reference="${REPO_ROOT}" "${KEPT}" 2>/dev/null || true
  printf 'LARGE-TREE runtime=zephyr-sweep largest-passing-objects=%s cases=%s\n' \
    "${largest_pass}" "$(IFS=';'; printf '%s' "${cases[*]}")"
  SUMMARY_EMITTED=1
  exit "${status}"
fi

run_workload() {
  local dir="$1" variant="$2" status=0 mode run
  local console="${WORK}/workload-${variant}-console.txt"
  local log="${WORK}/workload-${variant}.log"
  WORKLOAD=unavailable
  WORKLOAD_LOOP=unavailable
  if start_simulator "${dir}"; then
    for mode in latency sample; do
      for run in 1 2 3; do
        printf '%s-%s ' "${mode}" "${run}" >>"${log}"
        OCA_LOAD_ALL_THREADS=1 timeout 15s "${LOAD}" \
          "${DEVICE_IP}:${PORT}" 0 "${SIM_PID}" "${mode}" >>"${log}" 2>&1 || {
          status=$?
          break 2
        }
      done
    done
    # Give the simulator time to consume the final FIN and log the counters.
    sleep 0.2
  else
    status=1
  fi
  stop_simulator
  cp "${WORK}/build-plain-console.txt" "${console}"
  cp "${WORK}/build-plain-stderr.txt" "${WORK}/workload-${variant}-stderr.txt"
  WORKLOAD_LOOP="$(awk '/^oca-timing: / {
      for (i = 2; i <= NF; i++) {
        split($i, field, "="); total[field[1]] += field[2]
      }
      lines++
    } END {
      if (lines) printf "reports=%d,poll-us=%d,recv-us=%d,feed-us=%d,send-us=%d,nodelay-errors=%d",
        lines, total["poll-us"], total["recv-us"], total["feed-us"], total["send-us"],
        total["nodelay-errors"]
    }' "${console}")"
  WORKLOAD_LOOP="${WORKLOAD_LOOP:-unavailable}"
  if [[ -f "${log}" ]]; then
    cat "${log}" >&2
    WORKLOAD="$(awk '/^(latency|sample)-[0-9]+ (commands-per-phase|objects)=/ {
        gsub(/ /, ","); printf "%s%s", sep, $0; sep=";"
      }' "${log}")"
    WORKLOAD="${WORKLOAD:-unavailable}"
  fi
  return "${status}"
}

if [[ "${NO_GOLDEN}" -eq 1 ]]; then
  dir="${BUILD_ROOT}/build-plain"
  workload=unavailable
  workload_loop=unavailable
  load_status=skipped
  baseline_workload=unavailable
  baseline_loop=unavailable
  baseline_status=skipped
  if [[ "${PROPERTY_LOAD}" -eq 1 ]]; then
    # Reconfigure in place so both images use the same Rust library and the
    # optimized build is ready for the oracle, Explorer and first sweep case.
    KEEP=1
    baseline_status=0
    if build_image "${dir}" -DCONFIG_ETH_NATIVE_TAP_RX_TIMEOUT=50 -DCONFIG_SYS_CLOCK_TICKS_PER_SEC=100; then
      run_workload "${dir}" baseline || baseline_status=$?
      baseline_workload="${WORKLOAD}"
      baseline_loop="${WORKLOAD_LOOP}"
    else
      baseline_status=build-failed
    fi
    build_image "${dir}" || exit $?
    load_status=0
    run_workload "${dir}" tuned || load_status=$?
    workload="${WORKLOAD}"
    workload_loop="${WORKLOAD_LOOP}"
  fi
  status=0
  run_large_case "${dir}" "${WORK}/oracle.log" || status=$?
  read_large_console "${WORK}/build-plain-console.txt"
  printf 'LARGE-TREE conformance=%s oracle-ms=%s largest-pdu=%s stack-high-water=%s objects=%s gates=%s baseline-load-exit=%s baseline-load=%s baseline-loop=%s load-exit=%s load=%s loop=%s tests=%s\n' \
    "${OCA_ORACLE_RESULT}" "${OCA_ORACLE_MS}" "${LARGE_PDU}" "${LARGE_STACK}" "${LARGE_OBJECTS:-unavailable}" \
    "${LARGE_GATE}" "${baseline_status}" "${baseline_workload}" "${baseline_loop}" \
    "${load_status}" "${workload}" "${workload_loop}" "${OCA_ORACLE_TESTS}"
  SUMMARY_EMITTED=1
  if [[ "${status}" -eq 0 && "${PROPERTY_LOAD}" -eq 1 &&
        ( "${load_status}" != 0 || "${baseline_status}" != 0 ) ]]; then status=1; fi
  KEEP=1
  exit "${status}"
fi

if [[ "${SKIP_PLAIN}" -eq 0 ]]; then
  echo >&2
  echo "=== oracle against the shipping ABI, over Zephyr's TCP/IP stack ===" >&2
  run_oracle "${WORK}/build-plain"
  report_gates "${WORK}/build-plain"
fi

echo >&2
echo "=== oracle against the traced build, over Zephyr's TCP/IP stack ===" >&2
run_oracle "${WORK}/build-trace"
report_gates "${WORK}/build-trace"

# --- the golden trace -------------------------------------------------------------------------

echo >&2
echo "normalising the raw event log ..." >&2
sed -n 's/^oca-trace: //p' "${WORK}/build-trace-console.txt" >"${WORK}/raw.log"
if [[ ! -s "${WORK}/raw.log" ]]; then
  echo "error: the simulator's console carried no raw event log." >&2
  echo "The traced image prints lines prefixed 'oca-trace: '; see" >&2
  echo "zephyr/oca-conformance/src/main.c and docs/dev/zephyr-conformance.md." >&2
  KEEP=1
  exit 1
fi

"${FACTORY}" trace-replay "${WORK}/raw.log" "${WORK}/trace.txt"

if [[ ! -f "${GOLDEN}" ]]; then
  echo "error: no golden trace at ${GOLDEN}" >&2
  exit 1
fi

echo >&2
echo "comparing with the golden trace ..." >&2
if ! "${FACTORY}" trace-diff "${GOLDEN}" "${WORK}/trace.txt"; then
  echo >&2
  echo "The Zephyr build does not answer the oracle like the host build. Equivalence here" >&2
  echo "is a multiset on (session, ONo, MethodID); see docs/dev/golden-trace.md." >&2
  KEEP=1
  exit 3
fi

echo >&2
echo "the Zephyr build is green: the oracle passed over Zephyr's own TCP/IP stack, the run's" >&2
echo "normalised trace matches ${GOLDEN}, and both memory gates held." >&2
