#!/usr/bin/env bash
# Fail if a built object file wants an allocator.
#
# Usage:
#   scripts/check-no-allocator.sh LIBRARY [LIBRARY …]
#
# ADR-0007 makes "no heap on the device path" a constraint and ADR-0008 turns it into a
# test rather than a promise: `nm` the Rust staticlib and fail on an allocator symbol, so a
# dependency that quietly wants a heap is caught here instead of at link time on the
# target — or, worse, at run time on a device with `CONFIG_HEAP_MEM_POOL_SIZE=0`.
#
# Both directions are checked:
#
#   * undefined C allocator symbols (`malloc`, `free`, Zephyr's `k_malloc`, …), which is
#     what a `no_std` crate that pulled in `alloc` would leave behind;
#   * Rust's own allocator shims (`__rust_alloc`, `__rg_alloc`, `__rdl_alloc`), defined or
#     undefined, which is what a `#[global_allocator]` anywhere in the graph would produce.
#
# Exit codes
#   0  no allocator symbol
#   1  usage or environment problem
#   2  an allocator symbol is present; the offending symbols are printed

set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "usage: scripts/check-no-allocator.sh LIBRARY [LIBRARY …]" >&2
  exit 1
fi

if ! command -v nm >/dev/null 2>&1; then
  echo "error: nm not found; install binutils" >&2
  exit 1
fi

# Whole-symbol matches only: a substring rule would flag `free_slots` and miss nothing.
FORBIDDEN='^(malloc|calloc|realloc|reallocarray|free|aligned_alloc|posix_memalign|memalign|valloc|pvalloc|strdup|strndup|k_malloc|k_calloc|k_free|k_aligned_alloc|__rust_alloc|__rust_dealloc|__rust_realloc|__rust_alloc_zeroed|__rg_alloc|__rg_dealloc|__rg_realloc|__rg_alloc_zeroed|__rdl_alloc|__rdl_dealloc|__rdl_realloc|__rdl_alloc_zeroed)$'

status=0
for library in "$@"; do
  if [[ ! -f "${library}" ]]; then
    echo "error: no such file: ${library}" >&2
    exit 1
  fi

  # `nm` prints one column for an undefined symbol and two for a defined one, and an
  # archive member header line ends in ':'. Taking the last field of every symbol line
  # covers both shapes.
  found="$(nm "${library}" | awk '/:$/ {next} NF {print $NF}' | sort -u | grep -E "${FORBIDDEN}" || true)"

  if [[ -n "${found}" ]]; then
    echo "FAIL ${library} links an allocator:" >&2
    echo "${found}" | sed 's/^/  /' >&2
    status=2
  else
    echo "ok   ${library}: no allocator symbol"
  fi
done

exit "${status}"
