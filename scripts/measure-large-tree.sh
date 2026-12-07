#!/usr/bin/env bash
# Release measurements for issue #28. Run from the repository root.
set -euo pipefail

yaml="${1:-crates/oca-factory/tests/fixtures/large-tree.yaml}"
runs="${RUNS:-3}"
report="target/large-tree-measurements"
mkdir -p "$report"
pid=
stop_device() {
  if [[ -n "$pid" ]]; then
    kill -INT "$pid" 2>/dev/null || true
    wait "$pid" || true
    pid=
  fi
}
trap stop_device EXIT

case "${2:-host}" in
  host)
    cargo build --locked --release -p oca-factory -p oca-codegen --bins --examples
    for ((run = 1; run <= runs; run++)); do
      printf 'run=%d\n' "$run"
      /usr/bin/time -f 'factory-peak-kib=%M' target/release/examples/measure_tree local "$yaml" build 2>&1
      target/release/examples/measure_tree local "$yaml"
      target/release/examples/measure_codegen "$yaml"

      target/release/oca-factory spawn "$yaml" --bind 127.0.0.1 --port 0 --no-mdns \
        >"$report/device.log" 2>&1 &
      pid=$!
      for ((attempt = 0; attempt < 300; attempt++)); do
        if grep -q '^ready ' "$report/device.log"; then break; fi
        if ! kill -0 "$pid" 2>/dev/null; then break; fi
        sleep 0.1
      done
      if ! grep -q '^ready ' "$report/device.log"; then
        cat "$report/device.log" >&2
        exit 1
      fi
      address="$(awk '/^listening on / {print $3; exit}' "$report/device.log")"
      target/release/examples/measure_tree tcp "$address"
      awk '/^VmHWM:/ {print "device-peak-kib=" $2}' "/proc/$pid/status"
      stop_device
    done
    ;;
  ffi)
    unset OCA_DEVICE_YAML
    # Warm dependencies once. Clean only this package between timed runs so every
    # sample regenerates and recompiles the selected Device, with the same cache.
    cargo build --locked --release -p oca-ffi --no-default-features
    for kind in default large; do
      for ((run = 1; run <= runs; run++)); do
        printf 'fixture=%s run=%d\n' "$kind" "$run"
        cargo clean --release -p oca-ffi
        if [[ "$kind" == default ]]; then
          unset OCA_DEVICE_YAML
        else
          export OCA_DEVICE_YAML="$(realpath "$yaml")"
        fi
        /usr/bin/time -f 'ffi-build-s=%e ffi-build-peak-kib=%M' \
          cargo build --locked --release -p oca-ffi --no-default-features 2>&1
        wc -c target/release/liboca_ffi.a
        cc -std=c11 -O1 -I crates/oca-ffi/include -I crates/oca-ffi/canned \
          -o "$report/oca-host-$kind" crates/oca-ffi/{host/oca-host,canned/oca_canned}.c \
          target/release/liboca_ffi.a -lm
        size -A "$report/oca-host-$kind" | awk '$1 ~ /^\.(text|data|bss)$/'
        nm -S --size-sort --radix=d "$report/oca-host-$kind" |
          awk '/7OBJECTS|15SESSION_BUFFERS|5NODES|7STORAGE|8BORROWED|8REGISTRY/ {print}'
      done
    done
    ;;
  *) echo "usage: $0 [YAML] [host|ffi]" >&2; exit 1 ;;
esac
