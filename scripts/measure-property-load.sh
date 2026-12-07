#!/usr/bin/env bash
# Compare a fixed TCP workload as Device size grows. Run from the repository root.
set -euo pipefail
ulimit -c 0

runtime="${1:-host}"
if [[ "$runtime" == host ]]; then export OCA_LOAD_ALL_THREADS="${OCA_LOAD_ALL_THREADS:-1}"; fi
if [[ $# -gt 0 ]]; then shift; fi
if [[ $# -eq 0 ]]; then set -- 10 20 40 60; fi
runs="${RUNS:-3}"
workload=()
if [[ -n "${PROPERTY_LOAD_MODE:-}" ]]; then workload+=("$PROPERTY_LOAD_MODE"); fi
report="target/property-load/$runtime"
mkdir -p "$report"
pid=
stop_device() {
  if [[ -n "$pid" ]]; then
    kill -TERM "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=
  fi
}
trap stop_device EXIT
cargo build --locked --release -p oca-factory --bin oca-factory --example property_load

status=0
for groups in "$@"; do
  yaml="$report/groups-$groups.yaml"
  python3 tools/generate_large_tree.py --groups "$groups" > "$yaml"
  objects=$((groups * 50 + 3))
  case "$runtime" in
    host)
      command=(target/release/oca-factory spawn "$yaml" --bind 127.0.0.1 --port 0 --no-mdns)
      ready='^ready '
      ;;
    ffi|ffi-debug)
      profile=release
      args=(--release)
      if [[ "$runtime" == ffi-debug ]]; then profile=debug; args=(); fi
      OCA_DEVICE_YAML="$PWD/$yaml" cargo build --locked "${args[@]}" -p oca-ffi --no-default-features
      cc -std=c11 -O1 -Wall -Wextra -Werror -I crates/oca-ffi/include -I crates/oca-ffi/canned \
        -o "$report/oca-host" crates/oca-ffi/{host/oca-host,canned/oca_canned}.c \
        "target/$profile/liboca_ffi.a" -lm
      command=("$report/oca-host" --port "${PROPERTY_LOAD_PORT:-65028}")
      ready='^oca-host: listening '
      ;;
    *) echo "usage: $0 [host|ffi|ffi-debug] [GROUPS...]" >&2; exit 1 ;;
  esac

  for ((run = 1; run <= runs; run++)); do
    log="$report/device-$groups-$run.log"
    "${command[@]}" >"$log" 2>&1 &
    pid=$!
    for ((attempt = 0; attempt < 300; attempt++)); do
      if [[ -f "$log" ]] && grep -q "$ready" "$log"; then break; fi
      if ! kill -0 "$pid" 2>/dev/null; then break; fi
      sleep 0.05
    done
    if ! grep -q "$ready" "$log"; then
      cat "$log" >&2
      exit 1
    fi
    address="$(awk '/^listening on / {print $3; exit} /^oca-host: listening / {sub(/,$/, "", $4); print $4; exit}' "$log")"
    printf 'runtime=%s run=%d ' "$runtime" "$run"
    target/release/examples/property_load "$address" "$objects" "$pid" "${workload[@]}" || status=$?
    stop_device
  done
done
exit "$status"
