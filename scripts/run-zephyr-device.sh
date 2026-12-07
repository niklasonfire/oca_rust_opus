#!/usr/bin/env bash
# Run the Zephyr **Device** interactively and publish its port to the host, so that AES70
# Explorer — or anything else that speaks OCP.1 — can be pointed at it by hand (issue #15).
#
#   scripts/run-zephyr-device.sh          # then: scripts/run-explorer.sh 127.0.0.1:65000
#
# This is the second, opt-in path beside scripts/run-zephyr-conformance.sh. It builds the
# same application, in the same pinned container, on the same TAP interface — and then simply
# stays running instead of driving the oracle and tearing down. The gate is untouched: it
# still publishes no port, and its isolation is what makes it safe to run on a developer's
# machine. Nothing here changes what it does.
#
# See docs/dev/zephyr-explorer.md for the manual procedure, including what to type into
# Explorer.
#
# Usage:
#   scripts/run-zephyr-device.sh [options]
#
#   --port PORT     TCP port the Device serves on, inside the simulator (default 65000).
#   --host-port N   Port to publish on the host (default: the same as --port).
#   --bind ADDR     Host address to publish on (default 127.0.0.1 — this machine only).
#                   Pass 0.0.0.0 to let another machine on the LAN reach the Device.
#   --board BOARD   Zephyr board to build for (default native_sim/native/64).
#   --iface NAME    TAP interface to create inside the container (default zeth).
#   --trace         Build the traced image, which prints the raw event log to the console.
#   --fresh         Discard the cached build volume and build from scratch.
#   --no-docker     Run the work directly instead of entering the container. For a shell
#                   that is already inside it, with NET_ADMIN and /dev/net/tun.
#   --advertise A   Address the banner tells the user to type (internal; the outer half
#                   passes the published address through to the inner half).
#
# How the Device's port reaches the host
#
#   Explorer                host loopback            container                simulator
#   ────────                ─────────────            ─────────                ─────────
#   tcp:127.0.0.1:65000 ──▶ 127.0.0.1:65000 ──▶ docker -p ──▶ socat ──▶ 192.0.2.1:65000
#                                                             (zeth)     Zephyr's own stack
#
# Two hops, and each is there for a reason:
#
# * `docker -p` cannot reach 192.0.2.1 by itself. That address does not belong to Linux at
#   all — it belongs to Zephyr's IP stack inside the simulator process, reachable only across
#   the TAP interface, whose Linux end is 192.0.2.2. Docker publishes a *container* port.
# * `socat` is what turns the published container port into a connection on the TAP subnet.
#   It is a plain TCP relay: no OCP.1 knowledge, no framing, no buffering decisions, so the
#   PDUs the Device answers with are the bytes Explorer receives. It is already in the pinned
#   image, so the mechanism costs no change to the image the gate builds.
#
# The alternative — DNAT inside the container — needs iptables (absent from the image) and a
# namespaced `net.ipv4.ip_forward` the container cannot set without more privilege than the
# gate already asks for. The relay is the simplest thing that genuinely works.
#
# TEST-NET-1 (192.0.2.0/24) stays inside the container's network namespace either way. The
# host never learns a route to it, and nothing on the developer's machine is reconfigured;
# the only thing that appears on the host is the published port, and it is bound to loopback
# unless `--bind` says otherwise.
#
# Exit codes
#   0  the Device ran and was stopped with Ctrl-C
#   1  setup failed (no docker, no Zephyr tree, no TAP interface, the Device would not start)
#   4  the staticlib links an allocator

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"

# The pinned image, the Zephyr tree and the application build, shared with the gate.
# shellcheck source=scripts/lib/zephyr-build.sh
source "${SCRIPT_DIR}/lib/zephyr-build.sh"

BOARD="native_sim/native/64"
PORT=65000
HOST_PORT=""
BIND="127.0.0.1"
IFACE="zeth"
TRACE=0
FRESH=0
USE_DOCKER=1
ADVERTISE=""

# A named docker volume, not a bind mount into the repo: this runs as root, and the build is
# worth keeping between runs — an interactive tool that spends five minutes rebuilding before
# every session does not get used. `--fresh` empties it; `docker volume rm` removes it.
VOLUME="oca-zephyr-device"

# Zephyr's own convention for `zeth`, and the same two addresses the gate uses: the simulator
# is 192.0.2.1 and the Linux end of the TAP pair is 192.0.2.2. prj.conf is the authority and
# the check below keeps this script from drifting away from it.
DEVICE_IP="192.0.2.1"
HOST_IP="192.0.2.2"
PREFIX=24

while [[ $# -gt 0 ]]; do
  case "$1" in
    --port) PORT="$2"; shift 2 ;;
    --host-port) HOST_PORT="$2"; shift 2 ;;
    --bind) BIND="$2"; shift 2 ;;
    --board) BOARD="$2"; shift 2 ;;
    --iface) IFACE="$2"; shift 2 ;;
    --trace) TRACE=1; shift ;;
    --fresh) FRESH=1; shift ;;
    --no-docker) USE_DOCKER=0; shift ;;
    --advertise) ADVERTISE="$2"; shift 2 ;;
    -h|--help) sed -n '2,61p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown option $1" >&2; exit 1 ;;
  esac
done

HOST_PORT="${HOST_PORT:-${PORT}}"
APP="${REPO_ROOT}/zephyr/oca-conformance"

# --- outer half: build the pinned image and re-enter it, with the port published ----------

if [[ "${USE_DOCKER}" -eq 1 ]]; then
  oca_zephyr_build_image "${REPO_ROOT}" || exit 1

  inner=(scripts/run-zephyr-device.sh --no-docker
         --board "${BOARD}" --port "${PORT}" --iface "${IFACE}"
         --advertise "${BIND}:${HOST_PORT}")
  [[ "${TRACE}" -eq 1 ]] && inner+=(--trace)
  [[ "${FRESH}" -eq 1 ]] && inner+=(--fresh)

  # The three flags ADR-0008 records for a TAP interface — the capability, the device node,
  # and the root the image's default account is not — plus the one thing the gate does not
  # do: `-p`, which is this script's entire reason to exist. It defaults to 127.0.0.1, so the
  # Device is reachable from this machine and from nowhere else.
  #
  # `--rm` and the container's own network namespace mean teardown is guaranteed twice over:
  # the inner half deletes the interface on its way out, and if it never gets the chance, the
  # namespace goes when the container does.
  docker_flags=(--rm
                --user root
                --cap-add=NET_ADMIN
                --device=/dev/net/tun
                -p "${BIND}:${HOST_PORT}:${PORT}"
                -v "${REPO_ROOT}:/workdir" -w /workdir
                -v "${VOLUME}:/work")

  # A TTY when there is one to inherit, so Ctrl-C arrives as a signal to the container's
  # foreground process group. Without one, `docker run`'s --sig-proxy forwards it instead;
  # either way the inner half's trap runs.
  if [[ -t 0 && -t 1 ]]; then
    docker_flags+=(-it)
  fi

  echo >&2
  echo "starting the Zephyr device inside the container ..." >&2
  exec docker run "${docker_flags[@]}" "${OCA_ZEPHYR_IMAGE}" \
    bash -lc "$(printf '%q ' "${inner[@]}")"
fi

# --- inner half: everything below runs inside the container -------------------------------

oca_zephyr_require_tree || exit 1

if ! command -v socat >/dev/null 2>&1; then
  echo "error: socat is not installed in this container. It is what relays the published" >&2
  echo "port onto the TAP subnet; the pinned image ships it at /usr/bin/socat." >&2
  exit 1
fi

# The address in prj.conf is what the image actually answers on. Reading it back rather than
# trusting this script's copy means a change to one of the two cannot leave the relay dialling
# an address nothing is listening on.
if ! grep -q "^CONFIG_NET_CONFIG_MY_IPV4_ADDR=\"${DEVICE_IP}\"$" "${APP}/prj.conf"; then
  echo "error: ${APP}/prj.conf does not configure ${DEVICE_IP}; this script and the" >&2
  echo "application disagree about the device's address." >&2
  exit 1
fi

WORK="${OCA_DEVICE_WORK:-/work}"
mkdir -p "${WORK}"
if [[ "${FRESH}" -eq 1 ]]; then
  echo "discarding the cached build in ${WORK} ..." >&2
  rm -rf "${WORK:?}"/*
fi

if [[ "${TRACE}" -eq 1 ]]; then
  BUILD="${WORK}/build-trace"
else
  BUILD="${WORK}/build-plain"
fi

SIM_PID=""
RELAY_PID=""
IFACE_UP=0

# Both of these run from the traps below. shellcheck stops seeing that once a script ends in
# an unconditional `exit`, which this one does when the simulator dies on its own.
# shellcheck disable=SC2329
stop_simulator() {
  if [[ -n "${SIM_PID}" ]] && kill -0 "${SIM_PID}" 2>/dev/null; then
    # SIGTERM, not SIGKILL: native_sim turns it into a graceful nsi_exit() that flushes the
    # console, which under --trace is the raw event log.
    kill -TERM "${SIM_PID}" 2>/dev/null || true
    wait "${SIM_PID}" 2>/dev/null || true
  fi
  SIM_PID=""
}

# shellcheck disable=SC2329
cleanup() {
  local status=$?
  if [[ -n "${RELAY_PID}" ]] && kill -0 "${RELAY_PID}" 2>/dev/null; then
    kill -TERM "${RELAY_PID}" 2>/dev/null || true
    wait "${RELAY_PID}" 2>/dev/null || true
  fi
  RELAY_PID=""
  stop_simulator
  if [[ "${IFACE_UP}" -eq 1 ]]; then
    ip link del "${IFACE}" 2>/dev/null || true
    IFACE_UP=0
  fi
  return "${status}"
}

# Ctrl-C and `docker stop` both land here: the handler exits, which runs the EXIT trap, which
# stops the relay, stops the simulator and removes the interface. The same path runs when the
# simulator dies on its own, so teardown is one piece of code for success and failure alike.
trap cleanup EXIT
trap 'echo >&2; echo "stopping ..." >&2; exit 0' INT
trap 'exit 143' TERM

echo "zephyr: $(cd "${ZEPHYR_BASE}" && git describe --tags --always 2>/dev/null || echo unknown)" >&2
echo "board:  ${BOARD}" >&2

# --- the image ----------------------------------------------------------------------------

echo >&2
if [[ "${TRACE}" -eq 1 ]]; then
  echo "=== building the Zephyr application (traced) ===" >&2
  oca_zephyr_west_build "${BUILD}" "${APP}" "${BOARD}" \
    "-DCONFIG_OCA_CONFORMANCE_PORT=${PORT}" "-DCONFIG_OCA_CONFORMANCE_TRACE=y" || exit $?
else
  echo "=== building the Zephyr application (shipping ABI) ===" >&2
  oca_zephyr_west_build "${BUILD}" "${APP}" "${BOARD}" \
    "-DCONFIG_OCA_CONFORMANCE_PORT=${PORT}" || exit $?
fi

# --- the TAP interface ---------------------------------------------------------------------
#
# Created first, persistent and already addressed — what Zephyr's own net_setup.sh does. The
# simulator's ethernet driver then attaches to it with TUNSETIFF instead of creating it, which
# removes the race in the other order. It lives in the container's network namespace and goes
# away with the container.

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

# --- the simulator --------------------------------------------------------------------------

echo >&2
echo "=== starting the simulator in real time ===" >&2
"${BUILD}/zephyr/zephyr.exe" --rt &
SIM_PID=$!

waited=0
until (exec 3<>"/dev/tcp/${DEVICE_IP}/${PORT}") 2>/dev/null; do
  if ! kill -0 "${SIM_PID}" 2>/dev/null; then
    echo "error: the simulator exited before it listened on ${DEVICE_IP}:${PORT}" >&2
    exit 1
  fi
  if [[ "${waited}" -ge 300 ]]; then
    echo "error: nothing listening on ${DEVICE_IP}:${PORT} after 30 s" >&2
    exit 1
  fi
  waited=$((waited + 1))
  sleep 0.1
done

# --- the relay ------------------------------------------------------------------------------
#
# 0.0.0.0 inside the container, because docker's published port arrives on the container's own
# interface, not on loopback. This does not conflict with the Device: 192.0.2.1 belongs to
# Zephyr's stack inside the simulator process, and Linux in this container holds only
# 192.0.2.2. `fork` gives each controller its own relay, so Explorer and a second controller
# get separate OCP.1 sessions — which is what the Device's per-session locking expects.
# `nodelay` on both sides, so a small response is not held back by Nagle against the delayed
# acknowledgement on the other end: OCP.1 is request/response with a heartbeat, exactly the
# traffic shape that interacts badly with those two.

socat "TCP-LISTEN:${PORT},bind=0.0.0.0,fork,reuseaddr,nodelay" \
      "TCP:${DEVICE_IP}:${PORT},nodelay" &
RELAY_PID=$!

ADVERTISE="${ADVERTISE:-${DEVICE_IP}:${PORT}}"
ADV_HOST="${ADVERTISE%:*}"
ADV_PORT="${ADVERTISE##*:}"
if [[ "${ADV_HOST}" == "0.0.0.0" ]]; then
  ADV_HOST="<this machine's LAN address>"
fi

cat >&2 <<BANNER

────────────────────────────────────────────────────────────────────────────
 The Zephyr device is up and reachable from the host.

   Host:  ${ADV_HOST}
   Port:  ${ADV_PORT}

 In AES70 Explorer, add it as a manual (static) device with that host and
 port — there is no discovery: the Zephyr build advertises no mDNS.

 On this machine, in a second terminal:

   scripts/run-explorer.sh ${ADV_HOST}:${ADV_PORT}
   then open http://localhost:8080

 Ctrl-C here stops the simulator and removes the TAP interface.
────────────────────────────────────────────────────────────────────────────

BANNER

# Wait for either to go, so a dead relay is reported rather than looking like a device that
# stopped answering. A trapped signal interrupts the sleep, which is what makes Ctrl-C prompt.
while kill -0 "${SIM_PID}" 2>/dev/null && kill -0 "${RELAY_PID}" 2>/dev/null; do
  sleep 1
done

if ! kill -0 "${SIM_PID}" 2>/dev/null; then
  echo "the simulator exited." >&2
else
  echo "the relay exited; the device is no longer reachable from the host." >&2
fi
exit 1
