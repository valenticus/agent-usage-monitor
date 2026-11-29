# Smart Installer Phase B

The installer requires Inno Setup 6.7.3 or newer. A preprocessor version check
in `AgentUsageMonitor.iss` rejects older compilers. The stable AppId, per-user
scope, install identity, migration behavior, process guard, license file and
standard `[Files]` installation remain in place.

The welcome, destination, ready and completion pages are hidden. Inno's
`UsePreviousAppDir=yes` keeps the recorded directory for an existing install.
For a fresh install with a custom location, pass the standard Inno `/DIR`
parameter, for example:

```text
AgentUsageMonitor-0.3.0-win-x64-setup.exe /DIR="D:\Apps\AgentUsageMonitor"
```

The AUM pre-install checks still reject an existing install at a mismatched
path and refuse to overwrite an unrelated or unverified AUM executable,
including a Portable copy at the requested path. To change a rejected path,
cancel Setup and relaunch it with the correct `/DIR`. Portable copies at other
locations are untouched.

The license page remains visible and requires explicit acceptance. It shows the
complete MIT License in Inno's native scrollable viewer, which fills the page
(the wizard is 125% of Inno's base size). Inno's header panel and the redundant
introductory label are hidden; one AUM brand row (icon from `aum.ico`, app name
and a single instruction line) replaces them. Inno's accept/decline radio
buttons are hidden; a single **Accept and install** button, keyboard-reachable
and not the default button, records acceptance in Inno's own license state. The
install transition begins only after acceptance. Inno's normal page actions
perform all validation and invoke `PrepareToInstall` before copying files.
The license opens at its first line ("MIT License"): Inno 6.7.3 recolours the
text for its custom style by selecting all of it, which scrolls the viewer to
the end, so the page resets caret and scroll position to the top after layout
and focus. The visually hidden license label stays as the viewer's accessible
name, with an AUM-specific instruction in all four languages.

`ShowLanguageDialog=yes` always offers Inno's language list in interactive
Setup (Inno never shows it for `/SILENT` or `/VERYSILENT`). It preselects the
Windows UI language when it is UA/EN/PL/RU, otherwise English, the first
`[Languages]` entry; `UsePreviousLanguage=no` keeps a previous install's
language from overriding that. The choice applies to Setup only; AUM's own
language setting is untouched.

If `PrepareToInstall` returns an error, Inno 6.7.3 remains on the Preparing
page, displays the error, disables its Next control and focuses Cancel. The
installer adds a separate keyboard-accessible Retry control from the shared
failure callback, so it appears whether the failed attempt followed automatic
advancement or a manual Install action. Retry navigates Back through Inno's
normal page action; the automatic transition then re-enters the normal Next
path and calls `PrepareToInstall` again. Destination errors explain that Setup
must be canceled and relaunched with the correct `/DIR` parameter.

Inno retains its native controls on Preparing and Finished pages. This keeps
the standard restart-required preflight action available; the installer does
not hide its Finish/restart control. An explicit `InstallCompleted` guard is
set only at `ssPostInstall`, so a preflight restart, failure or cancellation
cannot launch AUM at `ssDone`.

After acceptance the installer sends `BM_CLICK` only to Inno's visible, enabled
Next button. It checks the page ID immediately after the normal VCL event
returns; an ineffective click exposes a localized manual action. It never
sends the message to a hidden button or schedules repeated automatic clicks.
Because Next is hidden, Inno does not skip the disabled Welcome page by
itself; a one-shot timer advances through it. One gate (`MayAutoAdvance`)
controls every automatic or programmatic Next click: Welcome may advance, the
license only after the explicit acceptance click (so a first license visit
always waits for the user, while Retry re-enters Next with acceptance already
recorded), and Preparing/Installing/Finished stay under Inno's control. The
standard Cancel action remains available.

Preparing (without an error, restart prompt or application list) and
Installing use a compact window: the brand row, Inno's real status text and its
native progress gauge, with Cancel. The file-name line is hidden. Every error,
Retry and restart page returns to the full-size window. When installation
completes, the status line reads "AgentUsageMonitor is installed. Starting…".
`DisableFinishedPage=yes` closes Setup without a Done click; Inno ignores it and
shows its native Finished page whenever a restart is required.

README.md stays packaged and installed, without the `isreadme` flag that would
offer to open it. After successful interactive setup, `ssDone` launches AUM
once with `ExecAsOriginalUser`, then keeps the completed view for 0.7 s before
Setup closes; silent setup, failure, cancellation, restart-required preflight
and uninstall do not launch it. If Setup is explicitly started with **Run as administrator**, Inno
cannot always recover the original unelevated token; normal per-user launch
does not require elevation.

The uninstaller keeps Inno's native confirmation and AUM's running-instance
guard, then shows a compact window that matches Setup: the same brand row (icon
from the installed `aum.ico`, app name, version), Inno's status text and its
real progress bar. Saved data stays by default: only an interactive uninstall
asks, with No as the default button, before deleting `settings.json` and
`alert-state.json`. Silent uninstall shows no window and keeps data.

Compilation and source-level tests do not verify native layout, light/dark
rendering of the brand row, DPI scaling, Retry keyboard focus, cancellation timing, path migration, launch token behavior or screen
reader output. These require an isolated Windows QA run; do not test by
installing over the user's active AUM release candidate.
