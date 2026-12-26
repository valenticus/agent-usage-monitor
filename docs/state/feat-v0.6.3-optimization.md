# State: feat/v0.6.3-optimization

One branch for the whole v0.6.3 cycle. Base: `main` at `f41421f`. Updated 2026-12-26.
Block A passed the Antigravity audit with non-blocking notes; its fixes are included.

## Done (stage A, profile E3)

- `rust/Cargo.toml`: release profile `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`. Panic
  stays `unwind`, Windows CRT stays static, Cargo `strip` is not set.
- `packaging/macos/build-app.sh` (release builds only, not `--qa-notifications`): unstripped copies
  and dSYMs go to `<output-dir>/symbols/`, the bundle copies are stripped before `codesign`, and the
  build fails if the Mach-O UUIDs of bundle, unstripped copy and dSYM differ. Bundle and symbols
  are replaced together with rollback; the bundle goes in last.
- CI symbol artifacts, separate from packages and never release assets: Windows PDBs in `rust.yml`
  (`windows-packaging`), macOS symbols in `macos-dmg.yml` (both bundle jobs). 90 days on `main`,
  14 days elsewhere (repository limit checked: 90, maximum 90). Both PDBs are required by name;
  macOS symbols are zipped with `ditto` before upload.
- Release symbol archiving policy: [docs/release-symbols.md](../release-symbols.md).

## Verified on Windows (rustc 1.101.0)

- Flags: `opt-level=s`, `lto=fat`, `codegen-units=1`, `+crt-static`, no `panic=abort`; neither EXE
  names a VC runtime DLL.
- Sizes equal to experiment E3: app 14 450 688, bridge 422 400 bytes.
- `cargo test --workspace`: dev profile all pass (core 325, UI 384 + 3 ignored, rest 22).
  `--release`: one failure, `update_actions_have_equal_widths_and_fill_the_row`, also with the
  previous release profile (see block E below). Offline signer age tests pass with `--release`.
- `bash -n build-app.sh` passes. Its install block was run on fixtures under Git Bash with each
  `mv` failing in turn: the previous bundle and symbols are restored, and a new bundle is never left
  without its symbols. Not run: Clippy and fmt (no Rust source changed).
- Production AUM data (18 files), toast `IconUri` and `Run` entries unchanged after tests and QA.

## For block E: UI tests in release

`rust/agent-monitor-ui/build.rs` enables Slint `with_debug_info` only for `PROFILE=debug` (set
explicitly, so `SLINT_EMIT_DEBUG_INFO` does not change it). Release builds therefore have no
element IDs or type names for the testing backend.

- `update_actions_have_equal_widths_and_fill_the_row` finds no button and fails its own guard.
- `assert_elements_inside_window` has no such guard, so its bounds checks pass without checking
  anything in release: `update_states_keep_every_element_inside_the_window` and
  `five_tab_pages_fit_a_vertical_window_without_scroll_or_clipping` (their other assertions still
  run). Found by reading the code, not by instrumenting a run.
- CI runs tests in the dev profile, where the lookups work.
- UI tests and production debug info are deliberately unchanged here.

## E0 against E3 at run time

`C:\project\aum-profile-exp\perf.ps1`, results `results\perf-e0-e3.json`. `--demo`, private
`APPDATA`, alerts off, 5 iterations, medians (E0 / E3):

| Metric | E0 | E3 |
|---|---:|---:|
| First start of a fresh EXE copy to tray window, ms | 632 | 537 |
| Repeat start to tray window, ms | 57 | 54 |
| Idle CPU over 20 s, ms | 0 | 0 |
| Working set, MiB | 23.54 | 22.59 |
| Private bytes, MiB | 4.34 | 4.37 |
| Flyout window visible, ms | 27 | 24 |
| Settings window visible, ms | 38 | 36 |

No regression seen. A first start is not a cold boot, and "visible" is not "first frame painted".

## To check on a Mac

- `build-app.sh` for `x86_64` and `arm64`: `dsymutil` and `strip` succeed, the UUID check passes,
  `codesign --verify` and `validate-app.sh` pass, `symbols/` holds two binaries and two dSYMs.
- Release build has no debuginfo, so expect a `dsymutil` "no debug symbols" warning and dSYMs with
  symbol names only (no file or line). Confirm with `atos` on one address.
- Bundle size, app and Claude bridge start, menu bar, notifications, update from the previous DMG.
- DMGs contain no symbols. Apple Silicon has no physical QA.

## To check in CI

- All required jobs; duration against the 60 minute timeout; memory on the `macos-15` arm64 runner
  (the Windows experiment peaked near 5.7 GiB, arm64 was not measured).
- Windows symbol artifact holds both PDBs; macOS symbol artifacts keep the dSYM directory layout.

## Open decisions

- Artifacts of a public repository can be downloaded by any signed-in GitHub user.
- File and line information would need `debug = "line-tables-only"`; not part of the approved
  profile.

## Still pending from v0.6.2

- The Windows automatic update notification was still awaited; do not update the installed AUM by
  hand before it appears.

## Next actions

- Check the Rust CI run of the push (it builds `build-app.sh` on both Macs). `macos-dmg.yml` and
  its symbol steps run only on a pull request to `main` or by hand.
- Mac checks listed above. No merge or release without the owner.
