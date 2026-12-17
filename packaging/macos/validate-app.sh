#!/bin/bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"

if [[ $# -ne 3 ]]; then
    echo "Usage: packaging/macos/validate-app.sh /path/to/Agent\ Usage\ Monitor.app 'x86_64 [arm64]' TEAM_ID|-" >&2
    exit 2
fi

APP="$1"
CONTENTS="$APP/Contents"
MAIN="$CONTENTS/MacOS/agent-usage-monitor"
HELPER="$CONTENTS/Helpers/agent-usage-monitor-claude-bridge"
ICON="$CONTENTS/Resources/AppIcon.icns"
NOTICES="$CONTENTS/Resources/THIRD-PARTY-NOTICES.md"
INFO="$CONTENTS/Info.plist"

[[ -d "$APP" && -x "$MAIN" && -x "$HELPER" && -s "$ICON" && -s "$NOTICES" && -s "$INFO" ]]
cmp -s "$SCRIPT_DIR/../../THIRD-PARTY-NOTICES.md" "$NOTICES" || {
    echo "Bundle third-party notices are missing or differ from the repository notice file." >&2
    exit 1
}
/usr/bin/plutil -lint "$INFO"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$INFO")" == "com.valenticus.agent-usage-monitor" ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleDisplayName' "$INFO")" == "Agent Usage Monitor" ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :LSUIElement' "$INFO")" == "true" ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$INFO")" == "agent-usage-monitor" ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :AUMUpdateDistribution' "$INFO")" == "direct-download" ]]
/usr/bin/file "$ICON" | /usr/bin/grep -q 'Mac OS X icon'
MINIMUM="$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$INFO")"
[[ "$MINIMUM" == "14.0" ]] || { echo "Bundle minimum must be 14.0, got $MINIMUM." >&2; exit 1; }
/usr/bin/python3 "$SCRIPT_DIR/architecture.py" "$MAIN" "$HELPER" "$APP" "$MINIMUM" "$2" "$3"
/usr/bin/codesign --verify --strict --verbose=2 "$MAIN"
/usr/bin/codesign --verify --strict --verbose=2 "$HELPER"
/usr/bin/codesign --verify --deep --strict --verbose=2 "$APP"

echo "Bundle structure, matching Mach-O slices, icon, Info.plist and code signature verified: $APP"
