#!/usr/bin/env bash
# Run the pinned oracle against the factory. Build once for the whole size sweep.
set -euo pipefail

scripts="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd -- "$scripts/.." && pwd)"
source "$scripts/lib/large-tree-oracle.sh"
cd "$repo"
work="$(mktemp -d)"
kept="$repo/target/zephyr-conformance/large-host"
mkdir -p "$kept"
pid=
summary_emitted=0
stop_device() {
  if [[ -n "$pid" ]]; then
    kill -TERM "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=
  fi
}
cleanup() {
  local status=$?
  stop_device
  if [[ "$summary_emitted" -eq 0 ]]; then
    printf 'LARGE-TREE runtime=host setup-exit=%s tests=unavailable\n' "$status"
  fi
  chown -R --reference="$repo" "$kept" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

oca_large_prepare_oracle "$repo" "$work/oracle"
export CARGO_TARGET_DIR="${OCA_LARGE_HOST_CARGO_DIR:-$work/cargo}"
cargo build --locked --release -p oca-factory

cases=()
largest_pass=0
status=0
for groups in 10 20 30 40 60; do
  objects=$((groups * 50 + 3))
  yaml="$work/device-$objects.yaml"
  if [[ "$groups" -eq 60 ]]; then
    yaml="$repo/crates/oca-factory/tests/fixtures/large-tree.yaml"
  else
    python3 tools/generate_large_tree.py --groups "$groups" >"$yaml"
  fi
  log="$kept/device-$objects.log"
  "$CARGO_TARGET_DIR/release/oca-factory" spawn "$yaml" --bind 127.0.0.1 --port 0 --no-mdns >"$log" 2>&1 &
  pid=$!
  for ((attempt = 0; attempt < 300; attempt++)); do
    if [[ -f "$log" ]] && grep -q '^ready ' "$log"; then break; fi
    if ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep 0.1
  done
  if [[ -f "$log" ]] && grep -q '^ready ' "$log"; then
    address="$(awk '/^listening on / {print $3; exit}' "$log")"
    if oca_large_run_oracle "$address" "$kept/oracle-$objects.log"; then
      largest_pass="$objects"
    else
      status=1
    fi
    cases+=("$objects:${OCA_ORACLE_RESULT}@${OCA_ORACLE_MS}[${OCA_ORACLE_TESTS}]")
  else
    tail -40 "$log" >&2
    cases+=("$objects:startup-failed")
    status=1
  fi
  stop_device
done
printf 'LARGE-TREE runtime=host largest-passing-objects=%s cases=%s\n' \
  "$largest_pass" "$(IFS=';'; printf '%s' "${cases[*]}")"
summary_emitted=1
exit "$status"
