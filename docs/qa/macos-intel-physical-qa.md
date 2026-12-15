# macOS Intel physical QA handoff

Run this on the Intel MacBook from a clean checkout of `feat/v0.5.0-updater`. The app version, bundle ID, production publisher list and production update switch remain unchanged. Production updater activation is not part of this QA.

## 0. Preconditions and isolated build outputs

```sh
git status --short
git rev-parse --short HEAD
test "$(uname -m)" = x86_64
sw_vers
mkdir -p rust/target/macos-intel-physical-qa/tmp rust/target/macos-intel-physical-qa/home
export AUM_QA_ROOT="$PWD/rust/target/macos-intel-physical-qa"
export AUM_QA_HOME="$AUM_QA_ROOT/home"
export AUM_QA_TMP="$AUM_QA_ROOT/tmp"
```

Use this profile only for test runs. Never point `HOME` at the regular account. Do not copy production settings, notification permissions, login items, provider credentials or Claude data into it. Build outputs and screenshots stay under `rust/target/macos-intel-physical-qa/`.

## 1. Build the Intel DMG and inspect Gatekeeper inputs

The CI DMG and the locally built DMG use ad-hoc signatures. They validate packaging and signature integrity, but they are not Developer ID signed or notarized release candidates. A Gatekeeper rejection is expected; do not use “Open Anyway”, `spctl --master-disable`, `xattr -d`, or any other quarantine bypass.

```sh
packaging/macos/build-app.sh \
  --arch x86_64 \
  --output-dir "$AUM_QA_ROOT/bundle" \
  --sign-identity -

packaging/macos/build-dmgs.sh \
  --intel-app "$AUM_QA_ROOT/bundle/Agent Usage Monitor.app" \
  --intel-only --intel-team - \
  --output-dir "$AUM_QA_ROOT/dmg"

APP="$AUM_QA_ROOT/bundle/Agent Usage Monitor.app"
DMG="$AUM_QA_ROOT/dmg/Agent-Usage-Monitor-0.4.1-macOS-Intel.dmg"
packaging/macos/validate-app.sh "$APP" x86_64 -
shasum -a 256 "$DMG" "$DMG.sha256"
hdiutil verify "$DMG"
xattr -lr "$DMG" || true
spctl --assess --type execute --verbose=4 "$APP"; echo "spctl exit=$? (ad-hoc rejection expected)"
```

If the test DMG is downloaded through a browser, record whether `com.apple.quarantine` is present on the DMG and copied app, then run `spctl --assess --type execute --verbose=4 "$APP"`. Do not remove quarantine. The exact CI artifact is `aum-macos-dmgs-7c88807ef5a5dd3f1b7d633e40711d47e54b6fde` from macOS DMG workflow run `49541811878` (the PR merge-ref build for branch head `b1892e6`). Download through the Actions page to test browser quarantine; `gh run download` does not reproduce that browser behavior. The ad-hoc signature means this run can observe the rejection path only, not a successful production Gatekeeper launch.

For Finder layout and drag-copy, mount the DMG read-only and copy the app only into a disposable folder under `$AUM_QA_ROOT`; do not copy it to `/Applications` or over an installed app. Record mount, copy, and detach results. This checks DMG usability without registering or launching an app with the production bundle ID.

## 2. Debug UI, update offer and notification preview

```sh
cargo build --manifest-path rust/Cargo.toml --locked \
  -p agent-usage-monitor-ui --bin agent-usage-monitor
BIN="$PWD/rust/target/debug/agent-usage-monitor"

HOME="$AUM_QA_HOME" TMPDIR="$AUM_QA_TMP" \
  "$BIN" --qa-isolated --empty --qa-update-offer=0.5.0 2>&1 \
  | tee "$AUM_QA_ROOT/update-offer.log"
```

The supported fixture uses the real debug controller/notified-store/tray-to-Settings path with an unavailable installer. Expect one offer for `0.5.0`, no duplicate offer on the second automatic check, then a tray/menu item and Settings opening on the Updates tab. This preview cannot download or install anything. Inspect the menu item and selected tab while the short-lived process runs. `TMPDIR` keeps its once-per-version marker inside the QA directory. The macOS notification adapter may be suppressed by the isolated profile or OS authorization; do not grant or change notification permission for this preview. A visible production-style banner is therefore not a pass criterion for this harness.

## 3. Claude sample statistics and reset countdown

```sh
HOME="$AUM_QA_HOME" TMPDIR="$AUM_QA_TMP" "$BIN" --demo
```

In the UI, confirm the Claude sample row, usage percentage, and localized reset countdown render and tick. Confirm the Demo label is visible. Demo mode is synthetic and does not contact Codex or Claude. Do not enable Claude CLI refresh, enable the bridge, or invoke `claude -p --no-session-persistence /usage` for this check.

## 4. Updater install, restart, health, rollback and recovery boundary

There is no safe physical macOS command in this branch for a full update transaction. `--qa-update-offer` is preview-only; the production update switch is off, the production publisher anchors are empty, and no macOS test-only signed-feed/installer fixture is wired into the app. Do not add a root, alter publisher/version data, or turn on production updates to force the scenario. Consequently DMG download through the updater, swap/install, updater-driven restart/health acceptance, physical rollback/recovery, and update-banner click-to-install remain **NOT RUN / blocked on a separate test-harness fixture**.

Run the existing native recovery tests on Intel as supporting evidence (they exercise test fixtures, not a physical app replacement):

```sh
cargo test --manifest-path rust/Cargo.toml --locked \
  -p agent-usage-monitor-ui update_helper::macos_recovery
cargo test --manifest-path rust/Cargo.toml --locked \
  -p agent-usage-monitor-ui update_helper::macos_handoff
```

For a future physical transaction test without changing production trust, the required fixture is a test-only app pair and local signed release feed, signed by an ephemeral test root; the test binary must consume it through a test-only seam and use an isolated installation/profile. Current native tests do not provide that end-to-end UI/installer fixture. Do not improvise it on the production code path.

## 5. Logout/login and Homebrew

Logout/login recovery of an active macOS update transaction is also blocked by the missing isolated app/transaction fixture. Do not use the normal AUM login item or production profile to simulate it. Record the actual macOS version and Intel model, then leave this row `NOT RUN` until the test fixture exists.

The Homebrew workflow on this branch runs install/uninstall checks against `/Applications`; it is unsafe to run unchanged on a daily-use Mac because it can replace/remove an existing AUM app. CI run `49541811850` is the available Intel and ARM64 Homebrew evidence. On the Intel MacBook, run only the non-installing local checks:

```sh
brew --version
brew style packaging/homebrew/Casks/agent-usage-monitor.rb
brew audit --cask --strict --online packaging/homebrew/Casks/agent-usage-monitor.rb
```

Do not run `packaging/homebrew/test-cask.sh` on the daily-use host unless `/Applications/Agent Usage Monitor.app` is known absent and a disposable macOS account is being used. Full install/upgrade/uninstall remains CI-only otherwise.

## 6. Intel results sheet

Record command/output, OS build, Intel model, display scaling, observed UI, screenshot paths under the QA root, and pass/fail for: DMG verify/layout/copy; quarantine preservation and Gatekeeper assessment; isolated update-offer preview; Demo Claude statistics/countdown; native recovery test commands; Homebrew style/audit. Keep updater install/restart/health/rollback, visible production banner, notification authorization, and logout/login marked `NOT RUN` unless a future test-only transaction fixture has been reviewed and supplied.

## 7. Apple Silicon checks unavailable on this Intel Mac

Do not claim these from Intel results. They require a physical Apple Silicon Mac: running the ARM64 bundle natively; ARM64 Gatekeeper/quarantine behavior; Apple Silicon GUI, notification banner/click and menu-bar interaction; update/restart/health/rollback and logout/login under an ARM64 app; Homebrew on native ARM64 including a separate custom `/opt/aum` prefix. CI has native ARM64 jobs, but it does not replace these physical GUI/runtime checks. Do not run the Homebrew script's `/opt/aum` installation on a regular Mac; it expects that prefix not to exist.
