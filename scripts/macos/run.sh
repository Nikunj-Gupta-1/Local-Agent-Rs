#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

PORT=7860
BIND="0.0.0.0"
OPEN_GUI=1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --port)
      PORT="${2:-7860}"
      shift 2
      ;;
    --bind)
      BIND="${2:-0.0.0.0}"
      shift 2
      ;;
    --local)
      BIND="127.0.0.1"
      shift
      ;;
    --no-open)
      OPEN_GUI=0
      shift
      ;;
    -h|--help)
      cat <<'EOF'
Usage: ./scripts/macos/run.sh [OPTIONS]

Runs Local-Agent-Rs in the foreground inside this Terminal window.
Press Ctrl+C or close this Terminal window to stop the app cleanly.

Options:
  --port <PORT>   TCP port to bind (default: 7860)
  --bind <ADDR>   Bind address (default: 0.0.0.0)
  --local         Bind 127.0.0.1 only
  --no-open       Do not automatically open the GUI window
  -h, --help      Show this help
EOF
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

RELEASE_BIN="$REPO_ROOT/target/release/local-agent-daemon"
DEBUG_BIN="$REPO_ROOT/target/debug/local-agent-daemon"
WEB_DIST="$REPO_ROOT/web/dist"

if [[ -x "$RELEASE_BIN" ]]; then
  DAEMON_BIN="$RELEASE_BIN"
elif [[ -x "$DEBUG_BIN" ]]; then
  DAEMON_BIN="$DEBUG_BIN"
else
  DAEMON_BIN="$RELEASE_BIN"
fi

if [[ ! -x "$DAEMON_BIN" || ! -f "$WEB_DIST/index.html" ]]; then
  echo "First-time setup: building Web GUI and Rust binaries..."
  "$SCRIPT_DIR/build.sh"
  DAEMON_BIN="$RELEASE_BIN"
fi

DATA_DIR="${HOME}/Library/Application Support/LocalAgent"
mkdir -p "$DATA_DIR"
PID_FILE="$DATA_DIR/daemon.pid"

echo ""
echo "Starting Local-Agent-Rs in foreground on http://127.0.0.1:$PORT"
echo "Press Ctrl+C or close this Terminal window to stop the app cleanly."
echo ""

if [[ "$OPEN_GUI" -eq 1 ]]; then
  (
    url="http://127.0.0.1:${PORT}"
    ready=0
    for _ in $(seq 1 60); do
      if curl -sf "${url}/v1/auth/status" >/dev/null 2>&1; then
        ready=1
        break
      fi
      sleep 0.25
    done
    if [[ "$ready" -eq 1 ]]; then
      app_browser=""
      for cand in \
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser" \
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"; do
        if [[ -x "$cand" ]]; then
          app_browser="$cand"
          break
        fi
      done
      if [[ -n "$app_browser" ]]; then
        nohup "$app_browser" --app="$url" --window-size=1360,880 >/dev/null 2>&1 &
      else
        open "$url"
      fi
    fi
  ) &
fi

# Replace this shell with the daemon so SIGINT (Ctrl+C) and SIGHUP (Terminal close) go straight to it.
exec "$DAEMON_BIN" --serve --bind "$BIND" --port "$PORT" --web-dir "$WEB_DIST" --pid-file "$PID_FILE"
