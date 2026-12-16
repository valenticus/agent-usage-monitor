//! Explicitly invoked, offline release document signer.
//!
//! This binary is feature-gated and is not part of the shipped application or
//! any CI workflow. Private keys are raw 32-byte Ed25519 seeds in owner-managed
//! offline files; only detached signatures are written by this tool.

use std::env;
#[cfg(unix)]
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use agent_usage_monitor_core::update::offline_signer::{
    sign_initial_key_status, sign_release_manifest, sign_rotated_key_status,
};
use agent_usage_monitor_core::update::trust::{KeyId, TrustChannel};
use ed25519_dalek::SigningKey;
#[cfg(unix)]
use zeroize::Zeroizing;

fn main() {
    if let Err(error) = run() {
        eprintln!("release signer failed: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("public-key") if args.len() == 2 || args.len() == 3 => {
            let key = load_signing_key(&args[1])?;
            let public = key.verifying_key().to_bytes();
            if let Some(output_path) = args.get(2) {
                write_new(output_path, &public)?;
            }
            let public_hex = public
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            println!("public_key={public_hex}");
            println!("key_id={}", KeyId::of_public_key(&public).as_str());
            Ok(())
        }
        Some("key-status")
            if args.get(1).map(String::as_str) == Some("bootstrap") && args.len() == 7 =>
        {
            let channel = parse_channel(&args[2])?;
            let key = load_signing_key(&args[3])?;
            let document = read_limited(&args[4], 16 * 1024)?;
            let expected_root_public = read_exact_key(&args[6])?;
            let signature = sign_initial_key_status(
                &document,
                &key,
                &expected_root_public,
                channel,
                now_unix()?,
            )
            .map_err(|error| error.to_string())?;
            drop(key);
            write_new(&args[5], &signature)
        }
        Some("key-status")
            if args.get(1).map(String::as_str) == Some("rotate") && args.len() == 10 =>
        {
            let channel = parse_channel(&args[2])?;
            let key = load_signing_key(&args[3])?;
            let document = read_limited(&args[4], 16 * 1024)?;
            let previous_document = read_limited(&args[6], 16 * 1024)?;
            let previous_signature = read_limited(&args[7], 256)?;
            let minimum_id = parse_statement_id(&args[8])?;
            let expected_root_public = read_exact_key(&args[9])?;
            let signature = sign_rotated_key_status(
                &document,
                &key,
                &expected_root_public,
                &previous_document,
                &previous_signature,
                minimum_id,
                channel,
                now_unix()?,
            )
            .map_err(|error| error.to_string())?;
            drop(key);
            write_new(&args[5], &signature)
        }
        Some("manifest") if args.len() == 10 => {
            let channel = parse_channel(&args[1])?;
            let key = load_signing_key(&args[2])?;
            let document = read_limited(&args[3], 64 * 1024)?;
            let status_document = read_limited(&args[5], 16 * 1024)?;
            let status_signature = read_limited(&args[6], 256)?;
            let root_public = read_exact_key(&args[7])?;
            let authoritative_status_id = parse_statement_id(&args[8])?;
            let minimum_id = parse_statement_id(&args[9])?;
            let signature = sign_release_manifest(
                &document,
                &key,
                &status_document,
                &status_signature,
                &root_public,
                authoritative_status_id,
                minimum_id,
                channel,
                now_unix()?,
            )
            .map_err(|error| error.to_string())?;
            drop(key);
            write_new(&args[4], &signature)
        }
        _ => Err(concat!(
            "usage:\n",
            "  release_signer public-key <private-seed-file> [public-key-output-file]\n",
            "  release_signer key-status bootstrap <production|test> <root-seed-file> ",
            "<key-status.json> <new-signature-file> <expected-root-public-key-file>\n",
            "  release_signer key-status rotate <production|test> <root-seed-file> ",
            "<key-status.json> <new-signature-file> <previous-status.json> ",
            "<previous-status.sig> <trusted-minimum-id> <expected-root-public-key-file>\n",
            "  release_signer manifest <production|test> <release-seed-file> ",
            "<release-manifest.json> <new-signature-file> <key-status.json> ",
            "<key-status.json.sig> <root-public-key-file> ",
            "<authoritative-status-id> <trusted-minimum-id>\n",
            "All key files are exactly 32 raw bytes. The output path must not exist."
        )
        .to_owned()),
    }
}

fn parse_statement_id(value: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .map_err(|_| "statement id must be an unsigned integer".to_owned())
}

fn parse_channel(value: &str) -> Result<TrustChannel, String> {
    match value {
        "production" => Ok(TrustChannel::Production),
        "test" => Ok(TrustChannel::Test),
        _ => Err("channel must be production or test".to_owned()),
    }
}

fn now_unix() -> Result<i64, String> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before the Unix epoch".to_owned())?
        .as_secs();
    i64::try_from(seconds).map_err(|_| "system time is out of range".to_owned())
}

#[cfg(unix)]
fn load_signing_key(path: &str) -> Result<SigningKey, String> {
    let path_metadata =
        fs::symlink_metadata(path).map_err(|_| "cannot inspect private-key file".to_owned())?;
    validate_private_key_metadata(&path_metadata, unsafe { libc::geteuid() })?;
    let mut options = OpenOptions::new();
    options.read(true);
    use std::os::unix::fs::OpenOptionsExt;
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = options
        .open(path)
        .map_err(|_| "cannot open private-key file".to_owned())?;
    let metadata = file
        .metadata()
        .map_err(|_| "cannot inspect private-key file".to_owned())?;
    validate_private_key_metadata(&metadata, unsafe { libc::geteuid() })?;
    let mut bytes = Zeroizing::new(Vec::with_capacity(32));
    Read::take(&mut file, 33)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read private-key file".to_owned())?;
    if bytes.len() != 32 {
        return Err("private-key file must contain exactly 32 bytes".to_owned());
    }
    let seed: Zeroizing<[u8; 32]> = Zeroizing::new(
        bytes
            .as_slice()
            .try_into()
            .map_err(|_| "private-key file must contain exactly 32 bytes".to_owned())?,
    );
    Ok(SigningKey::from_bytes(&seed))
}

#[cfg(unix)]
fn validate_private_key_metadata(
    metadata: &fs::Metadata,
    expected_uid: libc::uid_t,
) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if !metadata.is_file() {
        return Err("private-key file must be a regular file".to_owned());
    }
    if metadata.uid() != expected_uid {
        return Err("private-key file must be owned by the current user".to_owned());
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err("private-key file permissions must deny group and other access".to_owned());
    }
    if metadata.len() != 32 {
        return Err("private-key file must contain exactly 32 bytes".to_owned());
    }
    Ok(())
}

#[cfg(not(unix))]
fn load_signing_key(_path: &str) -> Result<SigningKey, String> {
    Err(
        "private-key signing is supported only on Unix until platform ACL checks are available"
            .to_owned(),
    )
}

fn read_exact_key(path: &str) -> Result<[u8; 32], String> {
    let bytes = read_limited(path, 32)?;
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| "root public-key file must contain exactly 32 bytes".to_owned())
}

fn read_limited(path: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|_| "cannot open input file".to_owned())?;
    let mut bytes = Vec::new();
    Read::take(&mut file, (limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read input file".to_owned())?;
    if bytes.len() > limit {
        return Err("input file exceeds its size limit".to_owned());
    }
    Ok(bytes)
}

fn write_new(path: &str, bytes: &[u8]) -> Result<(), String> {
    let output_path = Path::new(path);
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output_path)
        .map_err(|_| "cannot create signature output (it may already exist)".to_owned())?;
    if output
        .write_all(bytes)
        .and_then(|()| output.sync_all())
        .is_err()
    {
        return Err("cannot persist signature output; an incomplete file may remain".to_owned());
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod loader_tests {
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::Instant;

    use super::*;

    fn private_file(bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("seed");
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        (directory, path)
    }

    #[test]
    fn loads_valid_private_32_byte_key() {
        let seed = [0x5a; 32];
        let (_directory, path) = private_file(&seed);
        let loaded = load_signing_key(path.to_str().unwrap()).unwrap();
        assert_eq!(loaded.to_bytes(), seed);
    }

    #[test]
    fn rejects_group_or_other_permissions() {
        let (_directory, path) = private_file(&[0x5a; 32]);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load_signing_key(path.to_str().unwrap()).is_err());
    }

    #[test]
    fn rejects_metadata_for_another_owner_without_chown() {
        let (_directory, path) = private_file(&[0x5a; 32]);
        let metadata = fs::metadata(path).unwrap();
        let uid = unsafe { libc::geteuid() };
        assert_eq!(
            validate_private_key_metadata(&metadata, uid.wrapping_add(1)),
            Err("private-key file must be owned by the current user".to_owned())
        );
    }

    #[test]
    fn rejects_symbolic_link() {
        let (directory, target) = private_file(&[0x5a; 32]);
        let link = directory.path().join("link");
        symlink(target, &link).unwrap();
        assert!(load_signing_key(link.to_str().unwrap()).is_err());
    }

    #[test]
    fn rejects_fifo_without_blocking() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pipe");
        let path_c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path_c.as_ptr(), 0o600) }, 0);
        let start = Instant::now();
        assert!(load_signing_key(path.to_str().unwrap()).is_err());
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn rejects_short_and_oversized_key_files() {
        for bytes in [&[0x5a; 31][..], &[0x5a; 33][..]] {
            let (_directory, path) = private_file(bytes);
            assert!(load_signing_key(path.to_str().unwrap()).is_err());
        }
    }
}
