# F9.3 native macOS QA (run on a MacBook)

CI only compiles and unit-tests the macOS code. Everything below needs a real Mac. Use a **debug build**, an **isolated profile** and a **disposable bundle ID**; never touch the production settings, login item or notification permission of an installed AUM. Updates stay off in production (`APP_UPDATES_ENABLED=false`); these commands drive the update UI through QA-only previews.

```sh
git fetch origin && git checkout feat/v0.5.0-updater
cd rust && cargo build -p agent-usage-monitor-ui          # debug, native arch
BIN="$PWD/target/debug/agent-usage-monitor"
export HOME="$(mktemp -d)"                                # isolated profile
```

## 1. Geometry, Retina scaling, work area

For each state in `idle checking available available-ready current long offline http invalid timeout unverified invitation downloading verifying preparing installing restarting failed-download failed-install failed-install-unconfirmed`:

```sh
mkdir -p /tmp/aum-qa
"$BIN" --qa-isolated --empty --qa-geometry \
  --qa-about-distribution=installer --qa-about-status=<state> \
  --qa-snapshot=/tmp/aum-qa 2>&1 | grep -E 'QA_GEOMETRY tab=|QA_SNAPSHOT'
```

Pass criteria, per state and per tab (`general`, `notifications`, `about`): `scroll_extent=0.00`, the About `footer_bottom` is not greater than `flickable_viewport`, and no wrapped status or warning line is cut (look at `/tmp/aum-qa/settings-about-*.png`). Repeat in Light and Dark appearance, and in Ukrainian, English, Polish and Russian (Settings, General, Language, or pass the language in the profile).

Run it on (a) the built-in Retina display (`scale=2.0000` in the log), (b) an external 1x display (`scale=1.0000`), and (c) a "More Space" scaled mode whose visible height is **smaller** than the `required=` value in the log. In (c) the window must stay fully inside the visible area; vertical scrolling is then expected and is the open decision recorded in the state document ("Settings taller than the work area"). Record `required`, the visible height and `scroll_extent`.

## 2. AppKit menu bar item and opening About

```sh
rm -rf "${TMPDIR:-/tmp}/aum-qa-update"
"$BIN" --qa-isolated --empty --qa-update-offer=0.5.0 2>&1 | grep QA_UPDATE
```

Expected lines: `automatic-1 new_version_events=1`, `automatic-2 new_version_events=0`, `manual new_version_events=0`, `tray_item=Some("Update available v0.5.0")`, `after_tray_click settings_visible=true selected_tab=2`. While it runs (about 5 s) the menu bar menu shows the extra "Update available v0.5.0" row between Settings and Quit; click it by hand once (run it again with the temp folder removed) and confirm it opens Settings, About. Re-running **without** removing the temp folder must give `new_version_events=0` (once per version); `--qa-update-offer=0.5.1` announces again.

## 3. Notifications with and without permission

The banner comes from the real `UNUserNotificationCenter` path.

1. Fresh bundle ID, permission **not determined**: the update notification must not trigger a permission prompt by itself (prompts come only from the explicit Settings test button). Expect no banner and no crash.
2. System Settings, Notifications, allow banners for the app, repeat section 2: one banner with the version number, none on the second automatic check.
3. Deny notifications, repeat: no banner, the menu bar item and the About status still appear.
4. Turn off "Notifications" inside AUM Settings (master switch): no banner, the item still appears.

## 3b. Paged Settings on a small visible frame

In a scaled mode whose visible height (minus the title bar) is below the Settings content, the window must switch to inner pages: a "‹ 1 / N ›" pager at the right of the title, no scrollbar, every control reachable (Left/Right/PageUp/PageDown move while the pager has focus; clicking a button focuses it), the update status page opened from the menu bar item. Check each tab, all four languages, both appearances, then return to a large mode: the single-column design must come back unchanged. Record the visible height, the number of pages per tab and any scroll extent (`AUM_TRACE_MENU_BAR=1` prints it).

## 4. What stays unverified until this is done

Retina and scaled-mode geometry, the AppKit menu item, the banner and its permission states, Gatekeeper and installed-app behaviour. Do not report them as verified from CI.
