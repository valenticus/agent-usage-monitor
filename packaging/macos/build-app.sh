#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
MANIFEST="$REPO_ROOT/rust/Cargo.toml"
OUTPUT_DIR="$REPO_ROOT/rust/target/macos"
MACOS_MIN_VERSION="14.0"
SIGNING_IDENTITY="${AUM_SIGNING_IDENTITY:--}"
QA_NOTIFICATIONS=0
MACOS_UPDATE_QA=0
OUTPUT_EXPLICIT=0
ARCH="${AUM_ARCH:-$(uname -m)}"
EXPECTED_ARCHS="${AUM_EXPECTED_ARCHS:-}"
QA_VERSION=""
EXPECTED_TEAM_ID="K9XMA8AGM9"

usage() {
    cat <<'EOF'
Usage: packaging/macos/build-app.sh [--arch x86_64|arm64] [--qa-notifications]
       [--macos-update-qa --qa-version VERSION]
       [--output-dir DIR]
       [--sign-identity IDENTITY] [--expected-archs ARCHES]

Builds a macOS .app for Intel or Apple Silicon from the locked, offline Rust
workspace. The default architecture is the host architecture. By default it
uses an ad-hoc signature; pass an Apple Development identity for local QA.

--qa-notifications builds a debug-only synthetic alert sequence in a separate
QA bundle. It never enables provider refresh. The stable bundle identity is
shared so existing notification authorization applies.
EOF
}

while (($#)); do
    case "$1" in
        --arch)
            [[ $# -ge 2 ]] || { usage >&2; exit 2; }
            ARCH="$2"
            shift 2
            ;;
        --output-dir)
            [[ $# -ge 2 ]] || { usage >&2; exit 2; }
            OUTPUT_DIR="$2"
            OUTPUT_EXPLICIT=1
            shift 2
            ;;
        --qa-notifications)
            QA_NOTIFICATIONS=1
            shift
            ;;
        --macos-update-qa)
            MACOS_UPDATE_QA=1
            shift
            ;;
        --qa-version)
            [[ $# -ge 2 ]] || { usage >&2; exit 2; }
            QA_VERSION="$2"
            shift 2
            ;;
        --sign-identity)
            [[ $# -ge 2 ]] || { usage >&2; exit 2; }
            SIGNING_IDENTITY="$2"
            shift 2
            ;;
        --expected-archs)
            [[ $# -ge 2 ]] || { usage >&2; exit 2; }
            EXPECTED_ARCHS="$2"
            shift 2
            ;;
        --help|-h)
            usage
            exit 0
            ;;
        *)
            usage >&2
            exit 2
            ;;
    esac
done

if ((MACOS_UPDATE_QA)); then
    [[ "$OUTPUT_EXPLICIT" == 1 && -n "$QA_VERSION" && -s "${AUM_MACOS_QA_CA_FILE:-}" ]] || {
        echo "macOS updater QA requires --output-dir, --qa-version and AUM_MACOS_QA_CA_FILE." >&2
        exit 2
    }
    ((QA_NOTIFICATIONS == 0)) || { echo "Updater QA and notification QA are separate build modes." >&2; exit 2; }
    [[ "$OUTPUT_DIR" != "$REPO_ROOT/rust/target/macos" && "$OUTPUT_DIR" != "$REPO_ROOT/rust/target/macos-arm64" ]] || {
        echo "macOS updater QA output must be isolated from release bundle directories." >&2
        exit 2
    }
    [[ "$QA_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] || {
        echo "QA version is not a valid bundle version: $QA_VERSION" >&2
        exit 2
    }
    export AUM_MACOS_QA_VERSION="$QA_VERSION"
    export AUM_MACOS_QA_CA_FILE
fi

if ((QA_NOTIFICATIONS && !OUTPUT_EXPLICIT)); then
    OUTPUT_DIR="$REPO_ROOT/rust/target/macos-qa-bundle"
fi

[[ "$(uname -s)" == Darwin ]] || { echo "macOS packaging requires Darwin." >&2; exit 1; }
case "$ARCH" in
    x86_64) TARGET="x86_64-apple-darwin" ;;
    arm64|aarch64) ARCH="arm64"; TARGET="aarch64-apple-darwin" ;;
    *) echo "Unsupported macOS architecture: $ARCH (expected x86_64 or arm64)." >&2; exit 2 ;;
esac
if [[ "$ARCH" == "arm64" && "$OUTPUT_DIR" == "$REPO_ROOT/rust/target/macos" ]]; then
    OUTPUT_DIR="$REPO_ROOT/rust/target/macos-arm64"
fi
if [[ -z "$EXPECTED_ARCHS" ]]; then EXPECTED_ARCHS="$ARCH"; fi
[[ "$EXPECTED_ARCHS" == "$ARCH" ]] || {
    echo "Expected architecture set '$EXPECTED_ARCHS' must match --arch '$ARCH'." >&2
    exit 2
}
export MACOSX_DEPLOYMENT_TARGET="$MACOS_MIN_VERSION"

OUTPUT_DIR="$(mkdir -p "$OUTPUT_DIR" && cd "$OUTPUT_DIR" && pwd -P)"
case "$OUTPUT_DIR/" in
    "$REPO_ROOT/rust/target/"*) ;;
    *) echo "Output must remain under rust/target to protect source and user data." >&2; exit 1 ;;
esac
PRODUCTION_OUTPUT="$REPO_ROOT/rust/target/macos"
if [[ "$OUTPUT_DIR" == "$PRODUCTION_OUTPUT" && "$SIGNING_IDENTITY" == "-" ]]; then
    echo "The production bundle requires the Apple Development identity for Team $EXPECTED_TEAM_ID." >&2
    exit 1
fi
APP_NAME="Agent Usage Monitor.app"
if [[ "$OUTPUT_DIR" == "$REPO_ROOT/rust/target/macos-arm64" ]]; then
    APP_NAME="Agent Usage Monitor Apple Silicon.app"
fi

VERSION="$(cargo metadata --manifest-path "$MANIFEST" --no-deps --format-version 1 --offline \
    | /usr/bin/python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "agent-usage-monitor-ui"))')"
if ((MACOS_UPDATE_QA)); then VERSION="$QA_VERSION"; fi
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] || {
    echo "Cargo package version is not a safe bundle version: $VERSION" >&2
    exit 1
}

if ((QA_NOTIFICATIONS)); then
    cargo build --manifest-path "$MANIFEST" --workspace --target "$TARGET" --locked --offline
    cargo rustc --manifest-path "$MANIFEST" -p agent-usage-monitor-core \
        --bin agent-usage-monitor-claude-bridge --target "$TARGET" --locked --offline -- \
        -C "link-arg=-mmacosx-version-min=$MACOS_MIN_VERSION"
    BUILD_DIR="$REPO_ROOT/rust/target/$TARGET/debug"
else
    if ((MACOS_UPDATE_QA)); then
        cargo build --manifest-path "$MANIFEST" -p agent-usage-monitor-ui \
            --release --target "$TARGET" --features macos-qa --locked --offline
    else
        cargo build --manifest-path "$MANIFEST" --workspace --release --target "$TARGET" \
            --locked --offline
    fi
    cargo rustc --manifest-path "$MANIFEST" -p agent-usage-monitor-core \
        --bin agent-usage-monitor-claude-bridge --release --target "$TARGET" --locked --offline -- \
        -C "link-arg=-mmacosx-version-min=$MACOS_MIN_VERSION"
    BUILD_DIR="$REPO_ROOT/rust/target/$TARGET/release"
fi

APP="$OUTPUT_DIR/$APP_NAME"
STAGING="$(mktemp -d "$OUTPUT_DIR/.aum-app-build.XXXXXX")"
ICONSET="$STAGING/AppIcon.iconset"
trap 'rm -rf "$STAGING"' EXIT
mkdir -p "$ICONSET" "$STAGING/App.app/Contents/MacOS" \
    "$STAGING/App.app/Contents/Helpers" "$STAGING/App.app/Contents/Resources"

for size in 16 32 128 256 512; do
    /usr/bin/sips -s format png -z "$size" "$size" "$REPO_ROOT/assets/icon.png" \
        --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    if ((size <= 512)); then
        double=$((size * 2))
        /usr/bin/sips -s format png -z "$double" "$double" "$REPO_ROOT/assets/icon.png" \
            --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
    fi
done
/usr/bin/iconutil -c icns "$ICONSET" -o "$STAGING/App.app/Contents/Resources/AppIcon.icns"

cp "$BUILD_DIR/agent-usage-monitor" \
    "$STAGING/App.app/Contents/MacOS/agent-usage-monitor"
cp "$BUILD_DIR/agent-usage-monitor-claude-bridge" \
    "$STAGING/App.app/Contents/Helpers/agent-usage-monitor-claude-bridge"
cp "$REPO_ROOT/THIRD-PARTY-NOTICES.md" \
    "$STAGING/App.app/Contents/Resources/THIRD-PARTY-NOTICES.md"
chmod 755 "$STAGING/App.app/Contents/MacOS/agent-usage-monitor" \
    "$STAGING/App.app/Contents/Helpers/agent-usage-monitor-claude-bridge"

/usr/bin/sed -e "s/@VERSION@/$VERSION/g" \
    -e "s/@MACOS_MIN_VERSION@/$MACOS_MIN_VERSION/g" "$SCRIPT_DIR/Info.plist.in" \
    > "$STAGING/App.app/Contents/Info.plist"
/usr/bin/plutil -lint "$STAGING/App.app/Contents/Info.plist"

# Release builds ship stripped executables. The unstripped binaries and their
# dSYMs are kept beside the bundle, never inside it; only the bundle copies are
# stripped, so Cargo's own output stays untouched. Strip before codesign: it
# changes the signed bytes.
SYMBOLS="$STAGING/symbols"
BUNDLED_BINARIES=(
    "$STAGING/App.app/Contents/MacOS/agent-usage-monitor"
    "$STAGING/App.app/Contents/Helpers/agent-usage-monitor-claude-bridge"
)
if ((!QA_NOTIFICATIONS)); then
    mkdir -p "$SYMBOLS"
    for binary in "${BUNDLED_BINARIES[@]}"; do
        name="$(basename "$binary")"
        cp "$BUILD_DIR/$name" "$SYMBOLS/$name"
        /usr/bin/dsymutil "$SYMBOLS/$name" -o "$SYMBOLS/$name.dSYM"
        /usr/bin/strip "$binary"
    done
fi

if [[ "$SIGNING_IDENTITY" == "-" ]]; then
    codesign --force --sign - --timestamp=none \
        --identifier com.valenticus.agent-usage-monitor.claude-bridge \
        "$STAGING/App.app/Contents/Helpers/agent-usage-monitor-claude-bridge"
    codesign --force --sign - --timestamp=none \
        "$STAGING/App.app"
else
    codesign --force --sign "$SIGNING_IDENTITY" --timestamp=none \
        --identifier com.valenticus.agent-usage-monitor.claude-bridge \
        "$STAGING/App.app/Contents/Helpers/agent-usage-monitor-claude-bridge"
    codesign --force --sign "$SIGNING_IDENTITY" --timestamp=none \
        "$STAGING/App.app"
fi

# A crash report is matched to its symbols by Mach-O UUID: the shipped binary,
# the unstripped copy and the dSYM must agree.
macho_uuids() {
    /usr/bin/dwarfdump --uuid "$1" | /usr/bin/awk '/^UUID:/ {print $2, $3}'
}
if ((!QA_NOTIFICATIONS)); then
    for binary in "${BUNDLED_BINARIES[@]}"; do
        name="$(basename "$binary")"
        shipped="$(macho_uuids "$binary")"
        [[ -n "$shipped" && "$shipped" == "$(macho_uuids "$SYMBOLS/$name")" \
            && "$shipped" == "$(macho_uuids "$SYMBOLS/$name.dSYM")" ]] || {
            echo "Diagnostic symbol UUIDs do not match the bundled $name." >&2
            exit 1
        }
    done
fi

if [[ "$SIGNING_IDENTITY" == "-" ]]; then
    VALIDATION_TEAM="-"
else
    VALIDATION_TEAM="$EXPECTED_TEAM_ID"
fi
"$SCRIPT_DIR/validate-app.sh" "$STAGING/App.app" "$EXPECTED_ARCHS" "$VALIDATION_TEAM"

SYMBOLS_OUT="$OUTPUT_DIR/symbols"
BACKUP=""
SYMBOLS_BACKUP=""
if [[ -e "$APP" ]]; then
    [[ ! -L "$APP" && -d "$APP/Contents" && -f "$APP/Contents/Info.plist" ]] || {
        echo "Refusing to replace non-bundle output: $APP" >&2
        exit 1
    }
    BACKUP="$OUTPUT_DIR/.Agent Usage Monitor.previous.$$"
    [[ ! -e "$BACKUP" ]] || { echo "Refusing to overwrite existing backup: $BACKUP" >&2; exit 1; }
fi
if [[ -e "$SYMBOLS_OUT" || -L "$SYMBOLS_OUT" ]]; then
    [[ ! -L "$SYMBOLS_OUT" && -d "$SYMBOLS_OUT" ]] || {
        echo "Refusing to replace non-directory symbol output: $SYMBOLS_OUT" >&2
        exit 1
    }
    SYMBOLS_BACKUP="$OUTPUT_DIR/.symbols.previous.$$"
    [[ ! -e "$SYMBOLS_BACKUP" ]] || { echo "Refusing to overwrite existing backup: $SYMBOLS_BACKUP" >&2; exit 1; }
fi

# The bundle and its symbols are replaced together. The bundle goes in last, so
# a new app is never left beside old or missing symbols. Symbols of a replaced
# build are removed even when this build (notification QA) produces none.
install_output() {
    if [[ -n "$BACKUP" ]]; then mv "$APP" "$BACKUP" || return 1; fi
    if [[ -n "$SYMBOLS_BACKUP" ]]; then mv "$SYMBOLS_OUT" "$SYMBOLS_BACKUP" || return 1; fi
    if ((!QA_NOTIFICATIONS)); then mv "$SYMBOLS" "$SYMBOLS_OUT" || return 1; fi
    mv "$STAGING/App.app" "$APP"
}
if ! install_output; then
    # Take the new symbols back into staging before restoring the previous ones.
    if ((!QA_NOTIFICATIONS)) && [[ ! -e "$SYMBOLS" && -d "$SYMBOLS_OUT" ]]; then
        mv "$SYMBOLS_OUT" "$SYMBOLS"
    fi
    if [[ -n "$SYMBOLS_BACKUP" && -d "$SYMBOLS_BACKUP" ]]; then mv "$SYMBOLS_BACKUP" "$SYMBOLS_OUT"; fi
    if [[ -n "$BACKUP" && -d "$BACKUP" ]]; then mv "$BACKUP" "$APP"; fi
    echo "Could not install validated app bundle and symbols; previous output was restored." >&2
    exit 1
fi
if [[ -n "$BACKUP" ]]; then rm -rf "$BACKUP"; fi
if [[ -n "$SYMBOLS_BACKUP" ]]; then rm -rf "$SYMBOLS_BACKUP"; fi
if ((!QA_NOTIFICATIONS)); then
    echo "Diagnostic symbols (not for distribution): $SYMBOLS_OUT"
fi

echo "Built $APP ($ARCH, version $VERSION, signing identity: $SIGNING_IDENTITY)"
echo "Bundle identifier: com.valenticus.agent-usage-monitor"
