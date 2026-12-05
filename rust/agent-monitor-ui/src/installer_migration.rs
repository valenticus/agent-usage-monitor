//! One-time, per-install migration of the v0.2.0 Inno Claude Bridge choice.
//! Only the matching unpackaged installation may consume the marker. Portable
//! and packaged instances deliberately ignore it.

use crate::packaged::PackageState;
use crate::settings::AppSettings;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marker {
    Pending { executable: PathBuf },
    Done { executable: PathBuf },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Ignore,
    PersistOptIn,
    MarkDone,
}

fn action_for(
    marker: &Marker,
    current_executable: &Path,
    package_state: PackageState,
    installed_exe: bool,
    current_choice: Option<bool>,
) -> Action {
    if package_state != PackageState::Unpackaged || !installed_exe {
        return Action::Ignore;
    }
    match marker {
        Marker::Pending { executable } if same_path(executable, current_executable) => {
            match current_choice {
                Some(_) => Action::MarkDone,
                None => Action::PersistOptIn,
            }
        }
        _ => Action::Ignore,
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

/// Consume an installer-created pending marker. Returns `true` when the marker
/// was completed. If settings persistence fails it remains Pending for retry.
pub fn consume_pending(settings: &mut AppSettings, settings_path: &Path) -> Result<bool, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let installed_exe = is_installer_managed_executable(&executable);
    if !installed_exe {
        // A Portable copy has independent legacy Run evidence. Never consult
        // the install-wide marker: an installed copy may own a terminal Done.
        return migrate_legacy_portable_run(settings, settings_path, &executable);
    }
    let Some(marker) = read_marker()? else {
        return Ok(false);
    };
    match action_for(
        &marker,
        &executable,
        crate::packaged::state(),
        installed_exe,
        settings.exe_claude_bridge_enabled,
    ) {
        Action::Ignore => Ok(false),
        Action::PersistOptIn => {
            persist_choice(settings, true, |updated| {
                crate::settings::save(settings_path, updated)
                    .map_err(|error| format!("could not persist migrated choice: {error}"))
            })?;
            mark_done()?;
            Ok(true)
        }
        Action::MarkDone => {
            mark_done()?;
            Ok(true)
        }
    }
}

fn migrate_legacy_portable_run(
    settings: &mut AppSettings,
    settings_path: &Path,
    executable: &Path,
) -> Result<bool, String> {
    if crate::packaged::state() != PackageState::Unpackaged
        || settings.exe_claude_bridge_enabled.is_some()
        || !crate::autostart::has_legacy_bridge_opt_in(executable)?
    {
        return Ok(false);
    }
    migrate_legacy_run_choice(
        settings,
        true,
        |updated| {
            crate::settings::save(settings_path, updated)
                .map_err(|error| format!("could not persist Portable bridge choice: {error}"))
        },
        || crate::autostart::remove_legacy_bridge_flag(executable),
    )
}

fn migrate_legacy_run_choice(
    settings: &mut AppSettings,
    positive_evidence: bool,
    persist: impl FnOnce(&AppSettings) -> Result<(), String>,
    remove_legacy_flag: impl FnOnce() -> Result<(), String>,
) -> Result<bool, String> {
    if !positive_evidence || settings.exe_claude_bridge_enabled.is_some() {
        return Ok(false);
    }
    persist_choice(settings, true, persist)?;
    remove_legacy_flag()
        .map_err(|error| format!("bridge choice saved; legacy flag remains: {error}"))?;
    Ok(true)
}

fn is_installer_managed_executable(executable: &Path) -> bool {
    executable
        .parent()
        .is_some_and(|directory| directory.join("unins000.exe").is_file())
}

fn persist_choice(
    settings: &mut AppSettings,
    enabled: bool,
    save: impl FnOnce(&AppSettings) -> Result<(), String>,
) -> Result<(), String> {
    let previous = settings.exe_claude_bridge_enabled;
    settings.exe_claude_bridge_enabled = Some(enabled);
    if let Err(error) = save(settings) {
        settings.exe_claude_bridge_enabled = previous;
        return Err(error);
    }
    Ok(())
}

#[cfg(not(windows))]
fn read_marker() -> Result<Option<Marker>, String> {
    Ok(None)
}

#[cfg(not(windows))]
fn mark_done() -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
const KEY: &str = r"Software\Valenticus\AgentUsageMonitor\InstallerMigration";

#[cfg(windows)]
fn read_marker() -> Result<Option<Marker>, String> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, RegCloseKey, RegOpenKeyExW,
    };
    let mut key = std::ptr::null_mut();
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(KEY).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if result == 2 {
        return Ok(None);
    }
    if result != 0 {
        return Err(format!("could not open migration marker ({result})"));
    }
    let state = query_string(key, "State");
    let executable = query_string(key, "InstallExe");
    let bridge = query_string(key, "BridgeOptIn");
    unsafe { RegCloseKey(key) };
    let state_value = state?;
    let executable_value = executable?;
    let bridge_value = if state_value.as_deref() == Some("Pending") {
        bridge?
    } else {
        None
    };
    let (Some(state), Some(executable)) = (state_value, executable_value) else {
        return Ok(None);
    };
    let executable = PathBuf::from(executable);
    match state.as_str() {
        "Pending" => match bridge_value {
            Some(value) if value == "1" => Ok(Some(Marker::Pending { executable })),
            _ => Ok(None),
        },
        "Done" => Ok(Some(Marker::Done { executable })),
        _ => Ok(None),
    }
}

#[cfg(windows)]
fn mark_done() -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegSetValueExW,
    };
    let mut key = std::ptr::null_mut();
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(KEY).as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if result != 0 {
        return Err(format!(
            "could not open migration marker for update ({result})"
        ));
    }
    let mut state: Vec<u16> = "Done".encode_utf16().chain(Some(0)).collect();
    let result = unsafe {
        RegSetValueExW(
            key,
            wide("State").as_ptr(),
            0,
            REG_SZ,
            state.as_mut_ptr().cast(),
            (state.len() * 2) as u32,
        )
    };
    unsafe { RegCloseKey(key) };
    if result == 0 {
        Ok(())
    } else {
        Err(format!("could not mark migration complete ({result})"))
    }
}

#[cfg(windows)]
fn query_string(
    key: windows_sys::Win32::System::Registry::HKEY,
    name: &str,
) -> Result<Option<String>, String> {
    use windows_sys::Win32::System::Registry::{REG_SZ, RegQueryValueExW};
    let mut kind = 0;
    let mut bytes = 0u32;
    let value_name = wide(name);
    let mut result = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if result == 2 {
        return Ok(None);
    }
    if result != 0 || kind != REG_SZ || bytes < 2 || bytes % 2 != 0 {
        return Err(format!("invalid migration marker value {name} ({result})"));
    }
    let mut value = vec![0u16; (bytes / 2) as usize];
    result = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != 0 || kind != REG_SZ {
        return Err(format!(
            "could not read migration marker value {name} ({result})"
        ));
    }
    let len = value
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(value.len());
    Ok(Some(String::from_utf16_lossy(&value[..len])))
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALLER_SCRIPT: &str = include_str!("../../../packaging/windows/AgentUsageMonitor.iss");

    fn source_between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
        let start = source.find(start).expect("start marker");
        let tail = &source[start..];
        let end = tail.find(end).expect("end marker");
        &tail[..end]
    }

    #[test]
    fn migration_is_off_by_default_and_applies_only_matching_pending_evidence() {
        let exe = Path::new(
            r"C:\Users\u\AppData\Local\Programs\AgentUsageMonitor\agent-usage-monitor.exe",
        );
        let marker = Marker::Pending {
            executable: exe.to_path_buf(),
        };
        assert_eq!(
            action_for(&marker, exe, PackageState::Unpackaged, true, None),
            Action::PersistOptIn
        );
        assert_eq!(
            action_for(&marker, exe, PackageState::Unpackaged, true, Some(false)),
            Action::MarkDone
        );
        assert_eq!(
            action_for(
                &marker,
                Path::new(r"D:\Portable\agent-usage-monitor.exe"),
                PackageState::Unpackaged,
                true,
                None
            ),
            Action::Ignore
        );
        assert_eq!(
            action_for(&marker, exe, PackageState::Packaged, true, None),
            Action::Ignore
        );
        assert_eq!(
            action_for(&marker, exe, PackageState::Unpackaged, false, None),
            Action::Ignore
        );
    }

    #[test]
    fn done_marker_never_reapplies_old_evidence() {
        let exe = Path::new(r"C:\AUM\agent-usage-monitor.exe");
        let marker = Marker::Done {
            executable: exe.to_path_buf(),
        };
        assert_eq!(
            action_for(&marker, exe, PackageState::Unpackaged, true, None),
            Action::Ignore
        );
    }

    #[test]
    fn portable_copy_never_consumes_an_installers_marker_even_at_matching_path() {
        let exe = Path::new(r"C:\AUM\agent-usage-monitor.exe");
        let marker = Marker::Pending {
            executable: exe.to_path_buf(),
        };
        assert_eq!(
            action_for(&marker, exe, PackageState::Unpackaged, false, None),
            Action::Ignore
        );
    }

    #[test]
    fn failed_settings_write_keeps_choice_unset_for_retry() {
        let mut settings = AppSettings::default();
        let result = persist_choice(&mut settings, true, |_| Err("read-only".into()));
        assert_eq!(result, Err("read-only".into()));
        assert_eq!(settings.exe_claude_bridge_enabled, None);
    }

    #[test]
    fn portable_run_migration_saves_before_removing_flag() {
        let mut settings = AppSettings::default();
        let persisted = std::cell::Cell::new(false);
        let mut removed = false;
        let result = migrate_legacy_run_choice(
            &mut settings,
            true,
            |updated| {
                assert_eq!(updated.exe_claude_bridge_enabled, Some(true));
                persisted.set(true);
                Ok(())
            },
            || {
                assert!(persisted.get());
                removed = true;
                Ok(())
            },
        );
        assert_eq!(result, Ok(true));
        assert_eq!(settings.exe_claude_bridge_enabled, Some(true));
        assert!(removed);
    }

    #[test]
    fn portable_run_migration_failure_preserves_legacy_flag_and_choice() {
        let mut settings = AppSettings::default();
        let mut removed = false;
        let result = migrate_legacy_run_choice(
            &mut settings,
            true,
            |_| Err("settings write failed".into()),
            || {
                removed = true;
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(settings.exe_claude_bridge_enabled, None);
        assert!(!removed);
    }

    #[test]
    fn portable_run_migration_does_not_infer_off_or_override_explicit_choice() {
        let mut default_settings = AppSettings::default();
        assert_eq!(
            migrate_legacy_run_choice(&mut default_settings, false, |_| Ok(()), || Ok(())),
            Ok(false)
        );
        assert_eq!(default_settings.exe_claude_bridge_enabled, None);

        let mut opted_out = AppSettings {
            exe_claude_bridge_enabled: Some(false),
            ..Default::default()
        };
        let mut persisted = false;
        assert_eq!(
            migrate_legacy_run_choice(
                &mut opted_out,
                true,
                |_| {
                    persisted = true;
                    Ok(())
                },
                || Ok(())
            ),
            Ok(false)
        );
        assert!(!persisted);
        assert_eq!(opted_out.exe_claude_bridge_enabled, Some(false));
    }

    #[test]
    fn portable_migration_is_independent_of_an_installed_copies_done_marker() {
        let source = include_str!("installer_migration.rs");
        let consume = source_between(
            source,
            "pub fn consume_pending",
            "fn migrate_legacy_portable_run",
        );
        let portable_branch = consume.find("if !installed_exe").expect("Portable branch");
        let marker_read = consume.find("read_marker()").expect("marker lookup");
        assert!(portable_branch < marker_read);
        assert!(
            consume[portable_branch..marker_read]
                .contains("migrate_legacy_portable_run(settings, settings_path, &executable)")
        );

        let portable = source_between(
            source,
            "fn migrate_legacy_portable_run",
            "fn migrate_legacy_run_choice",
        );
        assert!(portable.contains("PackageState::Unpackaged"));
        assert!(portable.contains("settings.exe_claude_bridge_enabled.is_some()"));
        assert!(portable.contains("has_legacy_bridge_opt_in(executable)"));
        assert!(portable.contains("remove_legacy_bridge_flag(executable)"));
    }

    #[test]
    fn portable_run_flag_removal_failure_keeps_successfully_saved_opt_in() {
        let mut settings = AppSettings::default();
        let result = migrate_legacy_run_choice(
            &mut settings,
            true,
            |_| Ok(()),
            || Err("Run value could not be updated".into()),
        );
        assert!(result.is_err());
        assert_eq!(settings.exe_claude_bridge_enabled, Some(true));
    }

    #[test]
    fn installer_checks_selected_directory_only_after_initialize_setup() {
        let initialize = source_between(
            INSTALLER_SCRIPT,
            "function InitializeSetup()",
            "function IsPre030RunOptIn",
        );
        assert!(!initialize.contains("ExpandConstant('{app}"));
        let prepare = source_between(
            INSTALLER_SCRIPT,
            "function PrepareToInstall",
            "function InitializeUninstall",
        );
        assert!(prepare.contains("ExpandConstant('{app}\\{#AppExe}')"));
        assert!(prepare.contains("SamePath(PreviousInstallPath"));
        assert!(prepare.contains("FileExists(AppExePath)"));
        assert!(prepare.contains("WriteMigrationMarker"));
        assert!(prepare.contains("MigrationPersistenceFailed"));
    }

    #[test]
    fn empty_selected_tasks_do_not_suppress_positive_shortcut_or_run_evidence() {
        let detect = source_between(
            INSTALLER_SCRIPT,
            "procedure DetectLegacyBridgeChoice",
            "function InitializeSetup()",
        );
        let task_check = source_between(
            detect,
            "if RegQueryStringValue(HKCU, '{#UninstallKey}'",
            "if ShortcutEvidence",
        );
        assert!(task_check.contains("ContainsLegacyTask(Tasks)"));
        assert!(!task_check.contains("exit;"));
        assert!(detect.contains("ShortcutEvidence("));
        assert!(detect.contains("RunCommandEvidence("));
        assert!(detect.contains("LegacyEvidenceCaptured := True"));
    }

    #[test]
    fn installer_marker_write_preserves_existing_state_and_only_writes_pending_for_evidence() {
        let writer = source_between(
            INSTALLER_SCRIPT,
            "function WriteMigrationMarker",
            "procedure RefreshOwnedStartMenuShortcut",
        );
        assert!(writer.contains("if RegKeyExists(HKCU, '{#MigrationKey}') then begin"));
        assert!(writer.contains("{ Preserve every existing marker"));
        assert!(
            writer.contains("if not (LegacyEvidenceCaptured and LegacyBridgeEnabled) then begin")
        );
        assert!(writer.contains("State := 'Pending';"));
        assert!(!writer.contains("State := 'Done';"));
        assert!(writer.contains("RegWriteStringValue(HKCU, '{#MigrationKey}', 'State', State)"));
    }

    #[test]
    fn installer_refresh_requires_owned_shortcut_and_replaces_helper_first() {
        let shortcut = source_between(
            INSTALLER_SCRIPT,
            "function ShortcutEvidence",
            "function RunCommandEvidence",
        );
        assert!(shortcut.contains("Link.TargetPath"));
        assert!(shortcut.contains("Link.WorkingDirectory"));
        assert!(shortcut.contains("System.AppUserModel.ID"));
        assert!(shortcut.contains("--enable-claude-bridge"));
        let files = source_between(INSTALLER_SCRIPT, "[Files]", "[Icons]");
        assert!(files.find("{#BridgeExe}").unwrap() < files.find("{#AppExe}").unwrap());
        assert!(!files.contains("restartreplace"));
    }

    #[test]
    fn portable_opt_in_requires_an_exact_run_target_and_same_install_directory() {
        let detect = source_between(
            INSTALLER_SCRIPT,
            "function IsPre030RunOptIn",
            "function ShouldCreateStartMenuShortcut",
        );
        assert!(detect.contains("CompareText(Args, '--enable-claude-bridge') <> 0"));
        assert!(detect.contains("FileExists(ExePath)"));
        let prepare = source_between(
            INSTALLER_SCRIPT,
            "function PrepareToInstall",
            "function InitializeUninstall",
        );
        assert!(prepare.contains("SamePath(LegacyPortablePath, AppExePath)"));
        assert!(prepare.contains("LegacyRunOwned := True"));
        let run_update = source_between(
            INSTALLER_SCRIPT,
            "procedure RemoveMigratedRunFlag",
            "function TryReserveAumMutex",
        );
        assert!(run_update.contains("LegacyRunOwned and MigrationMarkerReady"));
        assert!(run_update.contains("RegWriteStringValue(HKCU"));
    }

    #[test]
    fn silent_installer_fails_at_prepare_before_any_files_are_replaced() {
        let prepare = source_between(
            INSTALLER_SCRIPT,
            "function PrepareToInstall",
            "function InitializeUninstall",
        );
        assert!(prepare.contains("WaitForAumReservation(not WizardSilent"));
        assert!(INSTALLER_SCRIPT.contains("CloseApplications=no"));
        assert!(INSTALLER_SCRIPT.contains("SetupMutex={#InstallerMutexName}"));
        let post_install = source_between(
            INSTALLER_SCRIPT,
            "procedure CurStepChanged",
            "procedure CurUninstallStepChanged",
        );
        assert!(!post_install.contains("WriteMigrationMarker"));
    }

    #[test]
    fn no_evidence_done_marker_is_written_only_after_successful_setup() {
        let prepare = source_between(
            INSTALLER_SCRIPT,
            "function PrepareToInstall",
            "function InitializeUninstall",
        );
        assert!(!prepare.contains("State := 'Done'"));
        assert!(prepare.contains("WriteMigrationMarker"));
        let post_install = source_between(
            INSTALLER_SCRIPT,
            "procedure CurStepChanged",
            "procedure CurUninstallStepChanged",
        );
        assert!(post_install.contains("WriteCompletedMigrationMarker"));
        assert!(INSTALLER_SCRIPT.contains("function WriteCompletedMigrationMarker"));
    }

    #[test]
    fn installer_uses_checked_normal_wizard_transition_after_license_acceptance() {
        const PHASE_B_DOC: &str = include_str!("../../../docs/smart-installer-phase-b.md");
        let setup = source_between(INSTALLER_SCRIPT, "[Setup]", "[Languages]");
        assert!(setup.contains("DisableWelcomePage=yes"));
        assert!(setup.contains("DisableReadyPage=yes"));
        // A successful interactive install closes Setup without a Done click;
        // Inno still shows its native Finished page when a restart is needed.
        assert!(setup.contains("DisableFinishedPage=yes"));
        assert!(setup.contains("ShowLanguageDialog=yes"));
        assert!(setup.contains("WizardSizePercent=125"));
        assert!(setup.contains("WizardSmallImageFile=\n"));
        assert!(!setup.contains("aum.png"));
        assert!(setup.contains("WizardStyle=modern dynamic windows11 hidebevels"));
        assert!(setup.contains("DisableDirPage=yes"));
        assert!(setup.contains("UsePreviousAppDir=yes"));
        assert!(INSTALLER_SCRIPT.contains("LicenseFile={#StageDir}\\LICENSE"));
        let files = source_between(INSTALLER_SCRIPT, "[Files]", "[Icons]");
        assert!(files.contains("Source: \"{#StageDir}\\aum.ico\"; Flags: dontcopy"));

        let compact_page = source_between(
            INSTALLER_SCRIPT,
            "function IsCompactPage",
            "procedure CaptureLayoutMetrics",
        );
        assert!(compact_page.contains("PageID = wpInstalling"));
        assert!(compact_page.contains("not PrepareFailurePending"));
        assert!(compact_page.contains("not WizardForm.PreparingYesRadio.Visible"));
        assert!(!compact_page.contains("wpLicense"));
        assert!(!compact_page.contains("wpFinished"));
        let layout = source_between(
            INSTALLER_SCRIPT,
            "procedure LayoutLicensePage",
            "procedure StopAutoAdvanceTimer",
        );
        assert!(layout.contains("WizardForm.LicenseMemo.SetBounds"));
        assert!(layout.contains("WizardForm.LicenseAcceptedRadio.Visible := False"));
        assert!(layout.contains("WizardForm.ProgressGauge.SetBounds"));
        assert!(layout.contains("WizardForm.StatusLabel.SetBounds"));
        assert!(layout.contains("WizardForm.Width := WizardDefaultWidth"));
        assert!(layout.contains("WizardForm.ClientWidth := ScaleX(CompactClientWidth)"));
        assert!(INSTALLER_SCRIPT.contains("InitializeBitmapImageFromIcon(BrandIcon"));
        assert!(INSTALLER_SCRIPT.contains("WizardForm.CancelButton.Visible := True"));
        assert!(!INSTALLER_SCRIPT.contains("\n[Run]\n"));
        assert!(PHASE_B_DOC.contains("`/DIR`"));
        assert!(PHASE_B_DOC.contains("UsePreviousAppDir=yes"));
        assert!(PHASE_B_DOC.contains("after acceptance"));

        let transition = source_between(
            INSTALLER_SCRIPT,
            "procedure AdvanceWizard",
            "procedure RetryPreparationClick",
        );
        assert!(transition.contains("if not MayAutoAdvance(CurrentWizardPageID) then exit"));
        assert!(transition.contains("WizardForm.NextButton.Visible := True"));
        assert!(transition.contains("WizardForm.NextButton.CanFocus"));
        assert!(transition.contains("SendMessageW(WizardForm.NextButton.Handle, BM_CLICK"));
        assert!(transition.contains("CurrentWizardPageID = PreviousPageID"));
        assert!(transition.contains("StopAutoAdvanceTimer"));
        assert!(!transition.contains("PostMessageW"));

        // Acceptance is a single explicit user action, never automatic.
        let accept = source_between(
            INSTALLER_SCRIPT,
            "procedure AcceptLicenseClick",
            "procedure RetryPreparationClick",
        );
        assert!(accept.contains("CurrentWizardPageID <> wpLicense"));
        assert!(accept.contains("WizardForm.LicenseAcceptedRadio.Checked := True"));
        assert_eq!(
            INSTALLER_SCRIPT
                .matches("LicenseAcceptedRadio.Checked := True")
                .count(),
            1
        );
        assert!(INSTALLER_SCRIPT.contains("AcceptButton.OnClick := @AcceptLicenseClick"));
        assert!(!INSTALLER_SCRIPT.contains("AcceptButton.Default := True"));
        for language in ["ukrainian", "english", "polish", "russian"] {
            assert!(INSTALLER_SCRIPT.contains(&format!("{language}.AcceptAndInstall=")));
            assert!(INSTALLER_SCRIPT.contains(&format!("{language}.InstallComplete=")));
        }

        for language in ["ukrainian", "english", "polish", "russian"] {
            assert!(INSTALLER_SCRIPT.contains(&format!("{language}.RetryPreparation=")));
            assert!(INSTALLER_SCRIPT.contains(&format!("{language}.RetryBackFallback=")));
            assert!(INSTALLER_SCRIPT.contains(&format!("{language}.AutoStartUnavailable=")));
        }

        let scheduler = source_between(
            INSTALLER_SCRIPT,
            "procedure StartAutoAdvanceTimer",
            "procedure InitializeWizard",
        );
        assert!(scheduler.contains("SetTimer(0, 0, 150"));
        assert!(scheduler.contains("if WizardSilent or not MayAutoAdvance(CurPageID) then exit"));
    }

    /// Native QA: the license opened scrolled to the end (Inno 6.7.3's
    /// styled recolour selects all text), hiding "MIT License".
    #[test]
    fn license_view_starts_at_top_with_aum_accessible_label() {
        let reset = source_between(
            INSTALLER_SCRIPT,
            "procedure ResetLicenseViewToTop",
            "function InstallingContentHeight",
        );
        assert!(reset.contains("SendMessageW(WizardForm.LicenseMemo.Handle, EM_SETSEL, 0, 0)"));
        assert!(
            reset.contains("SendMessageW(WizardForm.LicenseMemo.Handle, WM_VSCROLL, SB_TOP, 0)")
        );
        // No delays or timers: a direct native reset only.
        assert!(!reset.contains("Sleep") && !reset.contains("SetTimer"));
        assert!(INSTALLER_SCRIPT.contains("EM_SETSEL = $00B1;"));
        assert!(INSTALLER_SCRIPT.contains("WM_VSCROLL = $0115;"));
        assert!(INSTALLER_SCRIPT.contains("SB_TOP = 6;"));

        // The reset runs on the license page after layout and focus.
        let page_change = source_between(
            INSTALLER_SCRIPT,
            "procedure CurPageChanged(CurPageID: Integer)",
            "procedure DeinitializeSetup",
        );
        let layout = page_change
            .find("ApplyWizardLayout(CurPageID);\n\n  RetryButton")
            .unwrap();
        let focus = page_change
            .find("WizardForm.ActiveControl := WizardForm.LicenseMemo;")
            .unwrap();
        let reset_call = page_change.find("ResetLicenseViewToTop;").unwrap();
        assert!(layout < focus && focus < reset_call);
        assert!(page_change[reset_call..].contains("StartAutoAdvanceTimer(CurPageID)"));
        // One call site (the other match is the procedure declaration).
        assert_eq!(
            INSTALLER_SCRIPT.matches("ResetLicenseViewToTop;").count(),
            2
        );
        assert_eq!(
            INSTALLER_SCRIPT
                .matches("procedure ResetLicenseViewToTop;")
                .count(),
            1
        );

        // The license text itself is never altered by the script.
        assert!(!INSTALLER_SCRIPT.contains("LicenseMemo.Text :="));
        assert!(!INSTALLER_SCRIPT.contains("LicenseMemo.Lines"));
        assert!(!INSTALLER_SCRIPT.contains("LicenseMemo.RTFText"));

        // The hidden label remains the viewer's accessible name, with AUM's
        // instruction in all four languages for both builds.
        assert!(
            INSTALLER_SCRIPT.contains(
                "WizardForm.LicenseLabel1.Caption := CustomMessage('LicenseViewerLabel');"
            )
        );
        for language in ["ukrainian", "english", "polish", "russian"] {
            let lines: Vec<_> = INSTALLER_SCRIPT
                .lines()
                .filter(|line| line.starts_with(&format!("{language}.LicenseViewerLabel=")))
                .collect();
            assert_eq!(lines.len(), 1, "{language}: one production message");
            assert!(lines.iter().all(|line| line.contains("MIT")));
        }
    }

    /// The language list is always offered interactively, preselecting the
    /// Windows UI language (not a previous install's) with English fallback.
    #[test]
    fn language_dialog_always_shown_with_windows_default_and_english_fallback() {
        let setup = source_between(INSTALLER_SCRIPT, "[Setup]", "[Languages]");
        assert!(setup.contains("\nShowLanguageDialog=yes\n"));
        assert!(setup.contains("\nUsePreviousLanguage=no\n"));
        assert!(!setup.contains("LanguageDetectionMethod="));
        let languages = source_between(INSTALLER_SCRIPT, "[Languages]", "[CustomMessages]");
        let names: Vec<_> = languages
            .lines()
            .filter_map(|line| line.strip_prefix("Name: \""))
            .map(|rest| rest.split('"').next().unwrap())
            .collect();
        assert_eq!(names, ["english", "ukrainian", "polish", "russian"]);
    }

    /// Regression for the native QA dead end: with Next hidden, Inno does
    /// not skip the disabled Welcome page by itself, so the timer must.
    #[test]
    fn hidden_welcome_advances_but_license_needs_explicit_acceptance() {
        let gate = source_between(
            INSTALLER_SCRIPT,
            "function MayAutoAdvance",
            "procedure ShowManualInstallFallback",
        );
        // No-automation pages are exactly Inno-driven ones; Welcome is not
        // among them, so Welcome -> License always proceeds.
        assert!(
            gate.contains("if PageID in [wpPreparing, wpInstalling, wpInfoAfter, wpFinished] then")
        );
        assert!(!gate.contains("wpWelcome"));
        // The license may advance only on recorded acceptance.
        assert!(gate.contains(
            "else if PageID = wpLicense then\n    Result := WizardForm.LicenseAcceptedRadio.Checked"
        ));
        assert!(gate.contains("else\n    Result := True;"));

        // Every automatic and programmatic Next path uses that gate.
        let timer = source_between(
            INSTALLER_SCRIPT,
            "procedure AutoAdvanceTimerProc",
            "procedure AcceptLicenseClick",
        );
        assert!(timer.contains("not MayAutoAdvance(AutoAdvancePageID) then exit"));
        assert!(timer.contains("AutoAdvancePageID <> CurrentWizardPageID"));
        assert!(!timer.contains("LicenseAcceptedRadio.Checked :="));
        let advance = source_between(
            INSTALLER_SCRIPT,
            "procedure AdvanceWizard",
            "procedure AutoAdvanceTimerProc",
        );
        assert!(advance.starts_with(
            "procedure AdvanceWizard;\nvar\n  PreviousPageID: Integer;\nbegin\n  if not MayAutoAdvance(CurrentWizardPageID) then exit;"
        ));
        assert_eq!(
            INSTALLER_SCRIPT
                .matches("SendMessageW(WizardForm.NextButton.Handle, BM_CLICK")
                .count(),
            1,
            "the gated AdvanceWizard is the only Next click"
        );

        // No automatic acceptance: the only write is the explicit click, and
        // the radios stay hidden so no keyboard path reaches them.
        let accept = source_between(
            INSTALLER_SCRIPT,
            "procedure AcceptLicenseClick",
            "procedure RetryPreparationClick",
        );
        let checked = accept
            .find("WizardForm.LicenseAcceptedRadio.Checked := True")
            .expect("explicit acceptance");
        // Explicit acceptance -> installation via the gated Next path.
        let advance_call = accept
            .find("AdvanceWizard;")
            .expect("advance after acceptance");
        assert!(checked < advance_call);
        assert!(INSTALLER_SCRIPT.contains("WizardForm.LicenseAcceptedRadio.Visible := False"));
        assert!(INSTALLER_SCRIPT.contains("WizardForm.LicenseNotAcceptedRadio.Visible := False"));

        // No hidden-page dead ends: every interactive page that hides Next
        // either starts the gated timer or shows AcceptButton (license);
        // Inno owns Preparing/Installing/Finished navigation.
        let page_change = source_between(
            INSTALLER_SCRIPT,
            "procedure CurPageChanged(CurPageID: Integer)",
            "procedure DeinitializeSetup",
        );
        let hide_next = page_change
            .rfind("WizardForm.NextButton.Visible := False;")
            .expect("generic Next hide");
        let tail = &page_change[hide_next..];
        assert!(tail.contains("AcceptButton.Visible := True"));
        assert!(tail.contains("StartAutoAdvanceTimer(CurPageID)"));
        let welcome_layout = source_between(
            INSTALLER_SCRIPT,
            "procedure ApplyWizardLayout",
            "procedure StopAutoAdvanceTimer",
        );
        assert!(
            welcome_layout.contains("if (PageID = wpWelcome) or (PageID = wpFinished) then begin")
        );
    }

    #[test]
    fn prepare_failure_exposes_retry_and_reenters_normal_page_flow() {
        let retry = source_between(
            INSTALLER_SCRIPT,
            "procedure RetryPreparationClick",
            "procedure InitializeWizard",
        );
        assert!(retry.contains("if not PrepareFailurePending then exit"));
        assert!(retry.contains("WizardForm.BackButton.Visible := True"));
        assert!(retry.contains("WizardForm.BackButton.CanFocus"));
        assert!(retry.contains("SendMessageW(WizardForm.BackButton.Handle, BM_CLICK"));
        assert!(retry.contains("CurrentWizardPageID = PreviousPageID"));
        assert!(retry.contains("CustomMessage('RetryBackFallback')"));
        assert!(!retry.contains("PrepareToInstall("));

        let preparation = source_between(
            INSTALLER_SCRIPT,
            "function FailPreparation",
            "function InitializeUninstall",
        );
        assert!(preparation.contains("PrepareFailurePending := True"));
        assert!(!preparation.contains("RetryButton.Enabled := True"));
        assert!(!preparation.contains("RetryButton.Visible := True"));
        assert!(preparation.contains("FailPreparation(CustomMessage('InstallPathMismatch'))"));
        assert!(preparation.contains("FailPreparation(CustomMessage('InstallPathOccupied'))"));
        assert!(preparation.contains("FailPreparation(ErrorText)"));
        assert!(
            preparation.contains("FailPreparation(CustomMessage('MigrationPersistenceFailed'))")
        );
        assert!(preparation.contains("FileExists(AppExePath)"));
        assert!(preparation.contains("SamePath(PreviousInstallPath, ExpandConstant('{app}')"));
    }

    #[test]
    fn destination_errors_explain_cancel_and_dir_restart_in_every_language() {
        for language in ["ukrainian", "english", "polish", "russian"] {
            for key in ["InstallPathMismatch", "InstallPathOccupied"] {
                let line = INSTALLER_SCRIPT
                    .lines()
                    .find(|line| line.starts_with(&format!("{language}.{key}=")))
                    .expect("localized destination error");
                assert!(line.contains("/DIR"), "{language}.{key}: {line}");
                assert!(
                    line.to_lowercase().contains("setup")
                        || line.contains("Setup")
                        || line.contains("instal")
                        || line.contains("установ")
                        || line.contains("інстал"),
                    "{language}.{key}: {line}"
                );
            }
        }
    }

    #[test]
    fn readme_is_installed_without_auto_open_and_setup_requires_inno_673() {
        let readme = INSTALLER_SCRIPT
            .lines()
            .find(|line| line.contains("README.md"))
            .expect("README staging entry");
        assert!(readme.contains("DestDir: \"{app}\""));
        assert!(readme.contains("Flags: ignoreversion"));
        assert!(!readme.contains("isreadme"));
        assert!(INSTALLER_SCRIPT.contains("#if Ver < EncodeVer(6, 7, 3)"));
        assert!(
            INSTALLER_SCRIPT.contains("#error This installer requires Inno Setup 6.7.3 or newer.")
        );
    }

    #[test]
    fn install_launch_uses_original_user_context() {
        let completion = source_between(
            INSTALLER_SCRIPT,
            "procedure CurStepChanged",
            "procedure CurUninstallStepChanged",
        );
        assert!(completion.contains("ExecAsOriginalUser("));
        assert!(!completion.contains("if not Exec("));
    }

    #[test]
    fn installer_launches_once_only_after_successful_interactive_completion() {
        let completion = source_between(
            INSTALLER_SCRIPT,
            "procedure CurStepChanged",
            "procedure CurUninstallStepChanged",
        );
        assert!(completion.contains("CurStep <> ssDone"));
        assert!(completion.contains("WizardSilent"));
        assert!(completion.contains("InstallLaunchAttempted"));
        assert!(completion.contains("InstallCompleted"));
        assert!(completion.contains("InstallCompleted := True"));
        assert!(completion.contains("LaunchFailed"));
        assert!(!INSTALLER_SCRIPT.contains("\n[Run]\n"));
        assert!(completion.contains(
            "CurStep <> ssDone) or not InstallCompleted or WizardSilent or InstallLaunchAttempted"
        ));
    }

    #[test]
    fn restart_required_preflight_keeps_inno_controls_and_cannot_launch() {
        let page_change = source_between(
            INSTALLER_SCRIPT,
            "procedure CurPageChanged(CurPageID: Integer)",
            "procedure DeinitializeSetup",
        );
        let preparing_start = page_change
            .find("if CurPageID = wpPreparing then begin")
            .expect("Preparing page handled explicitly");
        let retry_reset = page_change
            .find("RetryButton.Visible := False;")
            .expect("generic Retry reset exists");
        assert!(preparing_start < retry_reset);
        let preparing = &page_change[preparing_start..retry_reset];
        assert!(preparing.contains("PrepareFailurePending and not WizardSilent"));
        assert!(preparing.contains("WizardForm.NextButton.Visible := False"));
        assert!(preparing.contains("RetryButton.Enabled := True"));
        assert!(preparing.contains("RetryButton.Visible := True"));
        assert!(!preparing.contains("CancelButton.Visible := False"));
        assert!(page_change.contains("if CurPageID = wpFinished then\n    exit"));

        let failure = source_between(
            INSTALLER_SCRIPT,
            "function FailPreparation",
            "function PrepareToInstall",
        );
        assert!(failure.contains("PrepareFailurePending := True"));
        assert!(!failure.contains("RetryButton.Visible := True"));
        let completion = source_between(
            INSTALLER_SCRIPT,
            "procedure CurStepChanged",
            "procedure CurUninstallStepChanged",
        );
        let post_install = completion.find("InstallCompleted := True").unwrap();
        let launch_guard = completion
            .find("not InstallCompleted")
            .expect("launch is gated by completed install");
        assert!(post_install < launch_guard);
        assert!(completion.contains("if CurStep = ssPostInstall then begin"));
    }

    #[test]
    fn preparation_failure_flag_clears_only_after_leaving_preparing() {
        let page_change = source_between(
            INSTALLER_SCRIPT,
            "procedure CurPageChanged(CurPageID: Integer)",
            "procedure DeinitializeSetup",
        );
        let preparing_branch = page_change
            .find("if CurPageID = wpPreparing then begin")
            .expect("Preparing state handled first");
        let preparing_exit = page_change[preparing_branch..]
            .find("    exit;\n  end;")
            .map(|offset| preparing_branch + offset)
            .expect("Preparing failure handling returns without clearing the flag");
        let stale_flag_clear = page_change
            .find("if CurrentWizardPageID = wpPreparing then\n    PrepareFailurePending := False;")
            .expect("leaving Preparing clears stale failure state");
        assert!(preparing_branch < preparing_exit);
        assert!(preparing_exit < stale_flag_clear);
        assert!(page_change[stale_flag_clear..].contains("CurrentWizardPageID := CurPageID;"));

        let preparation = source_between(
            INSTALLER_SCRIPT,
            "function PrepareToInstall",
            "function InitializeUninstall",
        );
        assert!(preparation.starts_with("function PrepareToInstall"));
        assert!(
            preparation.find("PrepareFailurePending := False;").unwrap()
                < preparation.find("FailPreparation(").unwrap()
        );
    }

    #[test]
    fn compact_uninstaller_keeps_native_progress_and_data_consent() {
        let form = source_between(
            INSTALLER_SCRIPT,
            "procedure InitializeUninstallProgressForm",
            "function WriteCompletedMigrationMarker",
        );
        // Silent uninstall shows no form; interactive uses the brand row and
        // Inno's own status text and real progress bar.
        assert!(form.contains("if UninstallSilent then exit;"));
        assert!(form.contains("Form.MainPanel.Visible := False"));
        assert!(form.contains("ExpandConstant('{app}\\aum.ico')"));
        assert!(form.contains("Form.StatusLabel.SetBounds"));
        assert!(form.contains("Form.ProgressBar.SetBounds"));
        assert!(!form.contains("CancelButton.Visible := False"));
        // It never deletes, waits on mutexes or touches registry itself.
        for forbidden in [
            "DeleteFile",
            "RemoveDir",
            "RegDelete",
            "RegWrite",
            "Mutex",
            "MsgBox",
        ] {
            assert!(!form.contains(forbidden), "{forbidden}");
        }
        let files = source_between(INSTALLER_SCRIPT, "[Files]", "[Icons]");
        assert!(files.contains(
            "Source: \"{#StageDir}\\aum.ico\"; DestDir: \"{app}\"; Flags: ignoreversion"
        ));

        // Data stays by default: the prompt is interactive-only and defaults to No.
        let data = source_between(
            INSTALLER_SCRIPT,
            "procedure CurUninstallStepChanged",
            "\nend;\n",
        );
        assert!(data.contains("if UninstallSilent then"));
        assert!(data.contains("MB_YESNO or MB_DEFBUTTON2"));
        assert!(INSTALLER_SCRIPT.contains("WaitForAumReservation(not UninstallSilent, True"));
    }

    #[test]
    fn uninstall_data_prompt_shows_the_expanded_data_path() {
        // CustomMessages are not constant-expanded by Inno, so a literal
        // {userappdata} would reach the dialog. The path comes in as %1.
        let messages: Vec<&str> = INSTALLER_SCRIPT
            .lines()
            .filter(|line| line.contains(".RemoveSettings="))
            .collect();
        assert_eq!(messages.len(), 4, "one production message per language");
        for line in &messages {
            assert!(!line.contains('{'), "unexpanded constant: {line}");
        }
        for language in ["ukrainian", "english", "polish", "russian"] {
            let prefix = format!("{language}.RemoveSettings=");
            assert!(
                messages.iter().any(|line| line.starts_with(&prefix)),
                "{language} prompt"
            );
        }
        let data = source_between(
            INSTALLER_SCRIPT,
            "procedure CurUninstallStepChanged",
            "\nend;\n",
        );
        assert!(data.contains("DataDir := ExpandConstant('{#AppDataDirectory}');"));
        assert!(data.contains(
            "MsgBox(FmtMessage(CustomMessage('RemoveSettings'), [DataDir]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2)"
        ));
    }

    #[test]
    fn production_setup_filename_is_generated_not_literal() {
        const PRODUCTION_BUILDER: &str =
            include_str!("../../../packaging/windows/build-installer.ps1");
        // ISPP does not expand {#...} inside a #define string literal.
        for line in INSTALLER_SCRIPT.lines() {
            let line = line.trim_start();
            if line.starts_with("#define") {
                assert!(!line.contains("{#"), "unexpanded ISPP placeholder: {line}");
            }
        }
        assert!(INSTALLER_SCRIPT.contains(
            "#define OutputBaseFilename \"AgentUsageMonitor-\" + AppVersion + \"-win-x64-setup\""
        ));
        let setup = source_between(INSTALLER_SCRIPT, "[Setup]", "[Languages]");
        assert!(setup.contains("OutputBaseFilename={#OutputBaseFilename}"));
        assert!(setup.contains("OutputDir={#OutputDir}"));
        // The production builder expects exactly the name Inno generates.
        assert!(
            PRODUCTION_BUILDER.contains(
                "$setup = Join-Path $out \"AgentUsageMonitor-$version-win-x64-setup.exe\""
            )
        );
        assert!(
            PRODUCTION_BUILDER
                .contains("\"/DAppVersion=$version\" \"/DStageDir=$stage\" \"/DOutputDir=$out\"")
        );
        assert!(PRODUCTION_BUILDER.contains("ISCC did not produce the expected installer"));
    }

    #[test]
    fn setup_never_overwrites_autostart_and_uninstall_removes_only_owned_value() {
        // A [Registry] value entry is written on every install (dontcreatekey
        // only skips a missing key), which replaced an existing Run command.
        let registry = source_between(INSTALLER_SCRIPT, "[Registry]", "[UninstallDelete]");
        let active: Vec<&str> = registry
            .lines()
            .map(str::trim)
            .skip(1)
            .filter(|line| !line.is_empty() && !line.starts_with(';'))
            .collect();
        assert_eq!(active.len(), 2, "{active:?}");
        for line in &active {
            assert!(
                !line.contains("{#RunKey}") && !line.contains("{#RunValueName}"),
                "{line}"
            );
            assert!(!line.contains("CurrentVersion\\Run"), "{line}");
            assert!(!line.contains("ValueType: string"), "{line}");
        }
        // Setup writes the Run value only to drop a migrated legacy bridge
        // flag from a command it already proved belongs to the old install;
        // the only other write restores another copy's value at uninstall.
        assert_eq!(
            INSTALLER_SCRIPT
                .matches("RegWriteStringValue(HKCU, '{#RunKey}'")
                .count(),
            2
        );
        assert!(INSTALLER_SCRIPT.contains(
            "if RegWriteStringValue(HKCU, '{#RunKey}', '{#RunValueName}', ForeignRunValue) then"
        ));
        let migrated = source_between(
            INSTALLER_SCRIPT,
            "procedure RemoveMigratedRunFlag",
            "\nend;\n",
        );
        assert!(migrated.contains("if not (LegacyRunOwned and MigrationMarkerReady) then exit;"));
        // Uninstall deletes only a value that starts this installation (or the
        // empty value older installers wrote); another copy's value stays.
        let owned = source_between(
            INSTALLER_SCRIPT,
            "function RunValueOwnedByInstall",
            "\nend;\n",
        );
        assert!(owned.contains("if Trim(Command) = '' then begin"));
        assert!(owned.contains(
            "Result := CompareText(ExpandFileName(Target), ExpandFileName(ExpectedExe)) = 0;"
        ));
        let remove = source_between(
            INSTALLER_SCRIPT,
            "procedure RemoveOwnedRunValue",
            "\nend;\n",
        );
        assert!(remove.contains(
            "if not RunValueOwnedByInstall(Command, ExpandConstant('{app}\\{#AppExe}')) then exit;"
        ));
        assert!(remove.contains("RegDeleteValue(HKCU, '{#RunKey}', '{#RunValueName}')"));
        assert_eq!(
            INSTALLER_SCRIPT
                .matches("\n  RemoveOwnedRunValue();\n")
                .count(),
            1
        );
        let step = source_between(
            INSTALLER_SCRIPT,
            "procedure CurUninstallStepChanged",
            "\nend;\n",
        );
        let call = step
            .find("RemoveOwnedRunValue();")
            .expect("uninstall-only call");
        assert!(
            call > step
                .find("if CurUninstallStep <> usPostUninstall then")
                .unwrap()
        );
        assert!(call < step.find("if UninstallSilent then").unwrap());
        // The running-instance guard precedes every uninstall step.
        assert!(
            INSTALLER_SCRIPT
                .contains("Result := WaitForAumReservation(not UninstallSilent, True, ErrorText);")
        );
    }

    #[test]
    fn legacy_uninstall_log_cannot_delete_another_copys_run_value() {
        // v0.1.0-v0.2.0 logged an unconditional uninsdeletevalue for the Run
        // value; Inno appends to that log on upgrade and runs it between
        // usUninstall and usPostUninstall. The log itself is never edited.
        assert!(
            !INSTALLER_SCRIPT
                .lines()
                .any(|line| line.trim_start().starts_with("UninstallLogMode=")),
            "keep Inno's default append log mode"
        );
        let save = source_between(
            INSTALLER_SCRIPT,
            "procedure SaveForeignRunValue",
            "\nend;\n",
        );
        assert!(save.contains("ForeignRunValueSaved := False;"));
        let owned = save
            .find(
                "if RunValueOwnedByInstall(Command, ExpandConstant('{app}\\{#AppExe}')) then exit;",
            )
            .expect("owned values are not kept");
        assert!(owned < save.find("ForeignRunValueSaved := True;").unwrap());
        for forbidden in ["RegWrite", "RegDelete"] {
            assert!(!save.contains(forbidden), "{forbidden}");
        }
        let restore = source_between(
            INSTALLER_SCRIPT,
            "procedure RestoreForeignRunValue",
            "\nend;\n",
        );
        let once = restore
            .find("ForeignRunValueSaved := False;")
            .expect("restore at most once");
        let present = restore
            .find("if RegValueExists(HKCU, '{#RunKey}', '{#RunValueName}') then exit;")
            .expect("an existing value is never overwritten");
        let write = restore
            .find("RegWriteStringValue(HKCU, '{#RunKey}', '{#RunValueName}', ForeignRunValue)")
            .expect("restore writes the saved command");
        assert!(once < present && present < write);
        assert!(!restore.contains("RegDelete"));

        let step = source_between(
            INSTALLER_SCRIPT,
            "procedure CurUninstallStepChanged",
            "\nend;\n",
        );
        let snapshot = step
            .find("if CurUninstallStep = usUninstall then begin\n    SaveForeignRunValue();\n    exit;\n  end;")
            .expect("snapshot at usUninstall, before the log runs");
        let post = step
            .find("if CurUninstallStep <> usPostUninstall then")
            .unwrap();
        let restored = step.find("  RestoreForeignRunValue();").expect("restore");
        let removed = step.find("  RemoveOwnedRunValue();").expect("remove owned");
        assert!(snapshot < post && post < restored && restored < removed);
        assert!(restored < step.find("if UninstallSilent then").unwrap());
        let fallback = source_between(
            INSTALLER_SCRIPT,
            "procedure DeinitializeUninstall",
            "\nend;\n",
        );
        assert!(fallback.contains("RestoreForeignRunValue();"));
    }

    #[test]
    fn production_script_carries_no_isolated_qa_identity() {
        // The isolated QA installer variant is not part of the production
        // script: no QA build switch, identity, launch arguments or keys.
        for forbidden in [
            "AumQaBuild",
            "AumInstallerQA",
            "AUM Installer QA",
            "AUM-Installer-QA",
            "--qa-isolated",
            "--qa-data-dir",
            "RemoveEmptyQaRegistryKeys",
            "QaPathsAreIsolated",
        ] {
            assert!(!INSTALLER_SCRIPT.contains(forbidden), "{forbidden}");
        }
        let setup = source_between(INSTALLER_SCRIPT, "[Setup]", "[Languages]");
        assert!(setup.contains("AppId={#AppIdValue}"));
        assert!(
            INSTALLER_SCRIPT
                .contains("#define AppIdValue \"{{11666F0A-E4E2-413E-B875-2472A4EFDB84}\"")
        );
    }

    #[test]
    fn uninstall_wait_never_updates_setup_wizard_form() {
        let wait = source_between(
            INSTALLER_SCRIPT,
            "function WaitForAumReservation",
            "function PrepareToInstall",
        );
        assert!(wait.contains("if not UninstallContext then WizardForm.Update"));
        assert!(INSTALLER_SCRIPT.contains("WaitForAumReservation(not UninstallSilent, True"));
    }

    #[test]
    fn uninstall_uses_only_uninstall_specific_wait_and_failure_messages() {
        let wait = source_between(
            INSTALLER_SCRIPT,
            "function WaitForAumReservation",
            "function PrepareToInstall",
        );
        assert!(wait.contains("PromptText := CustomMessage('UninstallRunningWait')"));
        assert!(wait.contains("PromptText := CustomMessage('UninstallStillBlocked')"));
        let uninstall = source_between(
            INSTALLER_SCRIPT,
            "function InitializeUninstall()",
            "function WriteCompletedMigrationMarker",
        );
        assert!(uninstall.contains("CustomMessage('UninstallMutexFailure')"));
        assert!(uninstall.contains("CustomMessage('UninstallRunningBlocker')"));
        assert!(!uninstall.contains("CustomMessage('MutexFailure')"));
        assert!(!uninstall.contains("CustomMessage('RunningBlocker')"));
        assert!(!uninstall.contains("CustomMessage('RunningStillBlocked')"));
        for key in ["UninstallRunningWait", "UninstallStillBlocked"] {
            assert!(INSTALLER_SCRIPT.contains(&format!("english.{key}=")));
            assert!(INSTALLER_SCRIPT.contains(&format!("ukrainian.{key}=")));
            assert!(INSTALLER_SCRIPT.contains(&format!("polish.{key}=")));
            assert!(INSTALLER_SCRIPT.contains(&format!("russian.{key}=")));
        }
    }

    #[test]
    fn uninstall_reservation_never_trips_inherited_legacy_app_mutex_check() {
        // Installs first made by v0.1.0-v0.2.0 keep their AppMutex record in
        // unins000.dat, and Inno checks it right after usAppMutexCheck. The
        // reservation from InitializeUninstall must be released for that check
        // and taken again at usUninstall, before anything is removed.
        // packaging/windows/tests/uninstall-guard runs this end to end.
        assert!(!INSTALLER_SCRIPT.contains("\nAppMutex="));
        let guard = source_between(
            INSTALLER_SCRIPT,
            "procedure GuardAumUninstallStep",
            "{ Compact uninstall window",
        );
        let release = guard.find("if CurUninstallStep = usAppMutexCheck then begin\n    ReleaseAumReservation;\n    exit;").expect("release before Inno's AppMutex check");
        let reserve = guard
            .find("if TryReserveAumMutex() then exit;")
            .expect("reserve again at usUninstall");
        let abort = guard
            .find("  Abort;\nend;")
            .expect("Abort when it cannot be reserved again");
        assert!(guard.contains("if CurUninstallStep <> usUninstall then exit;"));
        assert!(release < reserve && reserve < abort);
        assert!(guard.contains("CustomMessage('UninstallRunningBlocker')"));
        assert!(guard.contains("CustomMessage('UninstallMutexFailure')"));
        assert!(!guard.contains("WaitForAumReservation"));

        let step = source_between(
            INSTALLER_SCRIPT,
            "procedure CurUninstallStepChanged",
            "procedure DeinitializeUninstall",
        );
        let hook = step
            .find("GuardAumUninstallStep(CurUninstallStep);")
            .expect("guard hooked");
        assert!(hook < step.find("SaveForeignRunValue();").unwrap());
        let deinit = source_between(
            INSTALLER_SCRIPT,
            "procedure DeinitializeUninstall",
            "\nend;",
        );
        assert!(deinit.contains("ReleaseAumReservation;"));
        let deinit_setup =
            source_between(INSTALLER_SCRIPT, "procedure DeinitializeSetup", "\nend;");
        assert!(deinit_setup.contains("CloseHandle(AppMutexHandle);"));

        // Markers the regression harness extracts the guard by.
        for (start, end) in [
            ("function CreateMutexW", "function SetTimer"),
            ("function TryReserveAumMutex", "function FailPreparation"),
            (
                "function InitializeUninstall()",
                "{ Compact uninstall window",
            ),
        ] {
            assert!(!source_between(INSTALLER_SCRIPT, start, end).is_empty());
        }
    }
}
