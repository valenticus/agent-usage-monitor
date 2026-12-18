#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
VALIDATOR="$SCRIPT_DIR/validate-app.sh"
TARGET_ROOT="$REPO_ROOT/rust/target"
INTEL_APP="$TARGET_ROOT/macos/Agent Usage Monitor.app"
ARM_APP="$TARGET_ROOT/macos-arm64/Agent Usage Monitor Apple Silicon.app"
OUTPUT_DIR="$TARGET_ROOT/macos-dmg"
VENV="$TARGET_ROOT/dmgbuild-venv"
EXPECTED_TEAM="K9XMA8AGM9"
# The Intel bundle is normally Apple Development signed for this team. CI has no
# signing identity: pass --intel-team - to accept an ad-hoc signed Intel bundle.
APP_NAME="Agent Usage Monitor.app"
# Finder layout (points, content-view coordinates). Both DMGs share it.
WIN_W=520; WIN_H=280; ICON_SIZE=96; ICON_Y=130
APP_X=140; APPS_X=$((WIN_W - APP_X)); ARROW_W=76; ARROW_X=$((WIN_W / 2))
# The background canvas is larger than the window so a user who enlarges the
# window still sees white instead of Finder's default (dark in Dark Mode).
CANVAS_W=1200; CANVAS_H=800
BUILD_ARM=true
VOLUME_SUFFIX=""
SCRATCH_DIRS=()
MOUNT_POINTS=()

cleanup() {
    local mount scratch
    for mount in "${MOUNT_POINTS[@]:-}"; do
        [[ -n "$mount" ]] && /usr/bin/hdiutil detach "$mount" -quiet >/dev/null 2>&1 || true
    done
    for scratch in "${SCRATCH_DIRS[@]:-}"; do
        [[ -n "$scratch" ]] || continue
        /usr/bin/python3 - "$scratch" <<'PY'
from pathlib import Path
import shutil
import sys
shutil.rmtree(Path(sys.argv[1]), ignore_errors=True)
PY
    done
}
trap cleanup EXIT

usage() {
    cat <<'EOF2'
Usage: packaging/macos/build-dmgs.sh [--intel-app PATH] [--arm64-app PATH]
                                     [--output-dir DIR] [--intel-only]
                                     [--intel-team TEAM_ID|-]
                                     [--volume-suffix LABEL]

Builds Intel and Apple Silicon DMGs from already validated application bundles
with dmgbuild (pinned in dmg-requirements.txt, installed into
rust/target/dmgbuild-venv on first use). dmgbuild writes the Finder layout
directly: no Finder automation and no change to Finder preferences. Output stays
under rust/target.
EOF2
}

while (($#)); do
    case "$1" in
        --intel-app) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; INTEL_APP="$2"; shift 2 ;;
        --arm64-app) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; ARM_APP="$2"; shift 2 ;;
        --output-dir) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; OUTPUT_DIR="$2"; shift 2 ;;
        --intel-only) BUILD_ARM=false; shift ;;
        --intel-team)
            [[ $# -ge 2 ]] || { usage >&2; exit 2; }
            [[ "$2" == "-" || "$2" =~ ^[A-Z0-9]{10}$ ]] || {
                echo "Intel team must be a 10-character Team ID or - (ad-hoc)." >&2
                exit 2
            }
            EXPECTED_TEAM="$2"
            shift 2
            ;;
        --volume-suffix)
            [[ $# -ge 2 ]] || { usage >&2; exit 2; }
            [[ "$2" =~ ^[A-Za-z0-9-]+$ ]] || {
                echo "Volume suffix must contain only letters, digits and hyphens." >&2
                exit 2
            }
            VOLUME_SUFFIX="$2"
            shift 2
            ;;
        --help|-h) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done

[[ "$(uname -s)" == Darwin ]] || { echo "DMG packaging requires macOS." >&2; exit 1; }
for tool in /usr/bin/hdiutil /usr/bin/ditto /usr/bin/codesign /usr/bin/shasum /usr/bin/swift \
    /usr/bin/SetFile /usr/bin/python3; do
    [[ -x "$tool" ]] || { echo "Required native tool is unavailable: $tool" >&2; exit 1; }
done

OUTPUT_DIR="$(mkdir -p "$OUTPUT_DIR" && cd "$OUTPUT_DIR" && pwd -P)"
case "$OUTPUT_DIR/" in
    "$TARGET_ROOT/"*) ;;
    *) echo "Output must remain under rust/target." >&2; exit 1 ;;
esac

# Pinned dmgbuild in a throwaway venv under rust/target (needs network only the first time).
if ! cmp -s "$SCRIPT_DIR/dmg-requirements.txt" "$VENV/requirements.stamp" 2>/dev/null; then
    rm -rf "$VENV"
    /usr/bin/python3 -m venv "$VENV"
    "$VENV/bin/python" -m pip install --quiet --disable-pip-version-check \
        -r "$SCRIPT_DIR/dmg-requirements.txt"
    cp "$SCRIPT_DIR/dmg-requirements.txt" "$VENV/requirements.stamp"
fi

VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$INTEL_APP/Contents/Info.plist")"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] || {
    echo "Bundle version is not safe for an artifact filename: $VERSION" >&2
    exit 1
}

validate_source() {
    local app="$1" arch="$2" team="$3"
    [[ -d "$app" && ! -L "$app" ]] || { echo "Missing or unsafe source bundle: $app" >&2; return 1; }
    "$VALIDATOR" "$app" "$arch" "$team"
}

validate_source "$INTEL_APP" x86_64 "$EXPECTED_TEAM"
if [[ "$BUILD_ARM" == true ]]; then
    [[ "$VERSION" == "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$ARM_APP/Contents/Info.plist")" ]] || {
        echo "Intel and Apple Silicon source bundle versions do not match." >&2
        exit 1
    }
    validate_source "$ARM_APP" arm64 -
fi

# Render and verify the static 1x background once, before any packaging.
BG_SCRATCH="$(mktemp -d "$OUTPUT_DIR/.aum-dmg-background.XXXXXX")"
SCRATCH_DIRS+=("$BG_SCRATCH")
/usr/bin/swift "$SCRIPT_DIR/dmg-arrow.swift" "$BG_SCRATCH/background.png" \
    "$CANVAS_W" "$CANVAS_H" "$ARROW_X" "$ICON_Y" "$ARROW_W" 1
/usr/bin/python3 -I "$SCRIPT_DIR/test_dmg_background.py" "$BG_SCRATCH/background.png" \
    "$CANVAS_W" "$CANVAS_H" "$ARROW_X" "$ICON_Y" "$ARROW_W"

build_one() {
    local source_app="$1" arch="$2" flavor="$3" team="$4"
    local volume="AUM $flavor $VERSION${VOLUME_SUFFIX:+ $VOLUME_SUFFIX}"
    local dmg="$OUTPUT_DIR/Agent-Usage-Monitor-$VERSION-macOS-$flavor.dmg"
    local checksum="$dmg.sha256"
    local mount="/Volumes/$volume"
    [[ ! -e "$mount" ]] || { echo "Refusing to reuse an existing mount path: $mount" >&2; return 1; }
    [[ ! -L "$dmg" ]] || { echo "Refusing to replace a symlink: $dmg" >&2; return 1; }
    rm -f "$dmg"

    "$VENV/bin/dmgbuild" -s "$SCRIPT_DIR/dmg-settings.py" \
        -D "app=$source_app" -D "app_name=$APP_NAME" -D "background=$BG_SCRATCH/background.png" \
        -D "win_w=$WIN_W" -D "win_h=$WIN_H" -D "icon_size=$ICON_SIZE" -D "icon_y=$ICON_Y" \
        -D "app_x=$APP_X" -D "apps_x=$APPS_X" "$volume" "$dmg"

    /usr/bin/hdiutil verify -quiet "$dmg"

    # Layout persistence: remount the finished image read-only and inspect it.
    /usr/bin/hdiutil attach -quiet -nobrowse -readonly -noverify -noautoopen "$dmg" >/dev/null
    [[ -d "$mount" ]] || { echo "The image mounted at an unexpected path: expected $mount" >&2; return 1; }
    MOUNT_POINTS+=("$mount")
    [[ -d "$mount/$APP_NAME/Contents" && -L "$mount/Applications" && -s "$mount/.DS_Store" ]] || {
        echo "Mounted DMG is missing its app, Applications shortcut or Finder layout: $dmg" >&2
        return 1
    }
    cmp -s "$REPO_ROOT/THIRD-PARTY-NOTICES.md" \
        "$mount/$APP_NAME/Contents/Resources/THIRD-PARTY-NOTICES.md" || {
        echo "Mounted DMG is missing the exact third-party notices: $dmg" >&2
        return 1
    }
    [[ "$(/usr/bin/readlink "$mount/Applications")" == /Applications ]] || {
        echo "Applications shortcut has the wrong target: $dmg" >&2
        return 1
    }
    [[ -z "$(/usr/bin/xattr "$mount/$APP_NAME")" ]] || {
        echo "The bundle root carries extended attributes: $dmg" >&2
        return 1
    }
    "$VENV/bin/python" "$SCRIPT_DIR/verify-dmg-layout.py" "$mount" "$APP_NAME" \
        "$WIN_W" "$WIN_H" "$ICON_SIZE" "$APP_X" "$APPS_X" "$ICON_Y"
    "$VALIDATOR" "$mount/$APP_NAME" "$arch" "$team"
    /usr/bin/hdiutil detach "$mount" -quiet

    /usr/bin/python3 "$SCRIPT_DIR/write_dmg_checksum.py" "$dmg" "$checksum"
    echo "Built $dmg ($(du -h "$dmg" | /usr/bin/awk '{print $1}'))"
    echo "SHA-256 $(cat "$checksum")"
}

build_one "$INTEL_APP" x86_64 Intel "$EXPECTED_TEAM"
if [[ "$BUILD_ARM" == true ]]; then
    build_one "$ARM_APP" arm64 Apple-Silicon -
fi
