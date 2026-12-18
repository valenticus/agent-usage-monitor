//! Native probes that gather the evidence for update-channel classification.
//!
//! The classification itself is the pure `agent_usage_monitor_core::update::classify`
//! (tested on every platform). This module only measures facts and never
//! guesses: a probe that cannot decide reports `Fact::Unknown`, which can never
//! prove a self-managed channel (fail closed).
//!
//! The UI classifies the running installation only when the update service may
//! run (`APP_UPDATES_ENABLED`, not in QA isolation or demo mode).
//!
//! The Windows and the macOS halves both compile everywhere (so both are tested
//! everywhere); a production build uses only its own half.
#![allow(dead_code)]

use std::path::{Component, Path, PathBuf};

// Production classification; the macos-qa build selects its channel itself, but its tests
// still exercise the production rules.
#[cfg(any(not(feature = "macos-qa"), test))]
use agent_usage_monitor_core::update::classify;
use agent_usage_monitor_core::update::{
    AUM_MACOS_BUNDLE_ID, Channel, ChannelEvidence, Fact, MacArch, MacFacts, PackageIdentity,
    Platform, StorageHealth, UpdateConsent, WindowsFacts, update_consent,
};

use crate::settings::AppSettings;

/// `AppId` of `packaging/windows/AgentUsageMonitor.iss` (without Inno's `{{` escape).
const INNO_APP_ID: &str = "{11666F0A-E4E2-413E-B875-2472A4EFDB84}";
const INNO_UNINSTALL_KEY_PREFIX: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const WINDOWS_EXE_NAME: &str = "agent-usage-monitor.exe";
const MACOS_BUNDLE_ID: &str = AUM_MACOS_BUNDLE_ID;
const HOMEBREW_CASK_TOKEN: &str = "agent-usage-monitor";
/// Marker in the settings folder: channel=dmg|homebrew and optional
/// bundle=<canonical bundle path>. The Homebrew hook writes only
/// channel=homebrew; a user-writable dmg record is not provenance.
pub const INSTALL_MARKER_FILE: &str = "install-channel";
const MAX_MARKER_BYTES: u64 = 4096;
const DEFAULT_CASKROOM_ROOTS: [&str; 2] = ["/opt/homebrew/Caskroom", "/usr/local/Caskroom"];

/// The consent decision for the saved settings and the detected channel.
pub fn consent_for(settings: &AppSettings, channel: Channel, demo_or_qa: bool) -> UpdateConsent {
    update_consent(settings.update_checks_choice, channel, demo_or_qa)
}

/// Persist the separate per-install management choice. Callers must obtain the
/// identity from current native bundle and signature probes after an explicit
/// user action; the automatic-check preference is intentionally untouched.
#[cfg(target_os = "macos")]
pub fn record_management_consent(
    settings: &mut AppSettings,
    identity: agent_usage_monitor_core::update::MacInstallIdentity,
    granted: bool,
) {
    settings.macos_update_management_consent = Some(
        agent_usage_monitor_core::update::MacUpdateManagementConsent::record(identity, granted),
    );
}

/// Missing, revoked, malformed, or stale consent never applies.
#[cfg(target_os = "macos")]
pub fn management_consent_applies(
    settings: &AppSettings,
    current: &agent_usage_monitor_core::update::MacInstallIdentity,
) -> bool {
    settings
        .macos_update_management_consent
        .as_ref()
        .is_some_and(|consent| consent.grants_for(current))
}

/// Generate the per-install identifier from macOS's system random source.
#[cfg(target_os = "macos")]
pub fn new_management_install_id() -> std::io::Result<String> {
    let random = std::fs::File::open("/dev/urandom")?;
    agent_usage_monitor_core::update::generate_install_id(random)
}

/// Detects the channel of the running process.
pub fn detect(qa_isolated: bool, demo: bool) -> Channel {
    #[cfg(feature = "macos-qa")]
    let _ = qa_isolated;
    let package = match crate::packaged::state() {
        crate::packaged::PackageState::Packaged => PackageIdentity::Packaged,
        crate::packaged::PackageState::Unpackaged => PackageIdentity::Unpackaged,
        crate::packaged::PackageState::Unknown => PackageIdentity::Unknown,
    };
    #[cfg(feature = "macos-qa")]
    let dev_or_qa = demo || cfg!(debug_assertions);
    #[cfg(not(feature = "macos-qa"))]
    let dev_or_qa = qa_isolated || demo || cfg!(debug_assertions);
    let evidence = ChannelEvidence {
        package,
        dev_or_qa,
        platform: platform_facts(),
    };
    #[cfg(feature = "macos-qa")]
    let channel = agent_usage_monitor_core::update::classify_macos_qa(&evidence);
    #[cfg(not(feature = "macos-qa"))]
    let channel = classify(&evidence);
    // F9.5b: core classifies Portable by exclusion; it only counts when the marker,
    // the files, the volume and the rename right are positively there.
    match std::env::current_exe() {
        Ok(exe) => crate::portable_channel::apply_gate(channel, &exe, Some(crate::APP_VERSION)),
        Err(_) if channel == Channel::WindowsPortable => Channel::Unmanaged,
        Err(_) => channel,
    }
}

/// The channel of an **installed** executable, for a process that is not that
/// executable (the updater helper runs from a copy of AUM in the update area,
/// so `detect` would look at the wrong folder).
#[cfg(windows)]
pub fn detect_installed(exe: &Path) -> Channel {
    let package = match crate::packaged::state() {
        crate::packaged::PackageState::Packaged => PackageIdentity::Packaged,
        crate::packaged::PackageState::Unpackaged => PackageIdentity::Unpackaged,
        crate::packaged::PackageState::Unknown => PackageIdentity::Unknown,
    };
    let platform = match exe.canonicalize() {
        Ok(exe) => Platform::Windows(windows_facts(
            &exe,
            &windows_protected_roots(),
            inno_install_location(),
        )),
        Err(_) => Platform::Other,
    };
    let channel = classify(&ChannelEvidence {
        package,
        dev_or_qa: cfg!(debug_assertions),
        platform,
    });
    // The helper runs from a copy of another version, so no version comparison here;
    // the marker, files, volume and rename right are still required.
    crate::portable_channel::apply_gate(channel, exe, None)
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
        Ok(exe) => match running_macos_architecture(&exe) {
            Some(arch) => Platform::MacOs(mac_facts(
                &exe,
                &DEFAULT_CASKROOM_ROOTS.map(PathBuf::from),
                crate::settings::settings_directory().as_deref(),
                arch,
            )),
            None => Platform::Other,
        },
        Err(_) => Platform::Other,
    }
}

/// Determine the architecture of this running executable, not the host CPU.
/// The native app bundles are thin, but validating the executable's Mach-O
/// slices also makes a mismatched or unreadable binary fail closed. For an
/// x86_64 process running under Rosetta, the x86_64 build target remains the
/// selected process architecture even on Apple Silicon hardware.
#[cfg(target_os = "macos")]
fn running_macos_architecture(exe: &Path) -> Option<MacArch> {
    let slices = crate::macos_discovery::macho_architectures(exe).ok()?;
    if cfg!(target_arch = "x86_64") && slices.contains(&"x86_64") {
        Some(MacArch::Intel)
    } else if cfg!(target_arch = "aarch64") && slices.contains(&"arm64") {
        Some(MacArch::Arm64)
    } else {
        None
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
pub fn mac_facts(
    exe: &Path,
    caskroom_roots: &[PathBuf],
    marker_dir: Option<&Path>,
    arch: MacArch,
) -> MacFacts {
    let bundle = macos_bundle_root(exe);
    let bundle_is_app = Fact::from_bool(bundle.is_some());
    let plist = bundle
        .as_ref()
        .and_then(|bundle| std::fs::read(bundle.join("Contents/Info.plist")).ok());
    let bundle_id_matches = match plist
        .as_deref()
        .and_then(|bytes| plist_value(bytes, "CFBundleIdentifier"))
    {
        Some(id) => Fact::from_bool(id == MACOS_BUNDLE_ID),
        None if bundle.is_none() => Fact::No,
        None => Fact::Unknown,
    };
    let path_text = exe.to_string_lossy();
    let parent_writable = match bundle.as_ref().and_then(|bundle| bundle.parent()) {
        Some(parent) => dir_writable(parent),
        None => Fact::Unknown,
    };
    let marker = read_install_marker(marker_dir);
    MacFacts {
        bundle_is_app,
        bundle_id_matches,
        homebrew_evidence: homebrew_evidence(caskroom_roots, &marker),
        // The packaging-signed Info.plist contains this immutable distribution
        // marker. Homebrew evidence still takes precedence in `classify_macos`.
        direct_install_evidence: match plist
            .as_deref()
            .and_then(|bytes| plist_value(bytes, "AUMUpdateDistribution"))
        {
            Some("direct-download") => Fact::Yes,
            Some(_) => Fact::No,
            None => Fact::Unknown,
        },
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
    plist_value(plist, "CFBundleIdentifier").map(str::to_string)
}

fn plist_value<'a>(plist: &'a [u8], key: &str) -> Option<&'a str> {
    let text = std::str::from_utf8(plist).ok()?;
    let key_element = format!("<key>{key}</key>");
    let key_offset = text.find(&key_element)?;
    let rest = &text[key_offset + key_element.len()..];
    let start = rest.find("<string>")? + "<string>".len();
    // The value must follow its key directly (only whitespace in between).
    if !rest[..start - "<string>".len()].trim().is_empty() {
        return None;
    }
    let end = rest[start..].find("</string>")?;
    Some(rest[start..start + end].trim())
}

/// What the provenance marker says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallMarker {
    /// No marker, or no folder to look in: no evidence either way.
    Absent,
    /// A marker exists but cannot be trusted (unreadable, oversized, a link,
    /// malformed, unknown channel).
    Unreadable,
    Dmg {
        bundle: String,
    },
    Homebrew,
}

/// Strict marker parser. Any duplicate key, unknown key, malformed line,
/// missing or unknown channel, or a `dmg` marker without a bundle is
/// `Unreadable`: neither the first nor the last value is trusted.
pub fn parse_install_marker(text: &str) -> InstallMarker {
    let (mut channel, mut bundle): (Option<&str>, Option<&str>) = (None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let slot = match line.split_once('=') {
            Some(("channel", value)) => (&mut channel, value.trim()),
            Some(("bundle", value)) => (&mut bundle, value.trim()),
            _ => return InstallMarker::Unreadable,
        };
        if slot.0.is_some() {
            return InstallMarker::Unreadable;
        }
        *slot.0 = Some(slot.1);
    }
    match (channel, bundle) {
        (Some("homebrew"), _) => InstallMarker::Homebrew,
        (Some("dmg"), Some(bundle)) if !bundle.is_empty() => InstallMarker::Dmg {
            bundle: bundle.to_string(),
        },
        _ => InstallMarker::Unreadable,
    }
}

/// The Caskroom folders the Homebrew evidence is read from.
pub fn default_caskroom_roots() -> Vec<PathBuf> {
    DEFAULT_CASKROOM_ROOTS.iter().map(PathBuf::from).collect()
}

pub fn read_install_marker(dir: Option<&Path>) -> InstallMarker {
    let Some(dir) = dir else {
        return InstallMarker::Absent;
    };
    let path = dir.join(INSTALL_MARKER_FILE);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return InstallMarker::Absent;
        }
        Err(_) => return InstallMarker::Unreadable,
    };
    if !metadata.is_file() || metadata.len() > MAX_MARKER_BYTES {
        return InstallMarker::Unreadable;
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => parse_install_marker(&text),
        Err(_) => InstallMarker::Unreadable,
    }
}

/// Homebrew leaves the cask under `<prefix>/Caskroom/<token>` in the default
/// prefixes, and the cask may add a marker. Either is evidence *for* Homebrew.
/// Finding nothing is **not** evidence against it (custom prefix, custom
/// `--appdir`): a clean result is `No` only so the caller can see the folders
/// were readable; it never proves a direct install on its own. An unreadable
/// root or marker is `Unknown`.
pub fn homebrew_evidence(caskroom_roots: &[PathBuf], marker: &InstallMarker) -> Fact {
    if *marker == InstallMarker::Homebrew {
        return Fact::Yes;
    }
    let mut unknown = *marker == InstallMarker::Unreadable;
    for root in caskroom_roots {
        match root.join(HOMEBREW_CASK_TOKEN).try_exists() {
            Ok(true) => return Fact::Yes,
            Ok(false) => {}
            Err(_) => unknown = true,
        }
    }
    if unknown { Fact::Unknown } else { Fact::No }
}

/// Health of the settings store for automatic checks. Shared by Windows and
/// macOS: no persistent storage, an unreadable or invalid file, or a folder
/// that rejects writes all block automatic checks.
pub fn storage_health(settings_path: &Path) -> StorageHealth {
    if settings_path.as_os_str().is_empty() {
        return StorageHealth::Unavailable;
    }
    if settings_path.symlink_metadata().is_ok() && crate::settings::load(settings_path).is_err() {
        return StorageHealth::Corrupt;
    }
    // `settings::save` creates missing folders, so probe the nearest existing one.
    let Some(mut folder) = settings_path.parent() else {
        return StorageHealth::Unavailable;
    };
    while !folder.exists() {
        match folder.parent() {
            Some(parent) => folder = parent,
            None => return StorageHealth::NotWritable,
        }
    }
    match dir_writable(folder) {
        Fact::Yes => StorageHealth::Writable,
        _ => StorageHealth::NotWritable,
    }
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

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_update_architecture_is_bound_to_the_running_macho_slice() {
        let executable = std::env::current_exe().unwrap();
        let slices = crate::macos_discovery::macho_architectures(&executable).unwrap();
        let expected = if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else {
            "arm64"
        };
        assert!(slices.contains(&expected));
        assert_eq!(
            running_macos_architecture(&executable),
            Some(if expected == "x86_64" {
                MacArch::Intel
            } else {
                MacArch::Arm64
            })
        );

        let invalid = probe_dir();
        let invalid_executable = invalid.path().join("not-a-macho");
        std::fs::write(&invalid_executable, b"not a Mach-O executable").unwrap();
        assert_eq!(running_macos_architecture(&invalid_executable), None);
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

    /// Production classification (native macOS self-update is off until F9.6).
    fn classify_mac_facts(facts: MacFacts) -> Channel {
        classify(&mac_evidence(facts))
    }

    fn mac_evidence(facts: MacFacts) -> ChannelEvidence {
        ChannelEvidence {
            package: PackageIdentity::Unpackaged,
            dev_or_qa: false,
            platform: Platform::MacOs(facts),
        }
    }

    fn mf(exe: &Path, roots: &[PathBuf], arch: MacArch) -> MacFacts {
        mac_facts(exe, roots, None, arch)
    }

    fn write_marker(dir: &Path, text: &str) {
        std::fs::write(dir.join(INSTALL_MARKER_FILE), text).unwrap();
    }

    fn marker_text(bundle: &Path) -> String {
        format!("channel=dmg\nbundle={}\n", bundle.display())
    }

    #[test]
    fn marker_parser_rejects_duplicates_conflicts_and_garbage() {
        use InstallMarker::*;
        let dmg = |b: &str| Dmg {
            bundle: b.to_string(),
        };
        assert_eq!(
            parse_install_marker("channel=dmg\nbundle=/A.app\n"),
            dmg("/A.app")
        );
        assert_eq!(
            parse_install_marker("# note\n\n channel = homebrew \n"),
            Unreadable,
            "keys are exact: no spaces around the key"
        );
        assert_eq!(parse_install_marker("channel=homebrew\n# c\n"), Homebrew);
        let unreadable = [
            // Duplicate channel, same or different value, in either order.
            "channel=dmg\nchannel=dmg\nbundle=/A.app\n",
            "channel=dmg\nchannel=homebrew\nbundle=/A.app\n",
            "channel=homebrew\nchannel=dmg\nbundle=/A.app\n",
            "channel=homebrew\nchannel=homebrew\n",
            // Duplicate or conflicting bundle: neither first nor last wins.
            "channel=dmg\nbundle=/A.app\nbundle=/B.app\n",
            "channel=dmg\nbundle=/A.app\nbundle=/A.app\n",
            // Unknown key, malformed line, missing channel, empty bundle.
            "channel=dmg\nbundle=/A.app\nextra=1\n",
            "channel=dmg\nbundle=/A.app\ngarbage\n",
            "bundle=/A.app\n",
            "channel=dmg\nbundle=\n",
            "channel=dmg\n",
            "channel=\n",
            "channel=pkg\n",
            "",
        ];
        for text in unreadable {
            assert_eq!(parse_install_marker(text), Unreadable, "{text:?}");
        }
    }

    #[test]
    fn dmg_marker_in_the_same_appdir_loses_to_homebrew_evidence() {
        // Homebrew took over the very same bundle location the DMG marker names.
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let bundle = macos_bundle_root(&exe).unwrap();
        let data = probe_dir();
        write_marker(data.path(), &marker_text(&bundle));
        let prefix = probe_dir();
        std::fs::create_dir_all(prefix.path().join(HOMEBREW_CASK_TOKEN)).unwrap();
        let facts = mac_facts(
            &exe,
            &[prefix.path().to_path_buf()],
            Some(data.path()),
            MacArch::Arm64,
        );
        assert_eq!(facts.direct_install_evidence, Fact::Unknown);
        assert_eq!(facts.homebrew_evidence, Fact::Yes);
        assert_eq!(classify_mac_facts(facts), Channel::Homebrew);
        assert_eq!(classify(&mac_evidence(facts)), Channel::Homebrew);
    }

    #[test]
    fn homebrew_custom_prefix_marker_wins_over_a_stale_dmg_record() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let data = probe_dir();
        // A custom prefix leaves the default Caskroom folders empty; the cask's
        // own marker is the only trace.
        write_marker(data.path(), "channel=homebrew\n");
        let empty = [probe_dir().path().to_path_buf()];
        let facts = mac_facts(&exe, &empty, Some(data.path()), MacArch::Intel);
        assert_eq!(facts.homebrew_evidence, Fact::Yes);
        assert_eq!(classify_mac_facts(facts), Channel::Homebrew);
    }

    #[test]
    fn stale_dmg_marker_for_another_bundle_path_is_unmanaged() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let data = probe_dir();
        write_marker(
            data.path(),
            "channel=dmg\nbundle=/Applications/Agent Usage Monitor.app\n",
        );
        let empty = [probe_dir().path().to_path_buf()];
        let facts = mac_facts(&exe, &empty, Some(data.path()), MacArch::Arm64);
        assert_eq!(facts.direct_install_evidence, Fact::Unknown);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
    }

    #[test]
    fn duplicate_and_conflicting_marker_files_are_unreadable_on_disk() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let bundle = macos_bundle_root(&exe).unwrap();
        let empty = [probe_dir().path().to_path_buf()];
        for text in [
            format!("channel=dmg\nchannel=dmg\nbundle={}\n", bundle.display()),
            format!(
                "channel=dmg\nchannel=homebrew\nbundle={}\n",
                bundle.display()
            ),
            format!("channel=dmg\nbundle={}\nbundle=/x.app\n", bundle.display()),
        ] {
            let data = probe_dir();
            write_marker(data.path(), &text);
            assert_eq!(
                read_install_marker(Some(data.path())),
                InstallMarker::Unreadable
            );
            let facts = mac_facts(&exe, &empty, Some(data.path()), MacArch::Arm64);
            assert_ne!(facts.direct_install_evidence, Fact::Yes);
            assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
        }
    }

    #[test]
    fn production_classification_keeps_macos_self_update_disabled_until_activation() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let bundle = macos_bundle_root(&exe).unwrap();
        let data = probe_dir();
        write_marker(data.path(), &marker_text(&bundle));
        let empty = [probe_dir().path().to_path_buf()];
        for arch in [MacArch::Intel, MacArch::Arm64] {
            let facts = mac_facts(&exe, &empty, Some(data.path()), arch);
            // A user-writable marker cannot establish DMG provenance.
            assert_eq!(facts.direct_install_evidence, Fact::Unknown);
            let production = classify(&mac_evidence(facts));
            assert_eq!(production, Channel::Unmanaged);
            assert!(!production.may_replace_files());
        }
    }

    #[test]
    fn macos_dmg_marker_is_not_independent_install_provenance() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let bundle = macos_bundle_root(&exe).unwrap();
        let caskroom = [probe_dir().path().to_path_buf()];
        let data = probe_dir();

        // No marker: a clean Caskroom is not evidence of a DMG install.
        let facts = mac_facts(&exe, &caskroom, Some(data.path()), MacArch::Arm64);
        assert_eq!(facts.homebrew_evidence, Fact::No);
        assert_eq!(facts.direct_install_evidence, Fact::Unknown);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);

        write_marker(data.path(), &marker_text(&bundle));
        let facts = mac_facts(&exe, &caskroom, Some(data.path()), MacArch::Arm64);
        assert_eq!(facts.bundle_is_app, Fact::Yes);
        assert_eq!(facts.bundle_id_matches, Fact::Yes);
        assert_eq!(facts.direct_install_evidence, Fact::Unknown);
        assert_eq!(facts.parent_writable, Fact::Yes);
        // Matching bundle path only proves the marker was copied with this
        // bundle; it does not prove how the bundle was installed.
        assert_eq!(facts.homebrew_evidence, Fact::No);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
        let facts = mac_facts(&exe, &caskroom, Some(data.path()), MacArch::Intel);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
    }

    #[test]
    fn custom_homebrew_prefix_and_appdir_without_a_marker_are_unmanaged() {
        // The cask was installed under a custom prefix and --appdir: the default
        // Caskroom folders are empty and the app lives in a writable folder.
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let empty_default_prefixes = [
            probe_dir().path().to_path_buf(),
            probe_dir().path().to_path_buf(),
        ];
        let data = probe_dir();
        for marker_dir in [None, Some(data.path())] {
            let facts = mac_facts(&exe, &empty_default_prefixes, marker_dir, MacArch::Arm64);
            assert_eq!(facts.homebrew_evidence, Fact::No);
            assert_ne!(facts.direct_install_evidence, Fact::Yes);
            assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
        }
    }

    #[test]
    fn contradictory_or_damaged_markers_never_prove_a_dmg_install() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let bundle = macos_bundle_root(&exe).unwrap();
        let caskroom = [probe_dir().path().to_path_buf()];
        let other = root.path().join("Other.app");
        let cases = [
            // The recorded bundle is another location (moved or copied app).
            (marker_text(&other), Channel::Unmanaged),
            // A Homebrew marker; a contradictory one is unreadable, never trusted.
            ("channel=homebrew\n".to_string(), Channel::Homebrew),
            (
                format!(
                    "channel=homebrew\nchannel=dmg\nbundle={}\n",
                    bundle.display()
                ),
                Channel::Unmanaged,
            ),
            // Malformed, partial, unknown channel, empty, binary.
            ("channel=dmg\n".to_string(), Channel::Unmanaged),
            ("channel=dmg\nbundle=\n".to_string(), Channel::Unmanaged),
            (
                "channel=pkg\nbundle=/Applications/X.app\n".to_string(),
                Channel::Unmanaged,
            ),
            (String::new(), Channel::Unmanaged),
            ("\u{1}\u{2}\u{3}".to_string(), Channel::Unmanaged),
            (
                "x".repeat(MAX_MARKER_BYTES as usize + 1),
                Channel::Unmanaged,
            ),
        ];
        for (text, expected) in cases {
            let data = probe_dir();
            write_marker(data.path(), &text);
            let facts = mac_facts(&exe, &caskroom, Some(data.path()), MacArch::Arm64);
            assert_eq!(classify_mac_facts(facts), expected, "{text:?}");
        }
        // A marker that is a directory is unreadable.
        let data = probe_dir();
        std::fs::create_dir(data.path().join(INSTALL_MARKER_FILE)).unwrap();
        let facts = mac_facts(&exe, &caskroom, Some(data.path()), MacArch::Arm64);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
    }

    #[test]
    fn homebrew_caskroom_evidence_is_decisive_even_with_a_dmg_marker() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let bundle = macos_bundle_root(&exe).unwrap();
        let caskroom = probe_dir();
        std::fs::create_dir_all(caskroom.path().join(HOMEBREW_CASK_TOKEN).join("0.4.1")).unwrap();
        let roots = [
            PathBuf::from("/nonexistent-root"),
            caskroom.path().to_path_buf(),
        ];
        let data = probe_dir();
        write_marker(data.path(), &marker_text(&bundle));
        let facts = mac_facts(&exe, &roots, Some(data.path()), MacArch::Arm64);
        assert_eq!(facts.homebrew_evidence, Fact::Yes);
        assert_eq!(facts.direct_install_evidence, Fact::Unknown);
        assert_eq!(classify_mac_facts(facts), Channel::Homebrew);
    }

    #[test]
    fn unreadable_caskroom_root_is_unknown_and_never_a_dmg() {
        let root = probe_dir();
        let exe = make_bundle(root.path(), &plist(MACOS_BUNDLE_ID));
        let bundle = macos_bundle_root(&exe).unwrap();
        let data = probe_dir();
        write_marker(data.path(), &marker_text(&bundle));
        // A file where a Caskroom folder is expected cannot be inspected reliably.
        let file = root.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let facts = mac_facts(&exe, &[file], Some(data.path()), MacArch::Arm64);
        assert_ne!(facts.homebrew_evidence, Fact::Yes);
        assert_eq!(homebrew_evidence(&[], &InstallMarker::Absent), Fact::No);
        assert_eq!(
            homebrew_evidence(&[], &InstallMarker::Unreadable),
            Fact::Unknown
        );
        assert_eq!(
            classify_mac_facts(MacFacts {
                homebrew_evidence: Fact::Unknown,
                ..facts
            }),
            Channel::Unmanaged
        );
    }

    #[test]
    fn marker_without_a_folder_is_absent() {
        let data = probe_dir();
        assert_eq!(
            read_install_marker(Some(data.path())),
            InstallMarker::Absent
        );
        assert_eq!(read_install_marker(None), InstallMarker::Absent);
    }

    #[test]
    fn foreign_bundles_and_loose_executables_are_unmanaged() {
        let root = probe_dir();
        let caskroom = [probe_dir().path().to_path_buf()];
        let foreign = make_bundle(root.path(), &plist("com.example.other"));
        let facts = mf(&foreign, &caskroom, MacArch::Arm64);
        assert_eq!(facts.bundle_id_matches, Fact::No);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);

        let binary_plist = probe_dir();
        let exe = make_bundle(binary_plist.path(), "bplist00\u{1}\u{2}");
        let facts = mf(&exe, &caskroom, MacArch::Arm64);
        assert_eq!(facts.bundle_id_matches, Fact::Unknown);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);

        let loose = root.path().join("agent-usage-monitor");
        std::fs::write(&loose, b"x").unwrap();
        let facts = mf(&loose, &caskroom, MacArch::Arm64);
        assert_eq!(facts.bundle_is_app, Fact::No);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
    }

    #[test]
    fn macos_location_rules_use_the_path() {
        let caskroom = [probe_dir().path().to_path_buf()];
        let facts = mf(
            Path::new(
                "/Volumes/AUM 0.4.1/Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor",
            ),
            &caskroom,
            MacArch::Arm64,
        );
        assert_eq!(facts.on_mounted_volume, Fact::Yes);
        assert_eq!(classify_mac_facts(facts), Channel::Unmanaged);
        let facts = mf(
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
    fn storage_health_blocks_every_unsafe_store() {
        let dir = probe_dir();
        let path = dir.path().join("settings.json");
        assert_eq!(storage_health(Path::new("")), StorageHealth::Unavailable);
        // First run: no file and not even the folder yet.
        assert_eq!(
            storage_health(&dir.path().join("new").join("deep").join("settings.json")),
            StorageHealth::Writable
        );
        assert_eq!(storage_health(&path), StorageHealth::Writable);
        crate::settings::save(&path, &AppSettings::default()).unwrap();
        assert_eq!(storage_health(&path), StorageHealth::Writable);
        // Damaged, truncated, wrong schema and hostile files.
        for bytes in [
            &b"{broken"[..],
            &b""[..],
            br#"{"schema_version":2}"#,
            br#"{"schema_version":1,"warning_threshold":5,"critical_threshold":50}"#,
        ] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(storage_health(&path), StorageHealth::Corrupt, "{bytes:?}");
        }
        // The settings path is a directory.
        let as_dir = dir.path().join("is-a-dir");
        std::fs::create_dir(&as_dir).unwrap();
        assert_eq!(storage_health(&as_dir), StorageHealth::Corrupt);
        // The folder cannot be used: its parent is a regular file.
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            storage_health(&file.join("settings.json")),
            StorageHealth::NotWritable
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_settings_folder_is_not_writable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = probe_dir();
        let folder = dir.path().join("ro");
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        let expected = if std::fs::File::create(folder.join("probe")).is_ok() {
            // Running with privileges that ignore permissions: nothing to assert.
            StorageHealth::Writable
        } else {
            StorageHealth::NotWritable
        };
        assert_eq!(storage_health(&folder.join("settings.json")), expected);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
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
