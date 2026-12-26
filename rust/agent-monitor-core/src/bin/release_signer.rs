//! Explicitly invoked, offline release document signer.
//!
//! This binary is feature-gated and is not part of the shipped application. CI
//! only builds and tests it with throw-away test keys; it never signs anything
//! there. A private key is a 32-byte Ed25519 seed held in an
//! owner-managed offline file, in one of two forms:
//!
//! * an **age passphrase-encrypted** seed (`age -p` / `rage -p` format, binary
//!   or armored), accepted on Windows, macOS and Linux. The passphrase is typed
//!   hidden into the terminal (never an argument, the environment or a pipe) and
//!   the seed is decrypted only in memory;
//! * a **raw** 32-byte seed, accepted on Unix only (legacy files on encrypted
//!   volumes, and the input of `seed-encrypt`). Raw seeds are refused on
//!   Windows.
//!
//! Only detached signatures and, for `seed-encrypt`, an encrypted seed file are
//! written; plaintext seeds are never written anywhere.

use std::env;
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use age::secrecy::{ExposeSecret, SecretString};
use agent_usage_monitor_core::update::offline_signer::{
    sign_initial_key_status, sign_release_manifest, sign_rotated_key_status,
};
use agent_usage_monitor_core::update::seed_age::{
    ENCRYPT_WORK_FACTOR, MAX_SEED_FILE_BYTES, SEED_LEN, decrypt_seed, encrypt_seed, looks_like_age,
};
use agent_usage_monitor_core::update::trust::{KeyId, TrustChannel};
use ed25519_dalek::SigningKey;
use zeroize::Zeroizing;

/// Raw seed files are legacy material and exist only on Unix.
const RAW_SEED_ALLOWED: bool = cfg!(unix);

/// Where a passphrase comes from. Production has exactly one source: a hidden
/// prompt on the controlling terminal.
trait PassphraseSource {
    fn passphrase(&mut self, prompt: &str) -> Result<SecretString, String>;
}

struct Terminal;

impl PassphraseSource for Terminal {
    fn passphrase(&mut self, prompt: &str) -> Result<SecretString, String> {
        // `/dev/tty` on Unix and `CONIN$` on Windows, echo off. Not stdin, so a
        // pipe or a redirect can never supply it.
        rpassword::prompt_password(prompt)
            .map(SecretString::from)
            .map_err(|_| {
                "cannot read the passphrase: a terminal is required (it is never taken from \
             arguments, the environment or a pipe)"
                    .to_owned()
            })
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("release signer failed: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    run_with_args(&args, &mut Terminal)
}

/// Shared command path so end-to-end tests exercise the same argument handling,
/// file writes and signing code while supplying disposable passphrases without
/// weakening the production terminal-only passphrase source.
fn run_with_args(args: &[String], passphrases: &mut dyn PassphraseSource) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("public-key") if args.len() == 2 || args.len() == 3 => {
            let key = load_signing_key_with(&args[1], passphrases)?;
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
            let key = load_signing_key_with(&args[3], passphrases)?;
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
            let key = load_signing_key_with(&args[3], passphrases)?;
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
            let key = load_signing_key_with(&args[2], passphrases)?;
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
        Some("seed-encrypt") if args.len() == 4 => seed_encrypt(
            &args[1],
            &args[2],
            &args[3],
            passphrases,
            ENCRYPT_WORK_FACTOR,
        ),
        _ => Err(concat!(
            "usage:\n",
            "  release_signer public-key <private-seed-file> [public-key-output-file]\n",
            "  release_signer seed-encrypt <raw-seed-file> <new-encrypted-seed-file> ",
            "<expected-public-key-file>   (Unix only; migrates a raw seed to age format)\n",
            "  release_signer key-status bootstrap <production|test> <root-seed-file> ",
            "<key-status.json> <new-signature-file> <expected-root-public-key-file>\n",
            "  release_signer key-status rotate <production|test> <root-seed-file> ",
            "<key-status.json> <new-signature-file> <previous-status.json> ",
            "<previous-status.sig> <trusted-minimum-id> <expected-root-public-key-file>\n",
            "  release_signer manifest <production|test> <release-seed-file> ",
            "<release-manifest.json> <new-signature-file> <key-status.json> ",
            "<key-status.json.sig> <root-public-key-file> ",
            "<authoritative-status-id> <trusted-minimum-id>\n",
            "A <...-seed-file> is an age passphrase-encrypted seed (the passphrase is typed ",
            "hidden into the terminal) or, on Unix only, a raw 32-byte seed. Public-key ",
            "files are exactly 32 raw bytes. The output path must not exist."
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

#[cfg(all(test, unix))]
fn load_signing_key(path: &str) -> Result<SigningKey, String> {
    load_signing_key_with(path, &mut Terminal)
}

/// Reads a private-key file and returns the signing key. Nothing is written;
/// decrypted bytes live only in zeroizing buffers.
fn load_signing_key_with(
    path: &str,
    source: &mut dyn PassphraseSource,
) -> Result<SigningKey, String> {
    key_from_file(read_key_file(path)?, source)
}

fn key_from_file(file: KeyFile, source: &mut dyn PassphraseSource) -> Result<SigningKey, String> {
    match file {
        KeyFile::Raw(seed) => Ok(SigningKey::from_bytes(&seed)),
        KeyFile::Age(bytes) => {
            let passphrase = source.passphrase("Passphrase for the encrypted private key: ")?;
            let seed = decrypt_seed(&bytes, passphrase).map_err(|error| error.to_string())?;
            Ok(SigningKey::from_bytes(&seed))
        }
    }
}

/// A key file after it was read and checked under the rules of its own kind.
enum KeyFile {
    /// A raw 32-byte seed that passed every raw-seed rule (Unix only).
    Raw(Zeroizing<[u8; SEED_LEN]>),
    /// An age file; its secrecy and authenticity rest on the age format.
    Age(Zeroizing<Vec<u8>>),
}

/// Opens a key file once. The file is never inspected by path: every later
/// check uses this open handle, so replacing the path (or a symlink) after the
/// open cannot change what is checked or read.
fn read_key_file(path: &str) -> Result<KeyFile, String> {
    read_key_file_from(open_key_file(path)?)
}

/// Everything after the open, on the handle only (separate so tests can swap the path in between).
fn read_key_file_from(mut file: File) -> Result<KeyFile, String> {
    let before = file
        .metadata()
        .map_err(|_| "cannot inspect private-key file".to_owned())?;
    // Rules shared by both kinds: a regular file of bounded size.
    require_regular_bounded(&before)?;
    let bytes = read_key_bytes(&mut file)?;
    let after = file
        .metadata()
        .map_err(|_| "cannot inspect private-key file".to_owned())?;
    if !same_file_state(&before, &after) {
        return Err("private-key file changed while it was being read".to_owned());
    }
    // The kind is decided from the bytes that were read from this handle.
    let raw_rules = if looks_like_age(&bytes) {
        Ok(())
    } else {
        raw_seed_rules(&after)
    };
    classify_key_bytes(bytes, raw_rules)
}

/// Platform-independent decision. `raw_rules` is the outcome of the raw-seed
/// rules on the opened handle; it is looked at only for a file that is not
/// age, so an age file never needs Unix ownership or permission bits (they are
/// meaningless on exFAT, FAT, SMB or a Windows volume) and a raw seed can never
/// be accepted through the age path: an age file must decrypt and
/// authenticate, and a failed decryption never falls back to raw.
fn classify_key_bytes(
    bytes: Zeroizing<Vec<u8>>,
    raw_rules: Result<(), String>,
) -> Result<KeyFile, String> {
    if looks_like_age(&bytes) {
        return Ok(KeyFile::Age(bytes));
    }
    raw_rules?;
    let seed: Zeroizing<[u8; SEED_LEN]> = Zeroizing::new(
        bytes
            .as_slice()
            .try_into()
            .map_err(|_| "private-key file must contain exactly 32 bytes".to_owned())?,
    );
    Ok(KeyFile::Raw(seed))
}

fn read_key_bytes(file: &mut File) -> Result<Zeroizing<Vec<u8>>, String> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(SEED_LEN));
    Read::take(file, MAX_SEED_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read private-key file".to_owned())?;
    if bytes.len() > MAX_SEED_FILE_BYTES {
        return Err("private-key file exceeds its size limit".to_owned());
    }
    Ok(bytes)
}

fn require_regular_bounded(metadata: &fs::Metadata) -> Result<(), String> {
    if !metadata.is_file() {
        return Err("private-key file must be a regular file".to_owned());
    }
    // A raw seed is 32 bytes; an age-encrypted seed is a few hundred.
    if metadata.len() == 0 || metadata.len() > MAX_SEED_FILE_BYTES as u64 {
        return Err(
            "private-key file must be a 32-byte seed or an age-encrypted seed (at most 4096 bytes)"
                .to_owned(),
        );
    }
    Ok(())
}

/// Unix: open without following a final symlink and without blocking on a
/// FIFO or device. The handle, not the path, is checked afterwards.
#[cfg(unix)]
fn open_key_file(path: &str) -> Result<File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| "cannot open private-key file".to_owned())
}

/// Windows: open the link itself rather than its target; a reparse point
/// (symlink, junction) is then visible in the handle's attributes and refused.
#[cfg(not(unix))]
fn open_key_file(path: &str) -> Result<File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| "cannot open private-key file".to_owned())?;
    let metadata = file
        .metadata()
        .map_err(|_| "cannot inspect private-key file".to_owned())?;
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("private-key file must be a regular file".to_owned());
        }
    }
    Ok(file)
}

/// The file must be the same before and after it was read: same object, size,
/// modification time and (Unix) mode, owner and change time.
#[cfg(unix)]
fn same_file_state(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (
        before.dev(),
        before.ino(),
        before.len(),
        before.mode(),
        before.uid(),
    ) == (
        after.dev(),
        after.ino(),
        after.len(),
        after.mode(),
        after.uid(),
    ) && (
        before.mtime(),
        before.mtime_nsec(),
        before.ctime(),
        before.ctime_nsec(),
    ) == (
        after.mtime(),
        after.mtime_nsec(),
        after.ctime(),
        after.ctime_nsec(),
    )
}

#[cfg(not(unix))]
fn same_file_state(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    before.len() == after.len() && before.modified().ok() == after.modified().ok()
}

/// Rules for a RAW seed, applied to the open handle's metadata (Unix): a
/// regular file owned by the current user whose mode denies group and other.
#[cfg(unix)]
fn raw_seed_rules(metadata: &fs::Metadata) -> Result<(), String> {
    validate_private_key_metadata(metadata, unsafe { libc::geteuid() })
}

/// Windows never accepts a raw seed.
#[cfg(not(unix))]
fn raw_seed_rules(_metadata: &fs::Metadata) -> Result<(), String> {
    Err(concat!(
        "unencrypted private-key files are not allowed on this platform; ",
        "use an age passphrase-encrypted seed (see docs/update-key-management.md)"
    )
    .to_owned())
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
    Ok(())
}

/// Migration of a raw seed to an age passphrase-encrypted seed, keeping the
/// key (and so its key ID) unchanged. Reads the raw seed with the strict Unix
/// loader; Windows never reads a plaintext seed.
fn seed_encrypt(
    input: &str,
    output: &str,
    expected_public_path: &str,
    source: &mut dyn PassphraseSource,
    work_factor: u8,
) -> Result<(), String> {
    if !RAW_SEED_ALLOWED {
        return Err(
            "seed-encrypt reads a raw seed and runs only where raw seeds already live (Unix)"
                .to_owned(),
        );
    }
    // The input must be a raw seed that passed every raw-seed rule; an age file is not
    // accepted here (nothing to migrate) and is never re-read under looser rules.
    let seed = match read_key_file(input)? {
        KeyFile::Raw(seed) => seed,
        KeyFile::Age(_) => return Err("the input is already an encrypted seed".to_owned()),
    };
    let expected = read_exact_key(expected_public_path)?;
    encrypt_seed_to_file(&seed, output, &expected, source, work_factor)
}

/// The platform-neutral part of the migration: confirm the key, encrypt, write
/// a new owner-only file, read it back and prove it decrypts to the same seed.
fn encrypt_seed_to_file(
    seed: &[u8; SEED_LEN],
    output: &str,
    expected_public: &[u8; 32],
    source: &mut dyn PassphraseSource,
    work_factor: u8,
) -> Result<(), String> {
    let key = SigningKey::from_bytes(seed);
    let public = key.verifying_key().to_bytes();
    drop(key);
    if &public != expected_public {
        return Err(
            "the seed's public key does not match the expected public-key file; nothing written"
                .to_owned(),
        );
    }
    let passphrase = source.passphrase("New passphrase (at least 12 characters): ")?;
    let again = source.passphrase("Repeat the passphrase: ")?;
    if passphrase.expose_secret() != again.expose_secret() {
        return Err("the two passphrases differ; nothing written".to_owned());
    }
    drop(again);
    let encrypted =
        encrypt_seed(seed, passphrase.clone(), work_factor).map_err(|error| error.to_string())?;
    write_new_private(output, &encrypted)?;
    // Prove the file on disk, not the buffer: read it back and decrypt it.
    // The output is an age file: read under the age rules only (no Unix owner or mode, so
    // a volume without Unix permissions such as exFAT works), and it must authenticate.
    let verified = match read_key_file(output) {
        Ok(KeyFile::Age(bytes)) => decrypt_seed(&bytes, passphrase)
            .map_err(|error| error.to_string())
            .map(|decrypted| *decrypted == *seed && public_of(&decrypted) == public),
        Ok(KeyFile::Raw(_)) => Err("read back a non-age file".to_owned()),
        Err(error) => Err(error),
    };
    if !matches!(verified, Ok(true)) {
        let _ = fs::remove_file(output);
        return Err(
            "read-back verification of the encrypted file failed; it was removed".to_owned(),
        );
    }
    let hex: String = public.iter().map(|byte| format!("{byte:02x}")).collect();
    println!("public_key={hex}");
    println!("key_id={}", KeyId::of_public_key(&public).as_str());
    println!("encrypted_seed={output}");
    println!("verified=decrypts to the same key");
    Ok(())
}

fn public_of(seed: &[u8; SEED_LEN]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// Creates a new file readable by its owner only (never replaces one).
fn write_new_private(path: &str, bytes: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options
        .open(path)
        .map_err(|_| "cannot create the encrypted seed file (it may already exist)".to_owned())?;
    output
        .write_all(bytes)
        .and_then(|()| output.sync_all())
        .map_err(|_| {
            let _ = fs::remove_file(path);
            "cannot persist the encrypted seed file; it was removed".to_owned()
        })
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

#[cfg(test)]
mod age_tests {
    use agent_usage_monitor_core::update::seed_age::{MIN_PASSPHRASE_CHARS, SeedFileError};
    use ed25519_dalek::Signer;

    use super::*;

    /// Cheap scrypt cost for tests; the file format is identical.
    const FAST: u8 = 10;
    const PASS: &str = "correct horse battery staple";
    const SEED: [u8; 32] = [0x5a; 32];

    /// A scripted terminal: hands out the given passphrases in order and counts prompts.
    struct Scripted {
        answers: Vec<&'static str>,
        prompts: Vec<String>,
    }

    impl Scripted {
        fn new(answers: &[&'static str]) -> Self {
            Scripted {
                answers: answers.to_vec(),
                prompts: Vec::new(),
            }
        }
    }

    impl PassphraseSource for Scripted {
        fn passphrase(&mut self, prompt: &str) -> Result<SecretString, String> {
            self.prompts.push(prompt.to_owned());
            if self.answers.is_empty() {
                return Err("no terminal".to_owned());
            }
            Ok(SecretString::from(self.answers.remove(0).to_owned()))
        }
    }

    /// The decision on key-file bytes with the raw-seed rules passing or failing.
    fn key_from_bytes(
        bytes: &[u8],
        raw_allowed: bool,
        source: &mut dyn PassphraseSource,
    ) -> Result<SigningKey, String> {
        let raw_rules = if raw_allowed {
            Ok(())
        } else {
            Err("unencrypted private-key files are not allowed on this platform".to_owned())
        };
        key_from_file(
            classify_key_bytes(Zeroizing::new(bytes.to_vec()), raw_rules)?,
            source,
        )
    }

    fn public_of_seed(seed: &[u8; 32]) -> [u8; 32] {
        SigningKey::from_bytes(seed).verifying_key().to_bytes()
    }

    fn encrypted() -> Vec<u8> {
        encrypt_seed(&SEED, SecretString::from(PASS.to_owned()), FAST).unwrap()
    }

    #[test]
    fn command_flow_public_key_rotate_manifest_and_verify_uses_only_disposable_age_keys() {
        use agent_usage_monitor_core::update::{
            TrustAnchors, TrustChannel, TrustState, verify_key_status, verify_manifest,
        };
        use serde_json::json;

        const RELEASE_SEED: [u8; 32] = [0x6b; 32];
        let directory = temp_dir();
        let root_seed_file = directory.path().join("test-root.seed.age");
        let release_seed_file = directory.path().join("test-release.seed.age");
        fs::write(&root_seed_file, encrypted()).unwrap();
        fs::write(
            &release_seed_file,
            encrypt_seed(&RELEASE_SEED, SecretString::from(PASS.to_owned()), FAST).unwrap(),
        )
        .unwrap();

        let root_public_file = directory.path().join("test-root.pub");
        let release_public_file = directory.path().join("test-release.pub");
        run_with_args(
            &[
                "public-key".to_owned(),
                root_seed_file.to_string_lossy().into_owned(),
                root_public_file.to_string_lossy().into_owned(),
            ],
            &mut Scripted::new(&[PASS]),
        )
        .unwrap();
        run_with_args(
            &[
                "public-key".to_owned(),
                release_seed_file.to_string_lossy().into_owned(),
                release_public_file.to_string_lossy().into_owned(),
            ],
            &mut Scripted::new(&[PASS]),
        )
        .unwrap();
        let root_public: [u8; 32] = fs::read(&root_public_file).unwrap().try_into().unwrap();
        let release_public: [u8; 32] = fs::read(&release_public_file).unwrap().try_into().unwrap();
        let root_id = KeyId::of_public_key(&root_public);
        let release_id = KeyId::of_public_key(&release_public);
        assert_ne!(root_id.as_str(), release_id.as_str());

        let now = now_unix().unwrap();
        let previous_status = serde_json::to_vec(&json!({
            "schema": 1,
            "channel": "test",
            "statement_id": 1,
            "issued_at": now - 120,
            "valid_until": now + 86_400,
            "release_keys": [{
                "key_id": release_id.as_str(),
                "public_key": release_public.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "not_before": now - 120
            }],
            "revoked_key_ids": [],
            "version_ceiling": "0.5.2",
            "sequence_floor": 0,
            "sequence_ceiling": 3
        }))
        .unwrap();
        let previous_signature = sign_initial_key_status(
            &previous_status,
            &SigningKey::from_bytes(&SEED),
            &root_public,
            TrustChannel::Test,
            now,
        )
        .unwrap();
        let previous_status_file = directory.path().join("previous-key-status.json");
        let previous_signature_file = directory.path().join("previous-key-status.json.sig");
        fs::write(&previous_status_file, previous_status).unwrap();
        fs::write(&previous_signature_file, previous_signature).unwrap();

        let current_status = serde_json::to_vec(&json!({
            "schema": 1,
            "channel": "test",
            "statement_id": 2,
            "issued_at": now - 60,
            "valid_until": now + 86_400,
            "release_keys": [{
                "key_id": release_id.as_str(),
                "public_key": release_public.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "not_before": now - 60
            }],
            "revoked_key_ids": [],
            "version_ceiling": "0.5.2",
            "sequence_floor": 0,
            "sequence_ceiling": 3
        }))
        .unwrap();
        let current_status_file = directory.path().join("key-status.json");
        let current_signature_file = directory.path().join("key-status.json.sig");
        fs::write(&current_status_file, current_status).unwrap();
        run_with_args(
            &[
                "key-status".to_owned(),
                "rotate".to_owned(),
                "test".to_owned(),
                root_seed_file.to_string_lossy().into_owned(),
                current_status_file.to_string_lossy().into_owned(),
                current_signature_file.to_string_lossy().into_owned(),
                previous_status_file.to_string_lossy().into_owned(),
                previous_signature_file.to_string_lossy().into_owned(),
                "1".to_owned(),
                root_public_file.to_string_lossy().into_owned(),
            ],
            &mut Scripted::new(&[PASS]),
        )
        .unwrap();

        let manifest_file = directory.path().join("release-manifest.json");
        let manifest_signature_file = directory.path().join("release-manifest.json.sig");
        fs::write(
            &manifest_file,
            serde_json::to_vec(&json!({
                "schema": 1,
                "channel": "test",
                "key_id": release_id.as_str(),
                "key_status_id": 2,
                "version": "0.5.2",
                "sequence": 2,
                "published_at": now,
                "artifacts": [{
                    "platform": "windows",
                    "arch": "x86_64",
                    "distribution": "portable",
                    "name": "AUM-test-0.5.2.zip",
                    "url": "https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AUM-test-0.5.2.zip",
                    "size": 1,
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
                }],
                "revoked_versions": []
            }))
            .unwrap(),
        )
        .unwrap();
        run_with_args(
            &[
                "manifest".to_owned(),
                "test".to_owned(),
                release_seed_file.to_string_lossy().into_owned(),
                manifest_file.to_string_lossy().into_owned(),
                manifest_signature_file.to_string_lossy().into_owned(),
                current_status_file.to_string_lossy().into_owned(),
                current_signature_file.to_string_lossy().into_owned(),
                root_public_file.to_string_lossy().into_owned(),
                "2".to_owned(),
                "2".to_owned(),
            ],
            &mut Scripted::new(&[PASS]),
        )
        .unwrap();

        let anchors = TrustAnchors::offline_signing(TrustChannel::Test, &[root_public]);
        let verified_status = verify_key_status(
            &fs::read(&current_status_file).unwrap(),
            &fs::read(&current_signature_file).unwrap(),
            &anchors,
            now,
            &TrustState::default(),
        )
        .unwrap();
        assert_eq!(verified_status.status().statement_id, 2);
        let verified_manifest = verify_manifest(
            &fs::read(&manifest_file).unwrap(),
            &fs::read(&manifest_signature_file).unwrap(),
            &verified_status,
            &anchors,
            now,
        )
        .unwrap();
        assert_eq!(verified_manifest.manifest().version.to_string(), "0.5.2");
        assert_eq!(verified_manifest.manifest().sequence, 2);

        let wrong_password = run_with_args(
            &[
                "public-key".to_owned(),
                release_seed_file.to_string_lossy().into_owned(),
            ],
            &mut Scripted::new(&["incorrect disposable test passphrase"]),
        )
        .unwrap_err();
        assert!(
            wrong_password.contains("wrong passphrase"),
            "{wrong_password}"
        );
        let missing_file = directory.path().join("missing.seed.age");
        let missing_result = run_with_args(
            &[
                "public-key".to_owned(),
                missing_file.to_string_lossy().into_owned(),
            ],
            &mut Scripted::new(&[]),
        )
        .unwrap_err();
        assert!(missing_result.contains("cannot open private-key file"));
    }

    #[test]
    fn an_encrypted_seed_gives_the_same_key_and_the_same_signatures_as_the_raw_seed() {
        let mut terminal = Scripted::new(&[PASS]);
        let from_age = key_from_bytes(&encrypted(), false, &mut terminal).unwrap();
        let from_raw = key_from_bytes(&SEED, true, &mut Scripted::new(&[])).unwrap();
        assert_eq!(from_age.to_bytes(), SEED);
        assert_eq!(from_age.verifying_key(), from_raw.verifying_key());
        // Ed25519 is deterministic: the signature bytes do not depend on how the seed was stored.
        let message = b"AUM-UPDATE-MANIFEST-v1 test message";
        assert_eq!(
            from_age.sign(message).to_bytes(),
            from_raw.sign(message).to_bytes()
        );
        assert_eq!(terminal.prompts.len(), 1, "one passphrase prompt per key");
    }

    #[test]
    fn the_key_id_of_a_migrated_seed_is_unchanged() {
        let before = KeyId::of_public_key(&public_of_seed(&SEED));
        let key = key_from_bytes(&encrypted(), false, &mut Scripted::new(&[PASS])).unwrap();
        let after = KeyId::of_public_key(&key.verifying_key().to_bytes());
        assert_eq!(before.as_str(), after.as_str());
    }

    #[test]
    fn a_wrong_passphrase_is_refused() {
        let error = key_from_bytes(
            &encrypted(),
            true,
            &mut Scripted::new(&["not the right passphrase"]),
        )
        .unwrap_err();
        assert_eq!(error, SeedFileError::WrongPassphraseOrAltered.to_string());
    }

    #[test]
    fn a_damaged_file_is_refused_for_every_single_byte_change() {
        let file = encrypted();
        for index in 0..file.len() {
            let mut changed = file.clone();
            changed[index] ^= 0x80;
            assert!(
                key_from_bytes(&changed, true, &mut Scripted::new(&[PASS])).is_err(),
                "byte {index}"
            );
        }
    }

    #[test]
    fn a_truncated_file_is_refused() {
        let file = encrypted();
        assert!(
            key_from_bytes(&file[..file.len() - 1], true, &mut Scripted::new(&[PASS])).is_err()
        );
    }

    #[test]
    fn raw_seeds_are_refused_where_they_are_not_allowed_and_never_ask_for_a_passphrase() {
        let mut terminal = Scripted::new(&[PASS]);
        let error = key_from_bytes(&SEED, false, &mut terminal).unwrap_err();
        assert!(
            error.contains("unencrypted private-key files are not allowed"),
            "{error}"
        );
        assert!(terminal.prompts.is_empty());
        // Any other non-age content is refused as well, on every platform.
        for bytes in [&[0x5a; 31][..], &[0x5a; 33][..], b"", &[0u8; 4096][..]] {
            assert!(key_from_bytes(bytes, false, &mut Scripted::new(&[])).is_err());
        }
    }

    #[test]
    fn raw_seeds_stay_usable_where_allowed_and_wrong_sizes_are_still_refused() {
        assert!(key_from_bytes(&SEED, true, &mut Scripted::new(&[])).is_ok());
        for bytes in [&[0x5a; 31][..], &[0x5a; 33][..], b""] {
            let error = key_from_bytes(bytes, true, &mut Scripted::new(&[])).unwrap_err();
            assert_eq!(error, "private-key file must contain exactly 32 bytes");
        }
    }

    #[test]
    fn a_missing_terminal_fails_closed() {
        let error = key_from_bytes(&encrypted(), true, &mut Scripted::new(&[])).unwrap_err();
        assert_eq!(error, "no terminal");
    }

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn migration_writes_a_file_that_decrypts_to_the_same_key_and_never_replaces_one() {
        let dir = temp_dir();
        let output = dir.path().join("B.seed.age");
        let output = output.to_str().unwrap();
        let expected = public_of_seed(&SEED);
        encrypt_seed_to_file(
            &SEED,
            output,
            &expected,
            &mut Scripted::new(&[PASS, PASS]),
            FAST,
        )
        .unwrap();
        let bytes = fs::read(output).unwrap();
        assert!(looks_like_age(&bytes));
        assert!(
            !bytes.windows(32).any(|w| w == SEED),
            "no plaintext seed in the file"
        );
        let key = load_signing_key_with(output, &mut Scripted::new(&[PASS])).unwrap();
        assert_eq!(key.to_bytes(), SEED);
        // A second run must not overwrite the first result.
        let again = encrypt_seed_to_file(
            &SEED,
            output,
            &expected,
            &mut Scripted::new(&[PASS, PASS]),
            FAST,
        );
        assert!(again.is_err());
        assert_eq!(fs::read(output).unwrap(), bytes);
    }

    /// Manual volume check (exFAT and other file systems without Unix permissions):
    /// `AUM_VOLUME_TEST_DIR=<existing dir> cargo test --features offline-signer --bin release_signer -- --ignored volume`.
    /// It writes only one TEST file of its own into that directory and removes it again.
    #[test]
    #[ignore]
    fn volume_check_encrypts_and_rereads_an_age_file_in_the_given_directory() {
        let dir = std::path::PathBuf::from(std::env::var_os("AUM_VOLUME_TEST_DIR").unwrap());
        let output = dir.join(format!("aum-volume-test-{}.seed.age", std::process::id()));
        let out = output.to_str().unwrap();
        let expected = public_of_seed(&SEED);
        encrypt_seed_to_file(
            &SEED,
            out,
            &expected,
            &mut Scripted::new(&[PASS, PASS]),
            FAST,
        )
        .unwrap();
        let key = load_signing_key_with(out, &mut Scripted::new(&[PASS])).unwrap();
        assert_eq!(key.to_bytes(), SEED);
        assert!(
            encrypt_seed_to_file(
                &SEED,
                out,
                &expected,
                &mut Scripted::new(&[PASS, PASS]),
                FAST
            )
            .is_err()
        );
        fs::remove_file(&output).unwrap();
    }

    #[test]
    fn migration_refuses_a_key_that_is_not_the_expected_one_and_writes_nothing() {
        let dir = temp_dir();
        let output = dir.path().join("out.age");
        let wrong = public_of_seed(&[0x11; 32]);
        let error = encrypt_seed_to_file(
            &SEED,
            output.to_str().unwrap(),
            &wrong,
            &mut Scripted::new(&[PASS, PASS]),
            FAST,
        )
        .unwrap_err();
        assert!(error.contains("does not match"), "{error}");
        assert!(!output.exists());
    }

    #[test]
    fn migration_refuses_mismatched_or_weak_passphrases_and_writes_nothing() {
        let dir = temp_dir();
        let expected = public_of_seed(&SEED);
        for answers in [
            vec![PASS, "a different passphrase!"],
            vec!["short", "short"],
        ] {
            let output = dir.path().join(format!("o{}.age", answers[1].len()));
            let result = encrypt_seed_to_file(
                &SEED,
                output.to_str().unwrap(),
                &expected,
                &mut Scripted::new(&answers),
                FAST,
            );
            assert!(result.is_err(), "{answers:?}");
            assert!(!output.exists());
        }
        assert!("short".chars().count() < MIN_PASSPHRASE_CHARS);
    }

    #[cfg(unix)]
    #[test]
    fn the_migrated_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        let output = dir.path().join("p.age");
        encrypt_seed_to_file(
            &SEED,
            output.to_str().unwrap(),
            &public_of_seed(&SEED),
            &mut Scripted::new(&[PASS, PASS]),
            FAST,
        )
        .unwrap();
        assert_eq!(
            fs::metadata(&output).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    // Raw-seed rules and age rules are separate: an age file needs no Unix owner or mode
    // (exFAT, FAT, SMB report fixed bits), but must still be a regular, safely opened file.
    #[cfg(unix)]
    #[test]
    fn age_files_need_no_unix_mode_or_owner_but_raw_seeds_still_do() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        for mode in [0o600, 0o644, 0o666, 0o777, 0o400] {
            let path = dir.path().join(format!("m{mode:o}.age"));
            fs::write(&path, encrypted()).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let key =
                load_signing_key_with(path.to_str().unwrap(), &mut Scripted::new(&[PASS])).unwrap();
            assert_eq!(key.to_bytes(), SEED, "mode {mode:o}");
        }
        for mode in [0o644, 0o640, 0o604, 0o666, 0o777] {
            let path = dir.path().join(format!("raw{mode:o}"));
            fs::write(&path, SEED).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let mut terminal = Scripted::new(&[PASS]);
            let error = load_signing_key_with(path.to_str().unwrap(), &mut terminal).unwrap_err();
            assert!(error.contains("permissions"), "mode {mode:o}: {error}");
        }
        let ok = dir.path().join("raw600");
        fs::write(&ok, SEED).unwrap();
        fs::set_permissions(&ok, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load_signing_key_with(ok.to_str().unwrap(), &mut Scripted::new(&[])).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn age_files_are_still_opened_safely() {
        use std::os::unix::ffi::OsStrExt;
        let dir = temp_dir();
        let target = dir.path().join("t.age");
        fs::write(&target, encrypted()).unwrap();
        let link = dir.path().join("link.age");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(
            load_signing_key_with(link.to_str().unwrap(), &mut Scripted::new(&[PASS])).is_err()
        );
        let fifo = dir.path().join("pipe.age");
        let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        let started = std::time::Instant::now();
        assert!(
            load_signing_key_with(fifo.to_str().unwrap(), &mut Scripted::new(&[PASS])).is_err()
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(
            load_signing_key_with(dir.path().to_str().unwrap(), &mut Scripted::new(&[PASS]))
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_checks_follow_the_open_handle_not_the_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        let path = dir.path().join("seed");
        let loose = dir.path().join("loose");
        let good = dir.path().join("good");
        fs::write(&loose, SEED).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(&good, SEED).unwrap();
        fs::set_permissions(&good, fs::Permissions::from_mode(0o600)).unwrap();

        // Open a loose file, then put a good one under the same path: still refused.
        fs::rename(&loose, &path).unwrap();
        let handle = open_key_file(path.to_str().unwrap()).unwrap();
        fs::rename(&good, &path).unwrap();
        assert!(read_key_file_from(handle).is_err());

        // Open a good file, then loosen its mode before it is read: refused (mode is taken from the handle).
        let handle = open_key_file(path.to_str().unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_key_file_from(handle).is_err());

        // Open a good file, then replace the path by a loose one: the handle still decides.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let handle = open_key_file(path.to_str().unwrap()).unwrap();
        fs::write(dir.path().join("other"), SEED).unwrap();
        fs::set_permissions(dir.path().join("other"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::rename(dir.path().join("other"), &path).unwrap();
        assert!(matches!(read_key_file_from(handle), Ok(KeyFile::Raw(_))));
    }

    #[test]
    fn a_changed_file_state_is_detected() {
        let dir = temp_dir();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::write(&a, [1u8; 32]).unwrap();
        fs::write(&b, [1u8; 33]).unwrap();
        let (ma, mb) = (fs::metadata(&a).unwrap(), fs::metadata(&b).unwrap());
        assert!(same_file_state(&ma, &ma));
        assert!(!same_file_state(&ma, &mb));
    }

    #[test]
    fn a_raw_seed_cannot_pass_as_age_and_a_failed_age_never_falls_back_to_raw() {
        // 32 bytes that start like an age file are classified as age and then fail to decrypt.
        let mut disguised = b"age-encryption.org/v1\n".to_vec();
        disguised.resize(32, 0x41);
        let mut terminal = Scripted::new(&[PASS]);
        assert!(key_from_bytes(&disguised, true, &mut terminal).is_err());
        // Raw rules failing never matter to age bytes, and age bytes never become a raw seed.
        let classified = classify_key_bytes(
            Zeroizing::new(encrypted()),
            Err("raw rules failed".to_owned()),
        );
        assert!(matches!(classified, Ok(KeyFile::Age(_))));
        let classified = classify_key_bytes(
            Zeroizing::new(SEED.to_vec()),
            Err("raw rules failed".to_owned()),
        );
        assert_eq!(classified.err().as_deref(), Some("raw rules failed"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_reads_an_encrypted_seed_file_and_refuses_a_raw_one() {
        let dir = temp_dir();
        let good = dir.path().join("B.seed.age");
        fs::write(&good, encrypted()).unwrap();
        let key =
            load_signing_key_with(good.to_str().unwrap(), &mut Scripted::new(&[PASS])).unwrap();
        assert_eq!(key.to_bytes(), SEED);

        let raw = dir.path().join("B.seed");
        fs::write(&raw, SEED).unwrap();
        let mut terminal = Scripted::new(&[PASS]);
        let error = load_signing_key_with(raw.to_str().unwrap(), &mut terminal).unwrap_err();
        assert!(
            error.contains("unencrypted private-key files are not allowed"),
            "{error}"
        );
        assert!(terminal.prompts.is_empty());

        // The migration command never reads a plaintext seed on Windows.
        let result = seed_encrypt(
            raw.to_str().unwrap(),
            dir.path().join("x.age").to_str().unwrap(),
            dir.path().join("pub").to_str().unwrap(),
            &mut Scripted::new(&[PASS, PASS]),
            FAST,
        );
        assert!(
            result
                .unwrap_err()
                .contains("only where raw seeds already live")
        );
        assert!(!dir.path().join("x.age").exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_refuses_directories_and_oversized_files() {
        let dir = temp_dir();
        assert!(
            load_signing_key_with(dir.path().to_str().unwrap(), &mut Scripted::new(&[PASS]))
                .is_err()
        );
        let big = dir.path().join("big");
        fs::write(&big, vec![b'a'; MAX_SEED_FILE_BYTES + 1]).unwrap();
        assert!(load_signing_key_with(big.to_str().unwrap(), &mut Scripted::new(&[PASS])).is_err());
    }
}
