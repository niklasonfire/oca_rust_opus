# shellcheck shell=bash
# Shared by the two scripts that build the Zephyr application:
#
#   scripts/run-zephyr-conformance.sh   the gate — oracle, golden trace, teardown, no host
#                                       reachability at all (issue #12)
#   scripts/run-zephyr-device.sh        the interactive path — the same image, left running,
#                                       with its port published to the host (issue #15)
#
# This file is sourced, never executed. It holds the three things both scripts have to agree
# on exactly — the pinned image, where the Zephyr tree is, and how the application is built —
# because those are the parts that are silently wrong when they are wrong. The `DEPENDS` list
# and the target triple already live in zephyr/cmake/oca-ffi.cmake for the same reason
# (issue #12); this is the shell half of that decision.
#
# What is deliberately NOT here: the docker *run* invocation. The gate runs the container with
# no published port and its own network namespace, and that isolation is the whole reason the
# gate is safe to run on a developer's machine. The interactive path publishes a port on
# purpose. Sharing a single `docker run` between them would be sharing the one line where the
# difference between the two lives, so each script spells its own out.

# The pin ADR-0008 requires: release tag *and* digest, in docker/zephyr-build/Dockerfile.
# See docs/dev/zephyr-container.md for the pairing with Zephyr v4.4.2.
OCA_ZEPHYR_IMAGE="oca-zephyr-build:v0.29.3"

# scripts/, resolved from this file rather than from the caller, so a caller in any directory
# reaches check-no-allocator.sh.
OCA_ZEPHYR_SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"

# Build the pinned image. Returns 1 when docker is missing, which is the one setup failure a
# caller can do something about (`--no-docker`, from a shell already inside the container).
oca_zephyr_build_image() {
  local repo_root="$1"

  if ! command -v docker >/dev/null 2>&1; then
    echo "error: docker not found; run with --no-docker from inside the container" >&2
    return 1
  fi

  echo "building ${OCA_ZEPHYR_IMAGE} from docker/zephyr-build/Dockerfile ..." >&2
  docker build -t "${OCA_ZEPHYR_IMAGE}" -f "${repo_root}/docker/zephyr-build/Dockerfile" \
    "${repo_root}/docker/zephyr-build"
}

# Locate the Zephyr tree the image bakes in, and export the two variables west needs. Sets
# ZEPHYR_BASE (exported, honouring an existing value) and WEST_TOPDIR.
oca_zephyr_require_tree() {
  ZEPHYR_BASE="${ZEPHYR_BASE:-/opt/zephyr-workspace/zephyr}"
  export ZEPHYR_BASE

  if [[ ! -f "${ZEPHYR_BASE}/CMakeLists.txt" ]]; then
    echo "error: no Zephyr tree at ZEPHYR_BASE=${ZEPHYR_BASE}" >&2
    echo "the pinned image bakes one in; see docs/dev/zephyr-container.md" >&2
    return 1
  fi

  WEST_TOPDIR="$(dirname "${ZEPHYR_BASE}")"
}

# Build one Zephyr image and check the archive CMake actually linked for an allocator.
#
#   oca_zephyr_west_build BUILD_DIR APP_DIR BOARD [extra -D arguments ...]
#
# Returns 4 when a staticlib links an allocator — the exit code
# scripts/run-zephyr-conformance.sh documents for that failure — and 1 for everything else.
oca_zephyr_west_build() {
  local dir="$1" app="$2" board="$3"
  shift 3

  if ! ( cd "${WEST_TOPDIR}" && west build -b "${board}" -d "${dir}" "${app}" -- "$@" ); then
    echo "error: west build failed for ${app}" >&2
    return 1
  fi

  if [[ ! -x "${dir}/zephyr/zephyr.exe" ]]; then
    echo "error: no simulator binary at ${dir}/zephyr/zephyr.exe" >&2
    return 1
  fi

  # The archive CMake actually linked, not one the caller rebuilt for the purpose.
  local archive
  archive="$(find "${dir}/cargo" -name liboca_ffi.a -print -quit)"
  if [[ -z "${archive}" ]]; then
    echo "error: no liboca_ffi.a under ${dir}/cargo" >&2
    return 1
  fi
  if ! "${OCA_ZEPHYR_SCRIPT_DIR}/check-no-allocator.sh" "${archive}"; then
    return 4
  fi
}
