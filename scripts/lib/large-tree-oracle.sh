# shellcheck shell=bash
# Large-tree runs share the pinned suite and keep timing output separate from
# the byte-for-byte golden path.

oca_large_prepare_oracle() {
  local repo="$1" work="$2" suite=/opt/aes70js-testsuite
  if [[ ! -f "$suite/tests/device.js" ]]; then
    suite="$repo/.reference/aes70js-testsuite"
  fi
  if [[ ! -f "$suite/tests/device.js" ]]; then
    echo "error: pinned AES70.js suite absent at /opt and .reference/aes70js-testsuite" >&2
    return 1
  fi
  mkdir -p "$work/scripts" "$work/.reference"
  cp "$repo/scripts/run-conformance.sh" "$work/scripts/"
  ln -sfn "$suite" "$work/.reference/aes70js-testsuite"
  OCA_LARGE_ORACLE="$work/scripts/run-conformance.sh"
  OCA_ORACLE_TIMINGS="$repo/scripts/lib/oracle-timings.py"
}

oca_large_run_oracle() {
  local address="$1" log="$2" status=0 begin
  begin="$(date +%s%3N)"
  timeout 135s "$OCA_LARGE_ORACLE" "$address" 2>&1 | tee "$log" >&2 || status=$?
  OCA_ORACLE_MS=$(( $(date +%s%3N) - begin ))
  OCA_ORACLE_TESTS="$(python3 "$OCA_ORACLE_TIMINGS" "$log")"
  if [[ "$status" -eq 124 ]] ||
     grep -Eiq 'Test times out\.|TimeoutError|timed out|timeout exceeded|timeout of|60[ ,]?000 ?ms' "$log"; then
    OCA_ORACLE_RESULT=oracle-timeout
    echo "oracle timeout at $address (60 s per pass, 135 s process guard)" >&2
    return 2
  fi
  if [[ "$status" -ne 0 ]]; then
    OCA_ORACLE_RESULT=oracle-failed
    return "$status"
  fi
  OCA_ORACLE_RESULT=pass
}
