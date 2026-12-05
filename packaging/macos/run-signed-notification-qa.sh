#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
APP="$REPO_ROOT/rust/target/macos-qa-bundle/Agent Usage Monitor.app"

if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    cat <<'EOF'
Usage: AUM_SIGNING_IDENTITY="Apple Development SHA-1 or name" packaging/macos/run-signed-notification-qa.sh

Builds and launches a separately signed debug .app with a debug-only
synthetic Codex + Claude alert sequence. It never starts provider refresh.
The sequence uses the machine's existing AUM notification settings and does
not request or change authorization. Close other AUM instances first.
EOF
    exit 0
fi

[[ -n "${AUM_SIGNING_IDENTITY:-}" && "$AUM_SIGNING_IDENTITY" != "-" ]] || {
    echo "Set AUM_SIGNING_IDENTITY to a valid local signing identity; ad-hoc signing cannot test notifications." >&2
    exit 2
}

if /usr/bin/python3 - <<'PY'
import subprocess

for line in subprocess.check_output(["/bin/ps", "-Ao", "pid=,comm="], text=True).splitlines():
    fields = line.strip().split(None, 1)
    if len(fields) != 2:
        continue
    process_name = fields[1].rstrip("/").rsplit("/", 1)[-1]
    if process_name == "agent-usage-monitor":
        raise SystemExit(0)
raise SystemExit(1)
PY
then
    echo "Another AUM app process is running. Close it before starting the isolated QA bundle." >&2
    exit 1
fi

EXPECTED_ARCHS="${AUM_EXPECTED_ARCHS:-x86_64}"
EXPECTED_TEAM_ID="K9XMA8AGM9"
"$SCRIPT_DIR/build-app.sh" --qa-notifications --sign-identity "$AUM_SIGNING_IDENTITY" \
    --expected-archs "$EXPECTED_ARCHS"
"$SCRIPT_DIR/validate-app.sh" "$APP" "$EXPECTED_ARCHS" "$EXPECTED_TEAM_ID"

PROFILE="$(/usr/bin/mktemp -d "$REPO_ROOT/rust/target/macos-notifications-qa.XXXXXX")"
PROFILE="$(cd "$PROFILE" && pwd -P)"
SETTINGS_DIR="$PROFILE/Library/Application Support/Agent Usage Monitor"
/bin/mkdir -p "$SETTINGS_DIR"
SETTINGS_DIR="$(cd "$SETTINGS_DIR" && pwd -P)"
APP="$(cd "$APP" && pwd -P)"
APP_EXECUTABLE="$APP/Contents/MacOS/agent-usage-monitor"
TOKEN="$(/usr/bin/python3 -c 'import secrets; print(secrets.token_hex(32))')"
/usr/bin/python3 - "$PROFILE/.aum-notification-qa.json" "$TOKEN" "$PROFILE" "$SETTINGS_DIR" "$APP" "$APP_EXECUTABLE" "$SCRIPT_DIR" <<'PY'
import sys
sys.path.insert(0, sys.argv[7])
from qa_profile import write_private_json

marker = {
    "schema": 1,
    "token": sys.argv[2],
    "profile": sys.argv[3],
    "settings_directory": sys.argv[4],
    "app_bundle": sys.argv[5],
    "executable": sys.argv[6],
}
write_private_json(sys.argv[1], marker)
PY
/usr/bin/python3 - "$SETTINGS_DIR/settings.json" "$SCRIPT_DIR" <<'PY'
import sys
sys.path.insert(0, sys.argv[2])
from qa_profile import write_private_json

settings = {
    "schema_version": 1,
    "language": "english",
    "codex_enabled": True,
    "claude_enabled": True,
    "claude_cli_refresh_enabled": False,
    "macos_claude_bridge_enabled": False,
    "automatic_update_checks_enabled": False,
    "alerts_enabled": True,
    "warning_threshold": 60,
    "critical_threshold": 20,
    "exhausted_alerts_enabled": False,
    "include_weekly": True,
    "popup_duration_seconds": 8,
}
write_private_json(sys.argv[1], settings)
PY
[[ "$(/usr/bin/stat -f '%Lp' "$SETTINGS_DIR/settings.json")" == "600" ]] || {
    echo "Synthetic settings file permissions are not 0600." >&2
    exit 1
}

/usr/bin/env -i HOME="$PROFILE" TMPDIR="$PROFILE" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    /usr/bin/open --new --background "$APP" --args --qa-notification-sequence "--qa-notification-sequence-token=$TOKEN" \
    > "$PROFILE/launcher.log" 2>&1

APP_PID=""
for _ in $(seq 1 100); do
    while read -r candidate; do
        command_line="$(/bin/ps -p "$candidate" -o command= 2>/dev/null | /usr/bin/sed 's/^[[:space:]]*//')"
        if [[ "$command_line" == "$APP_EXECUTABLE --qa-notification-sequence --qa-notification-sequence-token=$TOKEN" ]]; then
            APP_PID="$candidate"
            break
        fi
    done < <(/usr/bin/pgrep -f 'agent-usage-monitor --qa-notification-sequence' || true)
    [[ -n "$APP_PID" ]] && break
    /bin/sleep 0.1
done

[[ -n "$APP_PID" ]] || {
    echo "QA app did not launch. Profile and logs preserved at: $PROFILE" >&2
    exit 1
}
printf '%s\n' "$APP_PID" > "$PROFILE/pid"
/bin/sleep 1
/bin/kill -0 "$APP_PID"

echo "Signed QA app PID: $APP_PID"
echo "Isolated profile: $PROFILE"
echo "Launcher marker: $PROFILE/.aum-notification-qa.json"
echo "App log: $PROFILE/Library/Application Support/Agent Usage Monitor/qa-notification-sequence.log"
echo "Both windows close on launch. Expected sequence starts 3 seconds later; the log records candidates and native adapter outcomes."
