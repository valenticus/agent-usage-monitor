#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
TARGET="$(cd "$REPO_ROOT/rust/target" && pwd -P)"
QA_APP="$TARGET/macos-qa-bundle/Agent Usage Monitor.app"
PROD_APP="$TARGET/macos/Agent Usage Monitor.app"
AUDIT_APP="$TARGET/macos-audit-candidate/Agent Usage Monitor.app"
EXECUTABLE="$QA_APP/Contents/MacOS/agent-usage-monitor"
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
EXPECTED_TEAM_ID="K9XMA8AGM9"
QA_PROFILE_LIST="$(/usr/bin/mktemp "${TMPDIR:-/tmp}/aum-qa-profiles.XXXXXX")"
LS_DUMP="$(/usr/bin/mktemp "${TMPDIR:-/tmp}/aum-ls-dump.XXXXXX")"
trap 'rm -f "$QA_PROFILE_LIST" "$LS_DUMP"' EXIT

add_profile() {
    local profile="$1"
    if ! /usr/bin/grep -Fqx "$profile" "$QA_PROFILE_LIST"; then
        /usr/bin/printf '%s\n' "$profile" >> "$QA_PROFILE_LIST"
    fi
}

if [[ -d "$QA_APP" ]]; then
    [[ ! -L "$QA_APP" && -x "$EXECUTABLE" ]] || {
        echo "Refusing an invalid or redirected QA bundle." >&2
        exit 1
    }
    /usr/bin/codesign --verify --deep --strict "$QA_APP"
    [[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$QA_APP/Contents/Info.plist")" == "com.valenticus.agent-usage-monitor" ]]
elif /usr/bin/pgrep -f 'agent-usage-monitor --qa-notification-sequence' >/dev/null; then
    echo "A notification QA process exists but its bundle is missing; refusing cleanup." >&2
    exit 1
fi

if [[ -d "$QA_APP" ]]; then
while read -r pid; do
    [[ -n "$pid" ]] || continue
    details="$(/bin/ps eww -p "$pid" -o command= 2>/dev/null || true)"
    [[ -n "$details" ]] || continue
    command="${details%% __CFBundleIdentifier=*}"
    [[ "$command" == "$EXECUTABLE --qa-notification-sequence"* ]] || continue
    home="$(printf '%s\n' "$details" | /usr/bin/sed -n 's/.* HOME=\([^ ]*\).*/\1/p')"
    [[ -n "$home" && "$home" == "$TARGET/macos-notifications-qa."* && -d "$home" ]] || {
        echo "Refusing to stop PID $pid: HOME is not an isolated notification QA profile." >&2
        exit 1
    }
    profile="$(cd "$home" && pwd -P)"
    [[ "$profile" == "$home" && "$(dirname "$profile")" == "$TARGET" ]] || {
        echo "Refusing to stop PID $pid: profile is redirected or outside rust/target." >&2
        exit 1
    }
    [[ ! -L "$profile" && ! -L "$profile/Library" && ! -L "$profile/Library/Application Support" && ! -L "$profile/Library/Application Support/Agent Usage Monitor" ]] || {
        echo "Refusing to stop PID $pid: profile or settings path contains a symlink." >&2
        exit 1
    }
    settings="$profile/Library/Application Support/Agent Usage Monitor/settings.json"
    [[ ! -L "$settings" ]] || { echo "Refusing to trust symlinked QA settings." >&2; exit 1; }
    /usr/bin/python3 - "$settings" <<'PY'
import json, sys
from pathlib import Path
data = json.loads(Path(sys.argv[1]).read_text())
assert data.get("codex_enabled") is True and data.get("claude_enabled") is True
assert data.get("alerts_enabled") is True
assert data.get("claude_cli_refresh_enabled") is False
assert data.get("macos_claude_bridge_enabled") is False
assert data.get("automatic_update_checks_enabled") is False
PY
    marker="$profile/.aum-notification-qa.json"
    if [[ -e "$marker" || -L "$marker" ]]; then
        [[ ! -L "$marker" && -f "$marker" ]] || { echo "Refusing symlinked QA marker." >&2; exit 1; }
        /usr/bin/python3 - "$marker" "$profile" "$EXECUTABLE" "$details" <<'PY'
import json, sys
from pathlib import Path
m = json.loads(Path(sys.argv[1]).read_text())
assert m.get("schema") == 1 and len(m.get("token", "")) == 64
assert m.get("profile") == str(Path(sys.argv[2]).resolve())
assert m.get("executable") == str(Path(sys.argv[3]).resolve())
assert "--qa-notification-sequence-token=" + m["token"] in sys.argv[4]
PY
    fi
    echo "Stopping verified synthetic notification QA PID $pid ($profile)"
    /bin/kill -TERM "$pid"
    for _ in $(seq 1 100); do
        /bin/kill -0 "$pid" 2>/dev/null || break
        /bin/sleep 0.1
    done
    if /bin/kill -0 "$pid" 2>/dev/null; then
        echo "QA PID $pid did not exit after SIGTERM; refusing to force-kill." >&2
        exit 1
    fi
    add_profile "$profile"
done < <(/usr/bin/pgrep -f 'agent-usage-monitor --qa-notification-sequence' || true)
fi

# Also collect older stopped notification-sequence profiles only after
# checking their canonical location, symlink-free settings path and synthetic
# provider/refresh controls.
for profile in "$TARGET"/macos-notifications-qa.*; do
    [[ -d "$profile" ]] || continue
    canonical_profile="$(cd "$profile" && pwd -P)"
    [[ "$canonical_profile" == "$profile" && "$(dirname "$canonical_profile")" == "$TARGET" ]] || {
        echo "Refusing to remove redirected QA profile: $profile" >&2
        exit 1
    }
    [[ ! -L "$profile/Library" && ! -L "$profile/Library/Application Support" && ! -L "$profile/Library/Application Support/Agent Usage Monitor" ]] || {
        echo "Refusing to remove symlinked QA settings path: $profile" >&2
        exit 1
    }
    [[ ! -L "$profile/Library/Application Support/Agent Usage Monitor/settings.json" ]] || {
        echo "Refusing to remove symlinked QA settings file: $profile" >&2
        exit 1
    }
    /usr/bin/python3 - "$profile/Library/Application Support/Agent Usage Monitor/settings.json" <<'PY'
import json, sys
from pathlib import Path
d = json.loads(Path(sys.argv[1]).read_text())
assert d.get("codex_enabled") is True and d.get("claude_enabled") is True
assert d.get("alerts_enabled") is True
assert d.get("claude_cli_refresh_enabled") is False
assert d.get("macos_claude_bridge_enabled") is False
assert d.get("automatic_update_checks_enabled") is False
PY
    add_profile "$canonical_profile"
done

# The earlier bridge-only QA profile is known synthetic: Claude status-line
# bridge was explicitly enabled while both Codex and CLI retrieval were off.
LEGACY_PROFILE="$TARGET/macos-qa-notifications"
if [[ -d "$LEGACY_PROFILE" ]]; then
    [[ "$(cd "$LEGACY_PROFILE" && pwd -P)" == "$LEGACY_PROFILE" && ! -L "$LEGACY_PROFILE/Library" ]] || {
        echo "Refusing to remove redirected legacy synthetic profile." >&2
        exit 1
    }
    [[ ! -L "$LEGACY_PROFILE/Library/Application Support" && ! -L "$LEGACY_PROFILE/Library/Application Support/Agent Usage Monitor" && ! -L "$LEGACY_PROFILE/Library/Application Support/Agent Usage Monitor/settings.json" ]] || {
        echo "Refusing to remove redirected legacy synthetic settings." >&2
        exit 1
    }
    /usr/bin/python3 - "$LEGACY_PROFILE/Library/Application Support/Agent Usage Monitor/settings.json" <<'PY'
import json, sys
from pathlib import Path
d = json.loads(Path(sys.argv[1]).read_text())
assert d.get("codex_enabled") is False and d.get("claude_enabled") is True
assert d.get("alerts_enabled") is True
assert d.get("claude_cli_refresh_enabled") is False
assert d.get("macos_claude_bridge_enabled") is True
assert d.get("automatic_update_checks_enabled") is False
PY
    add_profile "$LEGACY_PROFILE"
fi

while IFS= read -r profile; do
    [[ -n "$profile" ]] || continue
    if /usr/bin/pgrep -fal "$profile" >/dev/null; then
        echo "Refusing to remove a profile referenced by a live process: $profile" >&2
        exit 1
    fi
done < "$QA_PROFILE_LIST"

[[ -d "$PROD_APP" && -x "$PROD_APP/Contents/MacOS/agent-usage-monitor" ]] || {
    echo "Production bundle is missing; refusing LaunchServices cleanup." >&2
    exit 1
}
/usr/bin/codesign --verify --deep --strict "$PROD_APP"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$PROD_APP/Contents/Info.plist")" == "com.valenticus.agent-usage-monitor" ]]
PROD_TEAM="$(/usr/bin/codesign -dv --verbose=4 "$PROD_APP" 2>&1 | /usr/bin/sed -n 's/^TeamIdentifier=//p')"
[[ "$PROD_TEAM" == "$EXPECTED_TEAM_ID" ]] || {
    echo "Production bundle Team ID $PROD_TEAM does not match expected $EXPECTED_TEAM_ID." >&2
    exit 1
}

# Unregister only the verified debug app path, then ensure the stable
# production bundle remains discoverable under its unchanged identity.
"$LSREGISTER" -u "$QA_APP" >/dev/null 2>&1 || true
"$LSREGISTER" -u "$AUDIT_APP" >/dev/null 2>&1 || true
"$LSREGISTER" -f "$PROD_APP"
"$LSREGISTER" -dump > "$LS_DUMP"
if /usr/bin/grep -Fq "$QA_APP" "$LS_DUMP"; then
    echo "A stale debug QA registration remains after unregister." >&2
    exit 1
fi
if /usr/bin/grep -Fq "$AUDIT_APP" "$LS_DUMP"; then
    echo "A stale audit-candidate LaunchServices registration remains." >&2
    exit 1
fi
if ! /usr/bin/grep -Fq "$PROD_APP" "$LS_DUMP"; then
    echo "Production app registration could not be verified after cleanup." >&2
    exit 1
fi

while IFS= read -r profile; do
    [[ -n "$profile" ]] || continue
    # Delete only named synthetic profiles whose settings were checked above.
    /bin/rm -r "$profile"
done < "$QA_PROFILE_LIST"
if [[ -d "$QA_APP" ]]; then /bin/rm -r "$QA_APP"; fi
[[ -d "$PROD_APP" ]]
/usr/bin/codesign --verify --deep --strict "$PROD_APP"
echo "Verified QA process, LaunchServices registration, bundle and isolated profiles cleaned; production app and signature preserved."
