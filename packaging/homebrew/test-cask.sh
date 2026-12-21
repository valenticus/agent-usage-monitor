#!/bin/bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
candidate="$repo_root/packaging/homebrew/Casks/agent-usage-monitor.rb"
old_cask="$repo_root/packaging/homebrew/testdata/agent-usage-monitor-0.4.0.rb"
candidate_version="$(sed -n 's/^  version "\(.*\)"$/\1/p' "$candidate")"
test -n "$candidate_version"
work="$(mktemp -d "${RUNNER_TEMP:-/tmp}/aum-homebrew-cask-${RUNNER_ARCH:-native}.XXXXXX")"
runner_home="${HOME:?GitHub runner must provide its account HOME}"
isolated_home="$work/home"
isolated_cache="$work/cache"
tap_source="$work/tap-source"
tap_clone="$(brew --repository)/Library/Taps/valenticus/homebrew-aum-ci"
cask_name="valenticus/aum-ci/agent-usage-monitor"
runner_marker="$runner_home/Library/Application Support/Agent Usage Monitor/install-channel"
marker="$isolated_home/Library/Application Support/Agent Usage Monitor/install-channel"

trust_test_cask() {
  local brew_bin="$1"
  local version major
  version="$("$brew_bin" --version | sed -n '1s/^Homebrew //p')"
  major="${version%%.*}"
  if [[ ! "$major" =~ ^[0-9]+$ ]]; then
    echo "Unable to determine Homebrew version from: $version" >&2
    return 1
  fi

  if (( major >= 6 )); then
    echo "Homebrew $version: trusting only $cask_name"
    "$brew_bin" trust --cask "$cask_name"
  else
    echo "Homebrew $version predates tap trust; no trust override is needed"
  fi
}

# A normal macOS account already has ~/Library. Seed only that standard parent
# in the disposable HOME so Homebrew's sandbox can grant the hook's narrower
# Application Support write path without allowing creation above it.
mkdir -p "$isolated_home/Library" "$isolated_cache" "$tap_source/Casks"
export HOME="$isolated_home"
export HOMEBREW_CACHE="$isolated_cache"
export HOMEBREW_NO_AUTO_UPDATE=1
export HOMEBREW_NO_ANALYTICS=1
export HOMEBREW_NO_INSTALL_CLEANUP=1
export HOMEBREW_NO_ENV_HINTS=1

brew style "$candidate"
test -d "$HOMEBREW_CACHE" && test -w "$HOMEBREW_CACHE"
test "$(brew --cache)" = "$HOMEBREW_CACHE"
cache_probe="$HOMEBREW_CACHE/.aum-cache-access-check"
printf 'cache-ok\n' > "$cache_probe"
test -r "$cache_probe" && test -w "$cache_probe"
rm "$cache_probe"

cp "$candidate" "$tap_source/Casks/agent-usage-monitor.rb"
git -C "$tap_source" init -q
git -C "$tap_source" config user.name "Homebrew Cask CI"
git -C "$tap_source" config user.email "homebrew-cask-ci@example.invalid"
git -C "$tap_source" add Casks/agent-usage-monitor.rb
git -C "$tap_source" commit -qm "Test candidate $candidate_version cask"
brew tap valenticus/aum-ci "$tap_source"
trust_test_cask brew
brew audit --cask --strict --online "$cask_name"

# Exercise the default Homebrew prefix and default /Applications appdir on a
# disposable hosted runner. This only installs the app; it never launches it.
brew install --cask valenticus/aum-ci/agent-usage-monitor
test -d "/Applications/Agent Usage Monitor.app"
printf 'Cask marker expected in Homebrew context HOME: %s\n' "$marker"
if [[ ! -f "$marker" ]]; then
  echo "Structured postflight did not create marker in isolated Homebrew HOME" >&2
  exit 1
fi
test -f "$marker"
test ! -e "$runner_marker"
test "$(cat "$marker")" = "channel=homebrew"
brew uninstall --cask valenticus/aum-ci/agent-usage-monitor
test ! -e "/Applications/Agent Usage Monitor.app"
test ! -e "$marker"

# Install 0.4.0 into a custom appdir, update the local tap to the
# candidate, and verify Homebrew upgrades and then removes the app and marker.
cp "$old_cask" "$tap_clone/Casks/agent-usage-monitor.rb"
brew install --cask --appdir="$work/upgrade-apps" valenticus/aum-ci/agent-usage-monitor
test -d "$work/upgrade-apps/Agent Usage Monitor.app"
cp "$candidate" "$tap_clone/Casks/agent-usage-monitor.rb"
brew upgrade --cask --appdir="$work/upgrade-apps" valenticus/aum-ci/agent-usage-monitor
test "$(brew list --cask --versions agent-usage-monitor)" = "agent-usage-monitor $candidate_version"
test -d "$work/upgrade-apps/Agent Usage Monitor.app"
test "$(cat "$marker")" = "channel=homebrew"
brew uninstall --cask valenticus/aum-ci/agent-usage-monitor
test ! -e "$work/upgrade-apps/Agent Usage Monitor.app"
test ! -e "$marker"

# Isolate a second Homebrew installation at a user-writable custom prefix and
# verify the candidate with a separate appdir. Homebrew's structured Cask hook
# writes its per-user marker under the disposable Homebrew HOME;
# uninstall must remove it. Homebrew state and cache remain under the test HOME.
case "$(uname -m)" in
  arm64)
    custom_prefix="/opt/aum"
    test ! -e "$custom_prefix"
    install_script="$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
    NONINTERACTIVE=1 /bin/bash -c "$install_script" -- --path "$custom_prefix"
    custom_brew="$custom_prefix/bin/brew"
    test -x "$custom_brew"
    export PATH="$custom_prefix/bin:$custom_prefix/sbin:$PATH"
    test "$("$custom_brew" --prefix)" = "$custom_prefix"
    custom_cache="$work/custom-prefix-cache"
    mkdir -p "$custom_cache"
    export HOMEBREW_CACHE="$custom_cache"
    test -d "$HOMEBREW_CACHE" && test -w "$HOMEBREW_CACHE"
    test "$("$custom_brew" --cache)" = "$HOMEBREW_CACHE"
    custom_cache_probe="$HOMEBREW_CACHE/.aum-cache-access-check"
    printf 'cache-ok\n' > "$custom_cache_probe"
    test -r "$custom_cache_probe" && test -w "$custom_cache_probe"
    rm "$custom_cache_probe"
    "$custom_brew" tap valenticus/aum-ci "$tap_source"
    trust_test_cask "$custom_brew"
    "$custom_brew" install --cask --appdir="$work/custom-prefix-apps" valenticus/aum-ci/agent-usage-monitor
    test -d "$work/custom-prefix-apps/Agent Usage Monitor.app"
    test "$(cat "$marker")" = "channel=homebrew"
    "$custom_brew" uninstall --cask valenticus/aum-ci/agent-usage-monitor
    test ! -e "$work/custom-prefix-apps/Agent Usage Monitor.app"
    test ! -e "$marker"
    ;;
  x86_64)
    echo "NOT SUPPORTED: separate custom-prefix Homebrew installation on Intel; the official macOS installer only supports Apple Silicon. Custom --appdir remains tested above with the installed Intel Homebrew."
    ;;
  *)
    echo "Unexpected architecture for Homebrew custom-prefix validation: $(uname -m)" >&2
    exit 1
    ;;
esac
