#!/bin/bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
candidate="$repo_root/packaging/homebrew/Casks/agent-usage-monitor.rb"
old_cask="$repo_root/packaging/homebrew/testdata/agent-usage-monitor-0.4.0.rb"
work="$(mktemp -d "${RUNNER_TEMP:-/tmp}/aum-homebrew-cask-${RUNNER_ARCH:-native}.XXXXXX")"
isolated_home="$work/home"
tap_source="$work/tap-source"
tap_clone="$(brew --repository)/Library/Taps/valenticus/homebrew-aum-ci"
marker="$isolated_home/Library/Application Support/Agent Usage Monitor/install-channel"

mkdir -p "$isolated_home" "$tap_source/Casks"
export HOME="$isolated_home"
export HOMEBREW_NO_AUTO_UPDATE=1
export HOMEBREW_NO_ANALYTICS=1
export HOMEBREW_NO_INSTALL_CLEANUP=1
export HOMEBREW_NO_ENV_HINTS=1

brew style "$candidate"
brew audit --cask --strict --online "$candidate"

cp "$old_cask" "$tap_source/Casks/agent-usage-monitor.rb"
git -C "$tap_source" init -q
git -C "$tap_source" config user.name "Homebrew Cask CI"
git -C "$tap_source" config user.email "homebrew-cask-ci@example.invalid"
git -C "$tap_source" add Casks/agent-usage-monitor.rb
git -C "$tap_source" commit -qm "Test previous 0.4.0 cask"
brew tap valenticus/aum-ci "$tap_source"

# Exercise the default Homebrew prefix and default /Applications appdir on a
# disposable hosted runner. This only installs the app; it never launches it.
brew install --cask valenticus/aum-ci/agent-usage-monitor
test -d "/Applications/Agent Usage Monitor.app"
test "$(cat "$marker")" = "channel=homebrew"
brew uninstall --cask valenticus/aum-ci/agent-usage-monitor
test ! -e "/Applications/Agent Usage Monitor.app"
test ! -e "$marker"

# Install 0.4.0 into a custom appdir, update the local tap to the 0.4.1
# candidate, and verify Homebrew upgrades and then removes the app and marker.
brew install --cask --appdir="$work/upgrade-apps" valenticus/aum-ci/agent-usage-monitor
test -d "$work/upgrade-apps/Agent Usage Monitor.app"
cp "$candidate" "$tap_clone/Casks/agent-usage-monitor.rb"
brew upgrade --cask --appdir="$work/upgrade-apps" valenticus/aum-ci/agent-usage-monitor
test "$(brew list --cask --versions agent-usage-monitor)" = "agent-usage-monitor 0.4.1"
test -d "$work/upgrade-apps/Agent Usage Monitor.app"
test "$(cat "$marker")" = "channel=homebrew"
brew uninstall --cask valenticus/aum-ci/agent-usage-monitor
test ! -e "$work/upgrade-apps/Agent Usage Monitor.app"
test ! -e "$marker"

# Isolate a second Homebrew installation at a user-writable custom prefix and
# verify the candidate with a separate appdir. Nothing is written to the
# hosted runner user's profile or the standard Homebrew prefix for this case.
custom_prefix="$work/custom-prefix"
install_script="$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
NONINTERACTIVE=1 /bin/bash -c "$install_script" -- --path "$custom_prefix"
custom_brew="$custom_prefix/bin/brew"
test -x "$custom_brew"
export PATH="$custom_prefix/bin:$custom_prefix/sbin:$PATH"
test "$("$custom_brew" --prefix)" = "$custom_prefix"
cp "$candidate" "$tap_source/Casks/agent-usage-monitor.rb"
git -C "$tap_source" add Casks/agent-usage-monitor.rb
git -C "$tap_source" commit -qm "Test candidate 0.4.1 cask"
"$custom_brew" tap valenticus/aum-ci "$tap_source"
"$custom_brew" install --cask --appdir="$work/custom-prefix-apps" valenticus/aum-ci/agent-usage-monitor
test -d "$work/custom-prefix-apps/Agent Usage Monitor.app"
test "$(cat "$marker")" = "channel=homebrew"
"$custom_brew" uninstall --cask valenticus/aum-ci/agent-usage-monitor
test ! -e "$work/custom-prefix-apps/Agent Usage Monitor.app"
test ! -e "$marker"
