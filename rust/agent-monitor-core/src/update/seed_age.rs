//! Passphrase-encrypted signing seeds in the standard [age] format.
//!
//! Only compiled for the explicit `offline-signer` feature; the shipped
//! application never links it. A private signing key is a raw 32-byte Ed25519
//! seed. At rest it may be stored as an age file encrypted to a single scrypt
//! passphrase recipient (`age -p`, `rage -p`), binary or ASCII-armored. This
//! module only turns such bytes into a seed and back: it never touches the file
//! system, a terminal or the environment, and it never writes plaintext
//! anywhere. The seed and the passphrase live in zeroizing buffers.
//!
//! [age]: https://age-encryption.org/v1

use std::io::{Read, Write};
use std::iter;

use age::armor::ArmoredReader;
use age::secrecy::SecretString;
use age::{DecryptError, Decryptor, Encryptor, scrypt};
use zeroize::Zeroizing;

/// Length of an Ed25519 seed.
pub const SEED_LEN: usize = 32;
/// Largest encrypted seed file that is read at all (a real one is about 200 bytes).
pub const MAX_SEED_FILE_BYTES: usize = 4096;
/// scrypt work factor `N = 2^20` used when this tool encrypts (about 128 MiB, a few seconds).
pub const ENCRYPT_WORK_FACTOR: u8 = 20;
/// Largest work factor accepted when decrypting (`N = 2^22`); a larger value in a
/// foreign file is refused before any key derivation starts.
pub const MAX_DECRYPT_WORK_FACTOR: u8 = 22;
/// Shortest accepted passphrase when encrypting (characters).
pub const MIN_PASSPHRASE_CHARS: usize = 12;

const BINARY_MAGIC: &[u8] = b"age-encryption.org/v1\n";
const ARMOR_MAGIC: &[u8] = b"-----BEGIN AGE ENCRYPTED FILE-----";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedFileError {
    /// The bytes are not an age file.
    NotAge,
    /// Larger than [`MAX_SEED_FILE_BYTES`].
    Oversized,
    /// Wrong passphrase, or the file was altered (age cannot tell these apart).
    WrongPassphraseOrAltered,
    /// The header or the framing is malformed or truncated.
    Corrupt,
    /// The file asks for more scrypt work than [`MAX_DECRYPT_WORK_FACTOR`].
    ExcessiveWork,
    /// The plaintext is not exactly 32 bytes.
    WrongLength,
    /// The passphrase is too short to encrypt with.
    WeakPassphrase,
    /// Encryption itself failed.
    Encrypt,
}

impl std::fmt::Display for SeedFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SeedFileError::NotAge => "not an age-encrypted file",
            SeedFileError::Oversized => "encrypted seed file exceeds its size limit",
            SeedFileError::WrongPassphraseOrAltered => {
                "wrong passphrase, or the encrypted seed file was altered"
            }
            SeedFileError::Corrupt => "encrypted seed file is malformed or truncated",
            SeedFileError::ExcessiveWork => "encrypted seed file asks for too much scrypt work",
            SeedFileError::WrongLength => "decrypted seed is not exactly 32 bytes",
            SeedFileError::WeakPassphrase => "passphrase is too short (use at least 12 characters)",
            SeedFileError::Encrypt => "cannot encrypt the seed",
        })
    }
}

impl std::error::Error for SeedFileError {}

/// True when `bytes` begin like an age file (binary or armored). A raw 32-byte
/// seed can never match: both headers are longer than 32 bytes.
pub fn looks_like_age(bytes: &[u8]) -> bool {
    bytes.starts_with(BINARY_MAGIC) || bytes.starts_with(ARMOR_MAGIC)
}

/// Decrypts an age file made for a single scrypt passphrase and returns its
/// plaintext, which must not be longer than `limit` bytes.
///
/// Everything is authenticated before it is returned: a wrong passphrase, a
/// flipped bit anywhere, truncation and trailing data all fail.
pub fn decrypt_bytes(
    file: &[u8],
    passphrase: SecretString,
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>, SeedFileError> {
    if file.len() > MAX_SEED_FILE_BYTES {
        return Err(SeedFileError::Oversized);
    }
    if !looks_like_age(file) {
        return Err(SeedFileError::NotAge);
    }
    let decryptor = Decryptor::new_buffered(ArmoredReader::new(file)).map_err(map_decrypt)?;
    if !decryptor.is_scrypt() {
        // Public-key recipients are not supported for signing seeds.
        return Err(SeedFileError::NotAge);
    }
    let mut identity = scrypt::Identity::new(passphrase);
    identity.set_max_work_factor(MAX_DECRYPT_WORK_FACTOR);
    let mut reader = decryptor
        .decrypt(iter::once(&identity as &dyn age::Identity))
        .map_err(map_decrypt)?;
    let mut plaintext = Zeroizing::new(Vec::with_capacity(limit.min(64) + 1));
    // One byte more than allowed: a longer plaintext is detected, never truncated.
    // Reading to the end also authenticates the final chunk.
    Read::take(&mut reader, (limit as u64).saturating_add(1))
        .read_to_end(&mut plaintext)
        .map_err(|_| SeedFileError::WrongPassphraseOrAltered)?;
    if plaintext.len() > limit {
        return Err(SeedFileError::WrongLength);
    }
    Ok(plaintext)
}

/// Decrypts an encrypted seed file into the 32-byte Ed25519 seed.
pub fn decrypt_seed(
    file: &[u8],
    passphrase: SecretString,
) -> Result<Zeroizing<[u8; SEED_LEN]>, SeedFileError> {
    let plaintext = decrypt_bytes(file, passphrase, SEED_LEN)?;
    let seed: [u8; SEED_LEN] = plaintext
        .as_slice()
        .try_into()
        .map_err(|_| SeedFileError::WrongLength)?;
    Ok(Zeroizing::new(seed))
}

/// Encrypts a seed to one scrypt passphrase recipient and returns the binary
/// age file. `work_factor` is `log2(N)`; production callers pass
/// [`ENCRYPT_WORK_FACTOR`].
pub fn encrypt_seed(
    seed: &[u8; SEED_LEN],
    passphrase: SecretString,
    work_factor: u8,
) -> Result<Vec<u8>, SeedFileError> {
    use age::secrecy::ExposeSecret;
    if passphrase.expose_secret().chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(SeedFileError::WeakPassphrase);
    }
    if !(1..=MAX_DECRYPT_WORK_FACTOR).contains(&work_factor) {
        return Err(SeedFileError::Encrypt);
    }
    let mut recipient = scrypt::Recipient::new(passphrase);
    recipient.set_work_factor(work_factor);
    let encryptor = Encryptor::with_recipients(iter::once(&recipient as &dyn age::Recipient))
        .map_err(|_| SeedFileError::Encrypt)?;
    let mut file = Vec::with_capacity(256);
    let mut writer = encryptor
        .wrap_output(&mut file)
        .map_err(|_| SeedFileError::Encrypt)?;
    writer.write_all(seed).map_err(|_| SeedFileError::Encrypt)?;
    writer.finish().map_err(|_| SeedFileError::Encrypt)?;
    Ok(file)
}

fn map_decrypt(error: DecryptError) -> SeedFileError {
    match error {
        DecryptError::DecryptionFailed
        | DecryptError::KeyDecryptionFailed
        | DecryptError::NoMatchingKeys => SeedFileError::WrongPassphraseOrAltered,
        DecryptError::ExcessiveWork { .. } => SeedFileError::ExcessiveWork,
        DecryptError::InvalidHeader
        | DecryptError::InvalidMac
        | DecryptError::Io(_)
        | DecryptError::UnknownFormat => SeedFileError::Corrupt,
        _ => SeedFileError::Corrupt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Work factor 10 keeps the tests fast; the format is identical.
    const FAST: u8 = 10;
    const PASS: &str = "correct horse battery staple";
    const SEED: [u8; 32] = [0x5a; 32];

    fn secret(text: &str) -> SecretString {
        SecretString::from(text.to_owned())
    }

    fn sample() -> Vec<u8> {
        encrypt_seed(&SEED, secret(PASS), FAST).unwrap()
    }

    #[test]
    fn round_trip_returns_the_same_seed() {
        let file = sample();
        assert!(looks_like_age(&file));
        assert!(file.len() < MAX_SEED_FILE_BYTES);
        let seed = decrypt_seed(&file, secret(PASS)).unwrap();
        assert_eq!(*seed, SEED);
    }

    #[test]
    fn two_encryptions_of_one_seed_differ_but_both_decrypt() {
        let (a, b) = (sample(), sample());
        assert_ne!(a, b, "random salt and file key");
        assert_eq!(*decrypt_seed(&a, secret(PASS)).unwrap(), SEED);
        assert_eq!(*decrypt_seed(&b, secret(PASS)).unwrap(), SEED);
    }

    #[test]
    fn the_file_has_the_standard_age_scrypt_header() {
        let file = sample();
        let text = String::from_utf8_lossy(&file[..60]);
        assert!(
            text.starts_with("age-encryption.org/v1\n-> scrypt "),
            "{text}"
        );
        assert!(
            text.contains(" 10\n"),
            "work factor is recorded in the header: {text}"
        );
    }

    #[test]
    fn wrong_passphrase_is_refused() {
        let file = sample();
        for wrong in [
            "",
            "Correct horse battery staple",
            "correct horse battery staple ",
        ] {
            assert_eq!(
                decrypt_seed(&file, secret(wrong)).unwrap_err(),
                SeedFileError::WrongPassphraseOrAltered,
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn every_single_byte_change_is_refused() {
        let file = sample();
        for index in 0..file.len() {
            let mut changed = file.clone();
            changed[index] ^= 0x01;
            assert!(
                decrypt_seed(&changed, secret(PASS)).is_err(),
                "byte {index} of {} was accepted",
                file.len()
            );
        }
    }

    #[test]
    fn truncation_and_trailing_data_are_refused() {
        let file = sample();
        for cut in [1, 2, 16, 17, file.len() / 2] {
            assert!(
                decrypt_seed(&file[..file.len() - cut], secret(PASS)).is_err(),
                "cut {cut}"
            );
        }
        let mut longer = file.clone();
        longer.push(0);
        assert!(decrypt_seed(&longer, secret(PASS)).is_err());
        assert!(decrypt_seed(&file[..10], secret(PASS)).is_err());
    }

    #[test]
    fn other_content_is_not_age() {
        assert_eq!(
            decrypt_seed(&[], secret(PASS)).unwrap_err(),
            SeedFileError::NotAge
        );
        assert_eq!(
            decrypt_seed(&SEED, secret(PASS)).unwrap_err(),
            SeedFileError::NotAge
        );
        assert_eq!(
            decrypt_seed(b"-----BEGIN PRIVATE KEY-----\nAAAA\n", secret(PASS)).unwrap_err(),
            SeedFileError::NotAge
        );
        assert!(!looks_like_age(&SEED));
        assert_eq!(
            decrypt_seed(&vec![b'a'; MAX_SEED_FILE_BYTES + 1], secret(PASS)).unwrap_err(),
            SeedFileError::Oversized
        );
    }

    #[test]
    fn armored_files_from_the_age_tools_are_accepted() {
        let file = sample();
        let mut armored = Vec::new();
        {
            let mut writer = age::armor::ArmoredWriter::wrap_output(
                &mut armored,
                age::armor::Format::AsciiArmor,
            )
            .unwrap();
            writer.write_all(&file).unwrap();
            writer.finish().unwrap();
        }
        assert!(armored.starts_with(ARMOR_MAGIC));
        assert_eq!(*decrypt_seed(&armored, secret(PASS)).unwrap(), SEED);
    }

    #[test]
    fn a_plaintext_that_is_not_32_bytes_is_refused() {
        for length in [0usize, 1, 31, 33, 64] {
            let recipient = {
                let mut r = scrypt::Recipient::new(secret(PASS));
                r.set_work_factor(FAST);
                r
            };
            let encryptor =
                Encryptor::with_recipients(iter::once(&recipient as &dyn age::Recipient)).unwrap();
            let mut file = Vec::new();
            let mut writer = encryptor.wrap_output(&mut file).unwrap();
            writer.write_all(&vec![7u8; length]).unwrap();
            writer.finish().unwrap();
            assert_eq!(
                decrypt_seed(&file, secret(PASS)).unwrap_err(),
                SeedFileError::WrongLength,
                "length {length}"
            );
        }
    }

    #[test]
    fn an_excessive_work_factor_is_refused_before_derivation() {
        // A header copied from a valid file with the work factor field raised: the
        // limit is checked before scrypt runs, so this returns immediately.
        let file = sample();
        let header_end = file.windows(4).position(|w| w == b"\n---").unwrap();
        let header = std::str::from_utf8(&file[..header_end]).unwrap();
        let altered = header.replacen(" 10", " 40", 1);
        let mut forged = altered.into_bytes();
        forged.extend_from_slice(&file[header_end..]);
        let started = std::time::Instant::now();
        let error = decrypt_seed(&forged, secret(PASS)).unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(
            matches!(error, SeedFileError::ExcessiveWork | SeedFileError::Corrupt),
            "{error:?}"
        );
    }

    #[test]
    fn short_passphrases_and_bad_work_factors_are_refused_when_encrypting() {
        assert_eq!(
            encrypt_seed(&SEED, secret("short"), FAST).unwrap_err(),
            SeedFileError::WeakPassphrase
        );
        assert_eq!(
            encrypt_seed(&SEED, secret(PASS), 0).unwrap_err(),
            SeedFileError::Encrypt
        );
        assert_eq!(
            encrypt_seed(&SEED, secret(PASS), 23).unwrap_err(),
            SeedFileError::Encrypt
        );
    }
}

#[cfg(test)]
mod interop_tests {
    //! Files made by the independent reference implementation (official `age` CLI v1.4.0, Go),
    //! with this project's own test seed and test passphrase. See `tests/fixtures/age/README.md`.
    use super::*;

    const GO_BINARY: &[u8] = include_bytes!("../../tests/fixtures/age/go-age-seed.age");
    const GO_ARMOR: &[u8] = include_bytes!("../../tests/fixtures/age/go-age-seed.armor.age");
    const PASSPHRASE: &str = "test-only passphrase for fixtures";
    const SEED: [u8; 32] = *b"AUM test seed, not a real key!!!";

    fn pass() -> SecretString {
        SecretString::from(PASSPHRASE.to_owned())
    }

    fn replace(file: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
        let at = file
            .windows(from.len())
            .position(|w| w == from)
            .expect("pattern present");
        let mut out = file.to_vec();
        out.splice(at..at + from.len(), to.iter().copied());
        out
    }

    #[test]
    fn files_made_by_the_go_age_cli_decrypt_to_the_test_seed() {
        assert!(!looks_like_age(&SEED));
        for file in [GO_BINARY, GO_ARMOR] {
            assert!(looks_like_age(file));
            assert_eq!(*decrypt_seed(file, pass()).unwrap(), SEED);
        }
    }

    #[test]
    fn go_files_with_a_wrong_passphrase_a_changed_tag_or_a_forged_work_factor_fail() {
        let wrong = SecretString::from("test-only passphrase for fixtureS".to_owned());
        assert_eq!(
            decrypt_seed(GO_BINARY, wrong).unwrap_err(),
            SeedFileError::WrongPassphraseOrAltered
        );
        // Header says work factor 12; forging 40 must be refused before any derivation.
        let forged = replace(GO_BINARY, b" 12\n", b" 40\n");
        assert_eq!(
            decrypt_seed(&forged, pass()).unwrap_err(),
            SeedFileError::ExcessiveWork
        );
        // Work factor changed to another valid value: wrong key, so the header MAC fails.
        let other = replace(GO_BINARY, b" 12\n", b" 13\n");
        assert!(decrypt_seed(&other, pass()).is_err());
        // Flip the last byte (payload authentication tag).
        let mut flipped = GO_BINARY.to_vec();
        *flipped.last_mut().unwrap() ^= 1;
        assert!(decrypt_seed(&flipped, pass()).is_err());
        // Data appended after the final chunk.
        let mut trailing = GO_BINARY.to_vec();
        trailing.push(0);
        assert!(decrypt_seed(&trailing, pass()).is_err());
    }
}

#[cfg(test)]
mod fixture_tests {
    //! A committed encrypted TEST seed (not a project key): created once on Windows
    //! and decrypted by CI on every platform, which proves the file is portable.
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/age/test-seed.age");
    const PASSPHRASE: &str = "test-only passphrase for fixtures";
    const SEED: [u8; 32] = *b"AUM test seed, not a real key!!!";

    #[test]
    fn the_committed_test_seed_decrypts_to_the_known_seed_on_every_platform() {
        let seed = decrypt_seed(FIXTURE, SecretString::from(PASSPHRASE.to_owned())).unwrap();
        assert_eq!(*seed, SEED);
        assert!(looks_like_age(FIXTURE));
    }

    /// Writes a production-strength (work factor 20) TEST file for the manual check with the external
    /// `age` CLI: `AUM_INTEROP_OUT=<path> cargo test --features offline-signer -- --ignored interop_sample`.
    #[test]
    #[ignore]
    fn write_interop_sample_for_the_external_age_cli() {
        let out = std::env::var_os("AUM_INTEROP_OUT").expect("AUM_INTEROP_OUT");
        let file = encrypt_seed(
            &SEED,
            SecretString::from(PASSPHRASE.to_owned()),
            ENCRYPT_WORK_FACTOR,
        )
        .unwrap();
        std::fs::write(out, file).unwrap();
    }

    /// Regenerates the fixture: `cargo test --features offline-signer -- --ignored regenerate`.
    #[test]
    #[ignore]
    fn regenerate_the_test_seed_fixture() {
        let file = encrypt_seed(&SEED, SecretString::from(PASSPHRASE.to_owned()), 10).unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/age/test-seed.age");
        std::fs::write(path, file).unwrap();
    }
}
