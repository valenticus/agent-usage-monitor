//! Native probes that gather the evidence for update-channel classification.
//!
//! The classification itself is the pure `agent_usage_monitor_core::update::classify`
//! (tested on every platform). This module only measures facts and never
//! guesses: a probe that cannot decide reports `Fact::Unknown`, which can never
//! prove a self-managed channel (fail closed).
//!
//! F9.2 foundation: nothing calls `detect` yet (the UI wiring arrives with F9.7),
//! `APP_UPDATES_ENABLED` stays false and no probe is run at startup.
#![allow(dead_code)]

use std::path::{Component, Path, PathBuf};

use agent_usage_monitor_core::update::{
    Channel, ChannelEvidence, Fact, MacArch, MacFacts, PackageIdentity, Platform, UpdateConsent,
    WindowsFacts, classify, update_consent,
};

use crate::settings::AppSettings;

/// `AppId` of `packaging/windows/AgentUsageMonitor.iss` (without Inno's `{{` escape).
const INNO_APP_ID: &str = "{11666F0A-E4E2-413E-B875-2472A4EFDB84}";
const INNO_UNINSTALL_KEY_PREFIX: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const WINDOWS_EXE_NAME: &str = "agent-usage-monitor.exe";
const MACOS_BUNDLE_ID: &str = "com.valenticus.agent-usage-monitor";
const HOMEBREW_CASK_TOKEN: &str = "agent-usage-monitor";
const DEFAULT_CASKROOM_ROOTS: [&str; 2] = ["/opt/homebrew/Caskroom", "/usr/local/Caskroom"];

/// The consent decision for the saved settings and the detected channel.
pub fn consent_for(settings: &AppSettings, channel: Channel, demo_or_qa: bool) -> UpdateConsent {
    update_consent(settings.update_checks_choice, channel, demo_or_qa)
}

/// Detects the channel of the running process.
pub fn detect(qa_isolated: bool, demo: bool) -> Channel {
    let package = match crate::packaged::state() {
        crate::packaged::PackageState::Packaged => PackageIdentity::Packaged,
        crate::packaged::PackageState::Unpackaged => PackageIdentity::Unpackaged,
        crate::packaged::PackageState::Unknown => PackageIdentity::Unknown,
    };
    let dev_or_qa = qa_isolated || demo || cfg!(debug_assertions);
    classify(&ChannelEvidence {
        package,
        dev_or_qa,
        platform: platform_facts(),
    })
}

#[cfg(windows)]
fn platform_facts() -> Platform {
    match std::env::current_exe().and_then(|exe| exe.canonicalize()) {
        Ok(exe) => Platform::Windows(windows_facts(
            &exe,
            &windows_protected_roots(),
            inno_install_location(),
        )),
        Err(_) => Platform::Other,
    }
}

#[cfg(target_os = "macos")]
fn platform_facts() -> Platform {
    match std::env::current_exe().and_then(|exe| exe.canonicalize()) {
        Ok(exe) => Platform::MacOs(mac_facts(
            &exe,
            &DEFAULT_CASKROOM_ROOTS.map(PathBuf::from),
            if cfg!(target_arch = "aarch64") {
                MacArch::Arm64
            } else {
                MacArch::Intel
            },
        )),
        Err(_) => Platform::Other,
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn platform_facts() -> Platform {
    Platform::Other
}

/// Result of reading the Inno uninstall key's `InstallLocation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InnoRegistration {
    /// No uninstall key exists for the AUM `AppId`.
    Absent,
    /// The key exists with this `InstallLocation`.
    Present(String),
    /// The key exists but could not be read, or the read failed.
    Unreadable,
}

/// Facts for Windows. All inputs are injected so every branch is testable.
pub fn windows_facts(
    exe: &Path,
    protected_roots: &[PathBuf],
    registration: InnoRegistration,
) -> WindowsFacts {
    let Some(dir) = exe.parent() else {
        return WindowsFacts {
            exe_name_ok: Fact::Unknown,
            protected_location: Fact::Unknown,
            dir_writable: Fact::Unknown,
            inno_registration_matches_dir: Fact::Unknown,
            uninstaller_present: Fact::Unknown,
        };
    };
    let exe_name_ok = Fact::from_bool(
        exe.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case(WINDOWS_EXE_NAME)),
    );
    let inno_registration_matches_dir = match registration {
        InnoRegistration::Absent => Fact::No,
        InnoRegistration::Unreadable => Fact::Unknown,
        InnoRegistration::Present(location) => {
            Fact::from_bool(same_directory(Path::new(&location), dir))
        }
    };
    let uninstaller_present = match dir.join("unins000.exe").try_exists() {
        Ok(present) => Fact::from_bool(present),
        Err(_) => Fact::Unknown,
    };
    WindowsFacts {
        exe_name_ok,
        protected_location: Fact::from_bool(is_protected_location(exe, protected_roots)),
        dir_writable: dir_writable(dir),
        inno_registration_matches_dir,
        uninstaller_present,
    }
}

/// Build output, `Program Files` and `WindowsApps` locations (and any path under
/// the given roots) are never replaced by AUM.
pub fn is_protected_location(exe: &Path, protected_roots: &[PathBuf]) -> bool {
    let lower_component =
        |component: Component<'_>| component.as_os_str().to_string_lossy().to_ascii_lowercase();
    exe.components().any(|component| {
        matches!(
            lower_component(component).as_str(),
            "target" | "windowsapps"
        )
    }) || protected_roots
        .iter()
        .any(|root| starts_with_ignore_case(exe, root))
}

fn starts_with_ignore_case(path: &Path, root: &Path) -> bool {
    let mut path_parts = path.components();
    for root_part in root.components() {
        match path_parts.next() {
            Some(part)
                if part
                    .as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&root_part.as_os_str().to_string_lossy()) => {}
            _ => return false,
        }
    }
    true
}

/// Compares two directories without touching the file system: separators,
/// trailing slashes and case (Windows paths) are ignored.
pub fn same_directory(a: &Path, b: &Path) -> bool {
    let normalize = |path: &Path| {
        path.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .trim_start_matches(r"\\?\")
            .to_ascii_lowercase()
    };
    let (a, b) = (normalize(a), normalize(b));
    !a.is_empty() && a == b
}

/// Creates and removes a uniquely named probe file. `Unknown` is never
/// returned for an ordinary failure: failing to create the file *is* the answer
/// "not writable".
pub fn dir_writable(dir: &Path) -> Fact {
    let probe = dir.join(format!(".aum-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            match std::fs::remove_file(&probe) {
                Ok(()) => Fact::Yes,
                // Created but could not be removed: leave no claim.
                Err(_) => Fact::Unknown,
            }
        }
        Err(_) => Fact::No,
    }
}

/// Facts for macOS. `exe` is the canonical path of the running executable;
/// `caskroom_roots` are the Homebrew Caskroom directories to look in.
pub fn mac_facts(exe: &Path, caskroom_roots: &[PathBuf], arch: MacArch) -> MacFacts {
    let bundle = macos_bundle_root(exe);
    let bundle_is_app = Fact::from_bool(bundle.is_some());
    let bundle_id_matches = match &bundle {
        Some(bundle) => match std::fs::read(bundle.join("Contents/Info.plist")) {
            Ok(plist) => match plist_bundle_identifier(&plist) {
                Some(id) => Fact::from_bool(id == MACOS_BUNDLE_ID),
                None => Fact::Unknown,
            },
            Err(_) => Fact::Unknown,
        },
        None => Fact::No,
    };
    let path_text = exe.to_string_lossy();
    let parent_writable = match bundle.as_ref().and_then(|bundle| bundle.parent()) {
        Some(parent) => dir_writable(parent),
        None => Fact::Unknown,
    };
    MacFacts {
        bundle_is_app,
        bundle_id_matches,
        homebrew_evidence: homebrew_evidence(caskroom_roots),
        translocated: Fact::from_bool(path_text.contains("/AppTranslocation/")),
        on_mounted_volume: Fact::from_bool(path_text.starts_with("/Volumes/")),
        parent_writable,
        arch,
    }
}

/// `…/X.app/Contents/MacOS/<exe>` → `…/X.app`.
pub fn macos_bundle_root(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    let contents = macos_dir.parent()?;
    let bundle = contents.parent()?;
    let is_layout = macos_dir.file_name()? == "MacOS" && contents.file_name()? == "Contents";
    let is_app = bundle
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"));
    (is_layout && is_app).then(|| bundle.to_path_buf())
}

/// Reads `CFBundleIdentifier` from an XML `Info.plist`. A binary or otherwise
/// unparseable plist returns `None` (treated as unknown, never as a match).
pub fn plist_bundle_identifier(plist: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(plist).ok()?;
    let key = text.find("<key>CFBundleIdentifier</key>")?;
    let rest = &text[key + "<key>CFBundleIdentifier</key>".len()..];
    let start = rest.find("<string>")? + "<string>".len();
    // The value must follow its key directly (only whitespace in between).
    if !rest[..start - "<string>".len()].trim().is_empty() {
        return None;
    }
    let end = rest[start..].find("</string>")?;
    Some(rest[start..start + end].trim().to_string())
}

/// Homebrew leaves the cask under `<prefix>/Caskroom/<token>`; a readable
/// directory in either default prefix is evidence. Stale evidence is accepted
/// (it only turns self-update into "notice only"). An unreadable root is unknown.
pub fn homebrew_evidence(caskroom_roots: &[PathBuf]) -> Fact {
    let mut unknown = false;
    for root in caskroom_roots {
        match root.join(HOMEBREW_CASK_TOKEN).try_exists() {
            Ok(true) => return Fact::Yes,
            Ok(false) => {}
            Err(_) => unknown = true,
        }
    }
    if unknown { Fact::Unknown } else { Fact::No }
}

#[cfg(windows)]
fn windows_protected_roots() -> Vec<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect()
}

#[cfg(windows)]
fn inno_install_location() -> InnoRegistration {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(Some(0)).collect()
    }
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    let subkey = format!("{INNO_UNINSTALL_KEY_PREFIX}\\{INNO_APP_ID}_is1");
    let mut key = std::ptr::null_mut();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(&subkey).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if opened == ERROR_FILE_NOT_FOUND {
        return InnoRegistration::Absent;
    }
    if opened != 0 {
        return InnoRegistration::Unreadable;
    }
    let name = wide("InstallLocation");
    let mut kind = 0;
    let mut bytes = 0u32;
    let size_query = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    let result = if size_query == ERROR_FILE_NOT_FOUND {
        // The key exists but has no location: it is not this folder's install.
        InnoRegistration::Present(String::new())
    } else if size_query != 0 || kind != REG_SZ || bytes < 2 || bytes % 2 != 0 || bytes > 32_768 {
        InnoRegistration::Unreadable
    } else {
        let mut data = vec![0u16; (bytes / 2) as usize];
        let read = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if read != 0 || kind != REG_SZ {
            InnoRegistration::Unreadable
        } else {
            let length = data
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(data.len());
            InnoRegistration::Present(String::from_utf16_lossy(&data[..length]))
        }
    };
    unsafe { RegCloseKey(key) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALLER_SCRIPT: &str = include_str!("../../../packaging/windows/AgentUsageMonitor.iss");
    const INFO_PLIST_TEMPLATE: &str = include_str!("../../../packaging/macos/Info.plist.in");

    fn probe_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn inno_app_id_matches_the_installer_script() {
        // `{{` is Inno's escape for a literal brace.
        assert!(
            INSTALLER_SCRIPT.contains(&format!("#define AppIdValue \"{{{INNO_APP_ID}\"")),
            "AppId drifted from AgentUsageMonitor.iss"
        );
    }

    #[test]
    fn bundle_identifier_matches_the_macos_template() {
        assert!(INFO_PLIST_TEMPLATE.contains(MACOS_BUNDLE_ID));
    }

    #[test]
    fn windows_installer_requires_registration_and_uninstaller_in_this_folder() {
        let dir = probe_dir();
        let exe = dir.path().join(WINDOWS_EXE_NAME);
        let location = dir.path().to_string_lossy().to_string();
        let none = dir.path().join("unins000.exe");

        let portable = windows_facts(&exe, &[], InnoRegistration::Absent);
        assert_eq!(portable.exe_name_ok, Fact::Yes);
        assert_eq!(portable.protected_location, Fact::No);
        assert_eq!(portable.dir_writable, Fact::Yes);
        assert_eq!(portable.inno_registration_matches_dir, Fact::No);
        assert_eq!(portable.uninstaller_present, Fact::No);
        assert_eq!(classify_windows_facts(portable), Channel::WindowsPortable);

        std::fs::write(&none, b"x").unwrap();
        let installed = windows_facts(&exe, &[], InnoRegistration::Present(location.clone()));
        assert_eq!(installed.uninstaller_present, Fact::Yes);
        assert_eq!(installed.inno_registration_matches_dir, Fact::Yes);
        assert_eq!(classify_windows_facts(installed), Channel::WindowsInstaller);
        // Trailing separator and letter case as Inno writes them.
        let with_slash = format!("{}\\", location.to_uppercase());
        let installed = windows_facts(&exe, &[], InnoRegistration::Present(with_slash));
        assert_eq!(installed.inno_registration_matches_dir, Fact::Yes);

        // A copy of the executable in another folder is not the install.
        let other = windows_facts(
            &exe,
            &[],
            InnoRegistration::Present(r"C:\Users\someone\AppData\Local\Programs\Elsewhere".into()),
        );
        assert_eq!(other.inno_registration_matches_dir, Fact::No);
        assert_eq!(classify_windows_facts(other), Channel::Unmanaged);

        // An unreadable registry is unknown, never installer and never portable.
        let unreadable = windows_facts(&exe, &[], InnoRegistration::Unreadable);
        assert_eq!(unreadable.inno_registration_matches_dir, Fact::Unknown);
        assert_eq!(classify_windows_facts(unreadable), Channel::Unmanaged);

        // The uninstaller without a registration is a broken install, not portable.
        let orphan = windows_facts(&exe, &[], InnoRegistration::Absent);
        assert_eq!(orphan.uninstaller_present, Fact::Yes);
        assert_eq!(classify_windows_facts(orphan), Channel::Unmanaged);
    }

    fn classify_windows_facts(facts: WindowsFacts) -> Channel {
        classify(&ChannelEvidence {
            package: PackageIdentity::Unpackaged,
            dev_or_qa: false,
            platform: Platform::Windows(facts),
        })
    }

    #[test]
    fn renamed_or_protected_executables_are_unmanaged() {
        let dir = probe_dir();
        let renamed = dir.path().join("copy-of-aum.exe");
        let facts = windows_facts(&renamed, &[], InnoRegistration::Absent);
        assert_eq!(facts.exe_name_ok, Fact::No);
        assert_eq!(classify_windows_facts(facts), Channel::Unmanaged);

        let exe = dir.path().join(WINDOWS_EXE_NAME);
        let facts = windows_facts(&exe, &[dir.path().to_path_buf()], InnoRegistration::Absent);
        assert_eq!(facts.protected_location, Fact::Yes);
        assert_eq!(classify_windows_facts(facts), Channel::Unmanaged);
    }

    #[cfg(windows)]
    #[test]
    fn protected_location_rules() {
        let roots = [PathBuf::from(r"C:\Program Files")];
        for path in [
            r"C:\project\agent-usage-monitor\rust\target\release\agent-usage-monitor.exe",
            r"C:\Program Files\AUM\agent-usage-monitor.exe",
            r"c:\program files\AUM\agent-usage-monitor.exe",
            r"C:\Program Files\WindowsApps\Pkg\agent-usage-monitor.exe",
            r"D:\apps\WindowsApps\agent-usage-monitor.exe",
        ] {
            assert!(is_protected_location(Path::new(path), &roots), "{path}");
        }
        for path in [
            r"C:\Users\me\AppData\Local\Programs\AgentUsageMonitor\agent-usage-monitor.exe",
            r"D:\Tools\AUM\agent-usage-monitor.exe",
            r"C:\Program Files Extras\agent-usage-monitor.exe",
        ] {
            assert!(!is_protected_location(Path::new(path), &roots), "{path}");
        }
    }

    #[test]
    fn same_directory_ignores_case_separators_and_verbatim_prefix() {
        assert!(same_directory(Path::new(r"C:\A\B\"), Path::new(r"c:\a\b")));
        assert!(same_directory(Path::new("C:/A/B"), Path::new(r"C:\A\B")));
        assert!(same_directory(
            Path::new(r"\\?\C:\A\B"),
            Path::new(r"C:\A\B")
        ));
        assert!(!same_directory(Path::new(r"C:\A\B"), Path::new(r"C:\A\C")));
        assert!(!same_directory(Path::new(""), Path::new("")));
    }

    #[test]
    fn write_probe_reports_unwritable_folders_and_leaves_nothing_behind() {
        let dir = probe_dir();
        assert_eq!(dir_writable(dir.path()), Fact::Yes);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(dir_writable(&dir.path().join("missing")), Fact::No);
    }

    fn make_bundle(root: &Path, plist: &str) -> PathBuf {
        let exe = root.join("Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"x").unwrap();
        std::fs::write(
            root.join("Agent Usage Monitor.app/Contents/Info.plist"),
            plist,
        )
        .unwrap();
        exe
    }

    fn plist(id: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?>\n<plist><dict>\n\t<key>CFBundleIdentifier</key>\n\t<string>{id}</string>\n</dict></plist>"
        )
    }

    fn classify_mac_facts(facts: MacFacts) -> Channel {
        classify(&ChannelEvidence {
            package: PackageIdentity::Unpackaged,
            dev_or_qa: false,
            platform: Platform::MacOs(facts),
        })
    }

    #[test]
    fn macos_dmg_install_in_a_writable_applications_folder() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let caskroom = probe_dir();
        let facts = mac_facts(&exe, &[caskroom.path().to_path_buf()], MacArch::Arm64);
        assert_eq!(facts.bundle_is_app, Fact::Yes);
        assert_eq!(facts.bundle_id_matches, Fact::Yes);
        assert_eq!(facts.homebrew_evidence, Fact::No);
        assert_eq!(facts.translocated, Fact::No);
        assert_eq!(facts.on_mounted_volume, Fact::No);
        assert_eq!(facts.parent_writable, Fact::Yes);
        assert_eq!(classify_mac_facts(facts), Channel::MacDmgArm64);
        let facts = mac_facts(&exe, &[caskroom.path().to_path_buf()], MacArch::Intel);
        assert_eq!(classify_mac_facts(facts), Channel::MacDmgIntel);
    }

    #[test]
    fn homebrew_caskroom_evidence_is_decisive_and_unreadable_roots_are_unknown() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let caskroom = probe_dir();
        std::fs::create_dir_all(caskroom.path().join(HOMEBREW_CASK_TOKEN).join("0.4.1")).unwrap();
        let roots = [
            PathBuf::from("/nonexistent-root"),
            caskroom.path().to_path_buf(),
        ];
        let facts = mac_facts(&exe, &roots, MacArch::Arm64);
        assert_eq!(facts.homebrew_evidence, Fact::Yes);
        assert_eq!(classify_mac_facts(facts), Channel::Homebrew);
        // A file where a directory is expected cannot be read: unknown.
        let file = root.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let facts = mac_facts(&exe, &[file], MacArch::Arm64);
        assert_ne!(facts.homebrew_evidence, Fact::Yes);
        assert_eq!(homebrew_evidence(&[]), Fact::No);
    }

    #[test]
    fn foreign_bundles_and_loose_executables_are_unmanaged() {
        let root = probe_dir();
        let caskroom = [probe_dir().path().to_path_buf()];
        let foreign = make_bundle(root.path(), &plist("com.example.other"));
        let facts = mac_facts(&foreign, &caskroom, MacArch::Arm64);
        assert_eq!(facts.bundle_id_matches, Fact::No);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);

        let binary_plist = probe_dir();
        let exe = make_bundle(binary_plist.path(), "bplist00\u{1}\u{2}");
        let facts = mac_facts(&exe, &caskroom, MacArch::Arm64);
        assert_eq!(facts.bundle_id_matches, Fact::Unknown);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);

        let loose = root.path().join("agent-usage-monitor");
        std::fs::write(&loose, b"x").unwrap();
        let facts = mac_facts(&loose, &caskroom, MacArch::Arm64);
        assert_eq!(facts.bundle_is_app, Fact::No);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
    }

    #[test]
    fn macos_location_rules_use_the_path() {
        let caskroom = [probe_dir().path().to_path_buf()];
        let facts = mac_facts(
            Path::new(
                "/Volumes/AUM 0.4.1/Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor",
            ),
            &caskroom,
            MacArch::Arm64,
        );
        assert_eq!(facts.on_mounted_volume, Fact::Yes);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
        let facts = mac_facts(
            Path::new(
                "/private/var/folders/ab/T/AppTranslocation/ID/d/Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor",
            ),
            &caskroom,
            MacArch::Arm64,
        );
        assert_eq!(facts.translocated, Fact::Yes);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
    }

    #[test]
    fn bundle_root_requires_the_exact_layout() {
        assert_eq!(
            macos_bundle_root(Path::new("/Applications/X.app/Contents/MacOS/x")),
            Some(PathBuf::from("/Applications/X.app"))
        );
        for path in [
            "/Applications/X.app/Contents/Resources/x",
            "/Applications/X/Contents/MacOS/x",
            "/x",
            "/Applications/X.app/MacOS/x",
        ] {
            assert_eq!(macos_bundle_root(Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn plist_identifier_parser_is_strict() {
        assert_eq!(
            plist_bundle_identifier(plist("a.b").as_bytes()).as_deref(),
            Some("a.b")
        );
        assert_eq!(plist_bundle_identifier(b"\xff\xfe"), None);
        assert_eq!(plist_bundle_identifier(b"<plist/>"), None);
        // A different key's value must not be taken for the identifier.
        assert_eq!(
            plist_bundle_identifier(
                b"<key>CFBundleIdentifier</key><key>X</key><string>evil</string>"
            ),
            None
        );
    }

    #[test]
    fn debug_and_demo_runs_are_never_self_updating() {
        // `cargo test` is a debug build: detect() must not claim a channel.
        let channel = detect(false, false);
        assert!(!channel.may_replace_files(), "{channel:?}");
        assert_eq!(detect(true, false), detect(false, true));
    }

    #[test]
    fn consent_uses_the_tri_state_choice_only() {
        let mut settings = AppSettings::default();
        assert_eq!(
            consent_for(&settings, Channel::WindowsInstaller, false),
            UpdateConsent::NeedsInvitation
        );
        settings.automatic_update_checks_enabled = true; // legacy mirror alone
        assert_eq!(
            consent_for(&settings, Channel::WindowsInstaller, false),
            UpdateConsent::NeedsInvitation
        );
        settings.set_update_checks_choice(true);
        assert_eq!(
            consent_for(&settings, Channel::WindowsInstaller, false),
            UpdateConsent::Enabled
        );
        settings.set_update_checks_choice(false);
        assert_eq!(
            consent_for(&settings, Channel::MacDmgArm64, false),
            UpdateConsent::Disabled
        );
        assert_eq!(
            consent_for(&settings, Channel::Msix, false),
            UpdateConsent::NotApplicable
        );
    }
}
