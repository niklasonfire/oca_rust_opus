#!/usr/bin/env bash
# Launch the DeutscheSoft aes70explorer GUI against a running OCP.1 device,
# using a static destination (mDNS discovery is broken on Linux — see
# docs/dev/acceptance-testing.md).
#
# Usage:
#   scripts/run-explorer.sh [host:port]
#
# host:port defaults to 127.0.0.1:65000 (the de-facto OCP.1 TCP port).
#
# Requires the aes70explorer clone at .reference/aes70explorer/ with its
# submodules (AWML, aux-widgets) initialized and Node deps installed under
# src/nodejs/ — see docs/dev/acceptance-testing.md.
#
# The UI is served on http://localhost:8080 once the server logs
# "HTTP Server running on port 8080". Press Ctrl-C to stop.

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." >/dev/null 2>&1 && pwd)"
EXPLORER_DIR="${REPO_ROOT}/.reference/aes70explorer"
SERVER_DIR="${EXPLORER_DIR}/src/nodejs"

TARGET="${1:-127.0.0.1:65000}"

if [[ ! -d "${EXPLORER_DIR}" ]]; then
  echo "error: aes70explorer clone not found at:" >&2
  echo "  ${EXPLORER_DIR}" >&2
  echo "Clone it first:" >&2
  echo "  git clone https://github.com/DeutscheSoft/aes70explorer.git ${EXPLORER_DIR}" >&2
  echo "  (cd ${EXPLORER_DIR} && git submodule update --init)" >&2
  echo "  (cd ${SERVER_DIR} && npm ci)" >&2
  echo "See docs/dev/acceptance-testing.md for details." >&2
  exit 1
fi

if [[ ! -f "${EXPLORER_DIR}/htdocs/AWML/package.json" && ! -d "${EXPLORER_DIR}/htdocs/AWML/src" ]]; then
  echo "error: submodules under ${EXPLORER_DIR}/htdocs/ look uninitialized." >&2
  echo "Run:" >&2
  echo "  (cd ${EXPLORER_DIR} && git submodule update --init)" >&2
  exit 1
fi

if [[ ! -f "${SERVER_DIR}/server.js" ]]; then
  echo "error: ${SERVER_DIR}/server.js not found. The clone may be incomplete." >&2
  exit 1
fi

if [[ ! -d "${SERVER_DIR}/node_modules" ]]; then
  echo "error: Node deps not installed for the explorer server." >&2
  echo "Run:" >&2
  echo "  (cd ${SERVER_DIR} && npm ci)" >&2
  exit 1
fi

echo "Starting aes70explorer against tcp:${TARGET} (static destination) ..." >&2
echo "UI will be on http://localhost:8080 once the server logs it's ready." >&2
echo "mDNS discovery is disabled (--no-mdns) — it is broken on Linux; see docs/dev/acceptance-testing.md." >&2
echo >&2

cd "${SERVER_DIR}"
exec node server.js --no-mdns "tcp:${TARGET}"
