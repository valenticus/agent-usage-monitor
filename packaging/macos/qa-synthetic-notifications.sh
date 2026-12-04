#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
APP="${AUM_QA_APP:-$REPO_ROOT/rust/target/macos/Agent Usage Monitor.app}"
PROFILE="${AUM_QA_PROFILE:-$REPO_ROOT/rust/target/macos-qa-notifications}"
HELPER="$APP/Contents/Helpers/agent-usage-monitor-claude-bridge"
EVENT_DELAY="${AUM_QA_EVENT_DELAY:-3}"

if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    cat <<'EOF'
Usage: packaging/macos/qa-synthetic-notifications.sh

Sends a controlled Claude warning/critical/reset sequence through the bundled
status-line helper to the verified isolated QA app process. It never requests
notification authorization or contacts provider accounts.

Optional environment:
  AUM_QA_APP       QA .app path (defaults to rust/target/macos/Agent Usage Monitor.app)
  AUM_QA_PROFILE   isolated QA home (defaults to rust/target/macos-qa-notifications)
  AUM_QA_EVENT_DELAY  seconds between events (defaults to 3)
EOF
    exit 0
fi

if [[ ! -x "$HELPER" ]]; then
    echo "Packaged Claude Bridge helper not found: $HELPER" >&2
    exit 1
fi
if ! [[ "$EVENT_DELAY" =~ ^[1-9][0-9]*$ ]]; then
    echo "AUM_QA_EVENT_DELAY must be a positive whole number of seconds." >&2
    exit 2
fi

PID_FILE="$PROFILE/pid"
SETTINGS_FILE="$PROFILE/Library/Application Support/Agent Usage Monitor/settings.json"
[[ -s "$PID_FILE" && -s "$SETTINGS_FILE" ]] || {
    echo "Isolated QA PID and settings files are required under: $PROFILE" >&2
    exit 1
}
APP_PID="$(<"$PID_FILE")"
[[ "$APP_PID" =~ ^[0-9]+$ ]] || { echo "Invalid isolated QA PID file." >&2; exit 1; }
RUNNING_COMMAND="$(ps -p "$APP_PID" -o command= | sed 's/^[[:space:]]*//')"
[[ "$RUNNING_COMMAND" == "$APP/Contents/MacOS/agent-usage-monitor" ]] || {
    echo "The recorded QA PID is not running this bundle executable." >&2
    exit 1
}
/usr/bin/python3 - "$SETTINGS_FILE" <<'PY'
import json
import sys
from pathlib import Path

settings = json.loads(Path(sys.argv[1]).read_text())
expected = {
    "codex_enabled": False,
    "claude_enabled": True,
    "claude_cli_refresh_enabled": False,
    "macos_claude_bridge_enabled": True,
    "alerts_enabled": True,
}
if any(settings.get(key) is not value for key, value in expected.items()):
    raise SystemExit("Isolated profile must disable Codex and Claude CLI refresh, enable the Claude bridge and alerts.")
PY

RESET_ONE=$(( $(date +%s) + 86_400 ))
RESET_TWO=$(( RESET_ONE + 86_400 ))

send_usage() {
    local used_percent="$1"
    local reset_at="$2"
    printf '{"rate_limits":{"five_hour":{"used_percentage":%s,"resets_at":%s}}}\n' \
        "$used_percent" "$reset_at" \
        | "$HELPER"
    sleep "$EVENT_DELAY"
}

echo "Synthetic Claude notifications use only the packaged local status-line bridge."
echo "Keep the isolated QA profile running with Codex disabled and alerts enabled."
echo "A warning and critical alert may appear in Notification Center if AUM is authorized."

echo "1/6 Warning: 50% remaining"
send_usage 50 "$RESET_ONE"
echo "2/6 Duplicate Warning: same cycle and remaining value"
send_usage 50 "$RESET_ONE"
echo "3/6 Critical: 15% remaining"
send_usage 85 "$RESET_ONE"
echo "4/6 Duplicate Critical: same cycle and remaining value"
send_usage 85 "$RESET_ONE"
echo "5/6 New reset cycle: 90% remaining (recovery; no alert expected)"
send_usage 10 "$RESET_TWO"
echo "6/6 Rearmed Warning: 50% remaining in the new cycle"
send_usage 50 "$RESET_TWO"

echo "Synthetic sequence complete. Check Notification Center and AUM alert-state.json."
