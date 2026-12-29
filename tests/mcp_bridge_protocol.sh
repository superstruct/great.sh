#!/usr/bin/env bash
set -euo pipefail

# Smoke test for the MCP bridge with the AI CLIs installed on this machine.
# Not run by `cargo test` -- use manually. It lists tools but calls no backend.
# Requires at least one AI CLI backend on PATH. The automated tests, which use
# a fake backend, are in tests/mcp_bridge.rs.

# Build first, so that compiling does not count towards the timeout.
cargo build --quiet

bridge() {
  timeout 10 cargo run --quiet -- mcp-bridge --preset minimal --log-level off
}

META='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}'
STATELESS=$(printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{'"$META"'}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{'"$META"'}}' | bridge)
LEGACY=$(printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"0.1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' | bridge)

grep -q '"supportedVersions"' <<<"$STATELESS" || { echo "FAIL: no supportedVersions"; exit 1; }
grep -q '"protocolVersion"' <<<"$LEGACY" || { echo "FAIL: no protocolVersion"; exit 1; }
for RESULT in "$STATELESS" "$LEGACY"; do
  grep -q '"name":"prompt"' <<<"$RESULT" || { echo "FAIL: no tools"; exit 1; }
done
echo "PASS: MCP bridge protocol smoke test"
