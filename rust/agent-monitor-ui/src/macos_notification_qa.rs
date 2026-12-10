//! Strict gate for the debug-only synthetic native-notification sequence.
//! This runs before settings, alert state, workers, or AppKit notification
//! initialization are touched.

use std::ffi::CStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const MARKER_NAME: &str = ".aum-notification-qa.json";

#[derive(Debug)]
pub(super) struct ValidatedProfile {
    pub settings_directory: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    schema: u32,
    token: String,
    profile: String,
    settings_directory: String,
    app_bundle: String,
    executable: String,
}

pub(super) fn validate(args: &[String]) -> Result<ValidatedProfile, &'static str> {
    let token = launcher_token(args)?;

    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
    let target_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target");
    let canonical_target =
        fs::canonicalize(target_dir).map_err(|_| "Cargo target directory is unavailable")?;
    let owner = owner_home()?;
    let bundle = canonical_target.join("macos-qa-bundle/Agent Usage Monitor.app");
    let executable = bundle.join("Contents/MacOS/agent-usage-monitor");
    let current_executable =
        std::env::current_exe().map_err(|_| "running executable is unavailable")?;
    validate_profile(
        &home,
        token,
        &canonical_target,
        &owner,
        &current_executable,
        &bundle,
        &executable,
    )
}

fn launcher_token(args: &[String]) -> Result<&str, &'static str> {
    let tokens: Vec<_> = args
        .iter()
        .filter_map(|arg| arg.strip_prefix("--qa-notification-sequence-token="))
        .collect();
    if tokens.len() != 1
        || tokens[0].len() != 64
        || !tokens[0].bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("a single launcher-generated token is required");
    }
    Ok(tokens[0])
}

fn validate_profile(
    home: &Path,
    token: &str,
    canonical_target: &Path,
    owner_home: &Path,
    current_executable: &Path,
    bundle: &Path,
    executable: &Path,
) -> Result<ValidatedProfile, &'static str> {
    if !home.is_absolute() || has_symlink_component(home)? {
        return Err("profile path is not a safe absolute directory");
    }
    let canonical_home = fs::canonicalize(home).map_err(|_| "profile does not exist")?;
    let profile_metadata =
        fs::symlink_metadata(home).map_err(|_| "profile metadata is unavailable")?;
    if profile_metadata.uid() != unsafe { libc::getuid() } || profile_metadata.mode() & 0o077 != 0 {
        return Err("profile must be owned by this user and inaccessible to group/others");
    }
    if canonical_home.parent() != Some(canonical_target)
        || !canonical_home
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("macos-notifications-qa."))
    {
        return Err("profile is outside the approved synthetic QA directory");
    }
    if canonical_home == owner_home {
        return Err("the real owner profile is forbidden");
    }

    let settings = home.join("Library/Application Support/Agent Usage Monitor");
    if has_symlink_component(&settings)? || !settings.is_dir() {
        return Err("canonical settings directory is missing or redirected by a symlink");
    }
    let canonical_settings =
        fs::canonicalize(&settings).map_err(|_| "settings directory cannot be canonicalized")?;
    if canonical_settings != canonical_home.join("Library/Application Support/Agent Usage Monitor")
    {
        return Err("settings directory does not belong to the isolated profile");
    }
    let settings_file = settings.join("settings.json");
    let settings_metadata =
        fs::symlink_metadata(&settings_file).map_err(|_| "synthetic settings file is missing")?;
    if settings_metadata.file_type().is_symlink()
        || !settings_metadata.is_file()
        || settings_metadata.uid() != unsafe { libc::getuid() }
        || settings_metadata.mode() & 0o077 != 0
    {
        return Err("synthetic settings file is unsafe or redirected by a symlink");
    }

    let marker_path = home.join(MARKER_NAME);
    let marker_metadata =
        fs::symlink_metadata(&marker_path).map_err(|_| "approved launcher marker is missing")?;
    if marker_metadata.file_type().is_symlink()
        || !marker_metadata.is_file()
        || marker_metadata.uid() != unsafe { libc::getuid() }
        || marker_metadata.mode() & 0o077 != 0
    {
        return Err("launcher marker must not be a symlink");
    }
    let marker: Marker = serde_json::from_slice(
        &fs::read(&marker_path).map_err(|_| "approved launcher marker cannot be read")?,
    )
    .map_err(|_| "approved launcher marker is invalid")?;
    if marker.schema != 1 || marker.token != token {
        return Err("launcher marker token or schema does not match");
    }

    let bundle = bundle.to_path_buf();
    let executable = executable.to_path_buf();
    if has_symlink_component(&bundle)?
        || has_symlink_component(&executable)?
        || !bundle.is_dir()
        || !executable.is_file()
    {
        return Err("QA bundle or executable is missing or redirected by a symlink");
    }
    let current_executable = fs::canonicalize(current_executable)
        .map_err(|_| "running executable cannot be canonicalized")?;
    if marker.profile != canonical_home.to_string_lossy()
        || marker.settings_directory != canonical_settings.to_string_lossy()
        || marker.app_bundle
            != fs::canonicalize(&bundle)
                .map_err(|_| "QA bundle is unavailable")?
                .to_string_lossy()
        || marker.executable
            != fs::canonicalize(&executable)
                .map_err(|_| "QA executable is unavailable")?
                .to_string_lossy()
        || fs::canonicalize(current_executable)
            .map_err(|_| "running executable cannot be canonicalized")?
            != Path::new(&marker.executable)
    {
        return Err("launcher marker does not identify this isolated QA bundle and profile");
    }
    Ok(ValidatedProfile {
        settings_directory: canonical_settings,
    })
}

fn has_symlink_component(path: &Path) -> Result<bool, &'static str> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Ok(true),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("profile path cannot be inspected safely"),
        }
    }
    Ok(false)
}

fn owner_home() -> Result<PathBuf, &'static str> {
    // getpwuid_r avoids relying on HOME, which is intentionally redirected for
    // the QA app and could otherwise be used to disguise the owner's profile.
    let uid = unsafe { libc::getuid() };
    let mut record = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut buffer = vec![0_u8; 16 * 1024];
    let mut result = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwuid_r(
            uid,
            record.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() {
        return Err("cannot determine the real owner home directory");
    }
    let record = unsafe { record.assume_init() };
    if record.pw_dir.is_null() {
        return Err("owner home directory is unavailable");
    }
    let path = unsafe { CStr::from_ptr(record.pw_dir) }
        .to_str()
        .map_err(|_| "owner home directory is not valid UTF-8")?;
    let owner =
        fs::canonicalize(path).map_err(|_| "owner home directory cannot be canonicalized")?;
    Ok(owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _temp: tempfile::TempDir,
        target: PathBuf,
        profile: PathBuf,
        owner: PathBuf,
        bundle: PathBuf,
        executable: PathBuf,
        settings: PathBuf,
        token: String,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let target = root.join("target");
            fs::create_dir(&target).unwrap();
            let profile = target.join("macos-notifications-qa.fixture");
            fs::create_dir(&profile).unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&profile, fs::Permissions::from_mode(0o700)).unwrap();
            let settings = profile.join("Library/Application Support/Agent Usage Monitor");
            fs::create_dir_all(&settings).unwrap();
            let settings_path = settings.join("settings.json");
            fs::write(&settings_path, b"{}\n").unwrap();
            fs::set_permissions(settings_path, fs::Permissions::from_mode(0o600)).unwrap();
            let bundle = target.join("macos-qa-bundle/Agent Usage Monitor.app");
            let executable = bundle.join("Contents/MacOS/agent-usage-monitor");
            fs::create_dir_all(executable.parent().unwrap()).unwrap();
            fs::write(&executable, b"synthetic executable").unwrap();
            let owner = root.join("real-owner-home");
            fs::create_dir(&owner).unwrap();
            let token = "ab".repeat(32);
            let fixture = Self {
                _temp: temp,
                target,
                profile,
                owner,
                bundle,
                executable,
                settings,
                token,
            };
            fixture.write_marker();
            fixture
        }

        fn write_marker(&self) {
            use std::os::unix::fs::PermissionsExt;
            let marker = Marker {
                schema: 1,
                token: self.token.clone(),
                profile: fs::canonicalize(&self.profile)
                    .unwrap()
                    .to_string_lossy()
                    .into(),
                settings_directory: fs::canonicalize(&self.settings)
                    .unwrap()
                    .to_string_lossy()
                    .into(),
                app_bundle: fs::canonicalize(&self.bundle)
                    .unwrap()
                    .to_string_lossy()
                    .into(),
                executable: fs::canonicalize(&self.executable)
                    .unwrap()
                    .to_string_lossy()
                    .into(),
            };
            let marker_path = self.profile.join(MARKER_NAME);
            fs::write(&marker_path, serde_json::to_vec(&marker).unwrap()).unwrap();
            fs::set_permissions(marker_path, fs::Permissions::from_mode(0o600)).unwrap();
        }

        fn validate(&self, profile: &Path) -> Result<ValidatedProfile, &'static str> {
            validate_profile(
                profile,
                &self.token,
                &self.target,
                &self.owner,
                &self.executable,
                &self.bundle,
                &self.executable,
            )
        }
    }

    #[test]
    fn approved_isolated_profile_with_valid_launcher_marker_is_accepted() {
        let fixture = Fixture::new();
        assert_eq!(
            fixture
                .validate(&fixture.profile)
                .unwrap()
                .settings_directory,
            fixture.settings
        );
    }

    #[test]
    fn launcher_token_is_required_exactly_once_and_must_be_hex() {
        let valid = format!("--qa-notification-sequence-token={}", "ab".repeat(32));
        assert_eq!(
            launcher_token(std::slice::from_ref(&valid)).unwrap(),
            "ab".repeat(32)
        );
        assert!(launcher_token(&[]).is_err());
        assert!(launcher_token(&["--qa-notification-sequence-token=short".into()]).is_err());
        assert!(
            launcher_token(&[
                valid.clone(),
                "--qa-notification-sequence-token=".to_owned() + &"cd".repeat(32),
            ])
            .is_err()
        );
        assert!(
            launcher_token(&["--qa-notification-sequence-token=".to_owned() + &"gg".repeat(32)])
                .is_err()
        );
    }

    #[test]
    fn owner_profile_outside_qa_root_and_missing_marker_are_rejected() {
        let fixture = Fixture::new();
        assert_eq!(
            validate_profile(
                &fixture.profile,
                &fixture.token,
                &fixture.target,
                &fixture.profile,
                &fixture.executable,
                &fixture.bundle,
                &fixture.executable,
            )
            .unwrap_err(),
            "the real owner profile is forbidden"
        );
        assert!(fixture.validate(&fixture.owner).is_err());
        let other = fixture.target.join("unrelated-profile");
        fs::create_dir(&other).unwrap();
        assert!(fixture.validate(&other).is_err());
        fs::remove_file(fixture.profile.join(MARKER_NAME)).unwrap();
        assert_eq!(
            fixture.validate(&fixture.profile).unwrap_err(),
            "approved launcher marker is missing"
        );
    }

    #[test]
    fn marker_token_bundle_and_settings_redirection_are_rejected() {
        let fixture = Fixture::new();
        let mut marker: Marker =
            serde_json::from_slice(&fs::read(fixture.profile.join(MARKER_NAME)).unwrap()).unwrap();
        marker.token = "cd".repeat(32);
        fs::write(
            fixture.profile.join(MARKER_NAME),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        assert_eq!(
            fixture.validate(&fixture.profile).unwrap_err(),
            "launcher marker token or schema does not match"
        );

        fixture.write_marker();
        fs::remove_dir_all(&fixture.settings).unwrap();
        let redirect = fs::canonicalize(fixture._temp.path())
            .unwrap()
            .join("redirect");
        fs::create_dir(&redirect).unwrap();
        std::os::unix::fs::symlink(&redirect, &fixture.settings).unwrap();
        assert_eq!(
            fixture.validate(&fixture.profile).unwrap_err(),
            "canonical settings directory is missing or redirected by a symlink"
        );
    }

    #[test]
    fn symlinked_qa_bundle_is_rejected() {
        let fixture = Fixture::new();
        let bundle_link = fixture.target.join("bundle-link.app");
        std::os::unix::fs::symlink(&fixture.bundle, &bundle_link).unwrap();
        assert_eq!(
            validate_profile(
                &fixture.profile,
                &fixture.token,
                &fixture.target,
                &fixture.owner,
                &fixture.executable,
                &bundle_link,
                &fixture.executable,
            )
            .unwrap_err(),
            "QA bundle or executable is missing or redirected by a symlink"
        );
    }

    #[test]
    fn symlinked_profile_or_settings_component_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("redirect");
        std::os::unix::fs::symlink(temp.path(), &link).unwrap();
        assert!(has_symlink_component(&link).unwrap());
    }
}
