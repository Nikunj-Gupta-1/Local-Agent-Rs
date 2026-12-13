#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

echo "Building Web GUI / PWA..."
cd "$REPO_ROOT/web"
npm ci
npm run build

echo "Building release Rust workspace..."
cd "$REPO_ROOT"
cargo build --release --workspace

echo "Build complete:"
echo "  Daemon: $REPO_ROOT/target/release/local-agent-daemon"
echo "  CLI:    $REPO_ROOT/target/release/local-agent-cli"
echo "  Web UI: $REPO_ROOT/web/dist"
