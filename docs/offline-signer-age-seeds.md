# Offline signer: age passphrase-encrypted seeds (Windows and macOS)

Owner-only procedure. The agent never sees `B.seed`, `P.seed`, their encrypted forms or any passphrase.
Companion to [update-key-management.md](update-key-management.md) and
[release-signing-v0.5.0.md](release-signing-v0.5.0.md). Nothing here changes Ed25519, the production
trust anchors, the signature or document formats, the updater or the shipped application: the
signer only learns to read its private seed from an encrypted file, and to write that file once.

## 1. What changed

| | Before | Now |
| --- | --- | --- |
| Raw seed file on Unix | 0600, owner, no symlink, regular file | **unchanged**, all these rules still apply |
| Age seed file (Unix, Windows) | n/a | regular file, opened safely (no symlink or reparse point, no FIFO or device, ≤ 4096 bytes, one open handle), authenticated by age. **No `0600` and no Unix owner required**, so it works on exFAT, FAT and network or shared volumes |
| Seed file on Windows | refused (fail closed) | age-encrypted only; a raw seed is **refused** (the raw-seed rules are never relaxed) |
| Encrypted seed | not supported | standard [age](https://age-encryption.org/v1) file, one scrypt passphrase recipient (`age -p` / `rage -p`), binary or armored |
| Passphrase | n/a | typed hidden on the terminal (`/dev/tty`, `CONIN$`); **never** an argument, environment variable, file or pipe |
| Decrypted seed | n/a | memory only, zeroized after use; no plaintext or temporary file is ever created |
| New command | n/a | `seed-encrypt` (Unix only) wraps an existing raw seed; the key and its key ID do not change |

The encrypted file is produced with scrypt `N = 2^20` (about 128 MiB of memory, a few seconds). A file that
asks for more than `N = 2^22` is refused before any key derivation. Anything that is not an age file of at
most 4096 bytes, an altered file, a truncated file, trailing data and a wrong passphrase all fail with an
error; there is no partial success. The file is also readable with the stock `age -d` tool, which is an
independent recovery path (see section 5).

Dependencies (`age`, `rpassword` and their tree) are enabled only by the `offline-signer` Cargo feature.
They are not linked into the shipped application and the application's resolved dependency set is identical.

## 2. Build the signer (online once, then offline)

On the signing machine, from the reviewed commit, **before** going offline (the new crates must be in the
local Cargo cache; `--offline` cannot download them):

```sh
cargo fetch --locked --manifest-path rust/Cargo.toml
# then offline, as before:
cargo build --offline --locked --release --manifest-path rust/Cargo.toml \
  -p agent-usage-monitor-core --features offline-signer --bin release_signer
shasum -a 256 rust/target/release/release_signer      # record next to the commit
```

On Windows use `cargo build ... --bin release_signer` the same way and run `release_signer.exe` from a normal
console (PowerShell or cmd). The hidden prompt needs a real console; it does not work through a pipe, an IDE
output pane or a remote-command tool, and that is intended.

## 3. Migrate existing B and P (owner, on the Mac that holds the encrypted APFS images)

Goal: `B.seed.age` and `P.seed.age` that decrypt to **exactly the same seeds**, so key IDs stay
`750c0e542ff0ff4a` (B) and `ec4f35f41ed14031` (P) and nothing in the production anchor or in published
`key-status.json` changes. Do it at the Mac itself, with networking off as in a signing ceremony, and not
over a remote-control session (the passphrase would pass through it).

Choose a **new, unique passphrase per key** (at least 12 characters, a long passphrase of several words is
better). Store each passphrase separately from the media, as the storage rules require. Never put it in
shell history, a file, a screenshot or an environment variable.

```sh
R=rust/target/release/release_signer

# B (root key). Mount the encrypted image as usual, then:
hdiutil attach -nobrowse /Volumes/transcend/AUM-offline/AUM-B.dmg          # image passphrase
$R public-key /Volumes/AUM-B/keys/B.seed                                    # note key_id: must be 750c0e542ff0ff4a
$R seed-encrypt /Volumes/AUM-B/keys/B.seed /Volumes/AUM-B/keys/B.seed.age /Volumes/AUM-B/keys/B.pub
```

`seed-encrypt` reads the raw seed with the strict Unix loader, checks that its public key equals the expected
public-key file (nothing is written otherwise), asks twice for the new passphrase, writes `B.seed.age` as a
**new** owner-only file (it never replaces a file), reads that file back from disk, decrypts it in memory and
proves it gives the same key. It prints `public_key`, `key_id` and `verified=decrypts to the same key`.
The raw seed is not modified or deleted.

Confirm independently, with the passphrase typed again:

```sh
$R public-key /Volumes/AUM-B/keys/B.seed.age /tmp/aum-B-check.pub          # key_id must be 750c0e542ff0ff4a
cmp /tmp/aum-B-check.pub /Volumes/AUM-B/keys/B.pub && echo "B public key identical"
rm /tmp/aum-B-check.pub
```

Repeat for P with its own image and passphrase. The expected public-key file is the `P.pub` that the key
ceremony stored next to the seed; first check that it is the recorded P public key (public data only):

```sh
hdiutil attach -nobrowse ~/AUM-offline-backup/AUM-P.dmg
xxd -p -c 64 /Volumes/AUM-P/keys/P.pub     # must print 41dd9787e8d1f0a72bf90e06a22cda80227f06b34500268607127e1f40d7abbd
$R seed-encrypt /Volumes/AUM-P/keys/P.seed /Volumes/AUM-P/keys/P.seed.age /Volumes/AUM-P/keys/P.pub
$R public-key /Volumes/AUM-P/keys/P.seed.age        # key_id must be ec4f35f41ed14031
```

Detach each image (`hdiutil detach`) when done; do not keep both images mounted at once.

### Prove it with a real signature before retiring anything

The first release signed with an encrypted seed is the proof: point the signing commands (or
`sign-v0.5.1-owner.sh`-style scripts) at `B.seed.age` / `P.seed.age`, type the passphrases when prompted, and
verify the result with the **production verifier** exactly as before. Ed25519 is deterministic, so a seed that
decrypts to the same key produces byte-identical signatures to the raw seed.

Keep the raw seeds, the old `*.seed.enc` backups and the old images until:

1. a release was signed with the encrypted seeds and accepted by the production verifier;
2. **two** copies of each `*.seed.age` exist in different physical places, each recovered at least once
   (section 5);
3. the passphrases are recorded in their separate locations.

Only then retire the raw seeds and the legacy `openssl` backups. Deleting a file from an APFS image does not
securely erase it; the images are encrypted, and the cleanest retirement is to create fresh encrypted images
containing only the `.age` files and destroy the old images.

## 4. Use on Windows (encrypted seed only)

Copy `B.seed.age` / `P.seed.age` (encrypted, safe to move) to the Windows signing machine's private folder and
run the same signer commands with those paths:

```powershell
.\release_signer.exe public-key C:\offline\keys\B.seed.age      # prompts for the passphrase; key_id must match
.\release_signer.exe key-status rotate production C:\offline\keys\B.seed.age ...
```

A raw seed on Windows is refused (`unencrypted private-key files are not allowed on this platform`) before
any prompt, and `seed-encrypt` refuses to run there: a plaintext seed must never be handled on Windows. The
signing machine must be offline for the ceremony, as before.

## 5. Recovery and independent decryption

Because the file is standard age, any age implementation can recover the seed bytes with the passphrase, for
example (on an offline machine, into an encrypted location, never into the repository, a synced folder or CI):

```sh
age -d B.seed.age > B.seed && chmod 600 B.seed      # then: release_signer public-key B.seed
```

Run this drill once for each key when you create the second copy, and delete the recovered plaintext
immediately after checking `key_id`.

## 6. Failure behavior

| Situation | Result |
| --- | --- |
| Wrong passphrase, or any byte of the file changed | `wrong passphrase, or the encrypted seed file was altered`; no key is loaded |
| Truncated or malformed file | `encrypted seed file is malformed or truncated` |
| Not an age file and not a 32-byte raw seed (Unix) | `private-key file must contain exactly 32 bytes` |
| Raw seed on Windows | refused before any prompt |
| Raw seed readable by group or other (Unix) | refused; fix with `chmod 600` |
| Encrypted seed with any Unix mode or owner | accepted: an age file is protected by its passphrase, so no `0600` or owner check applies |
| No terminal available (pipe, no console) | the prompt cannot read a passphrase and nothing is accepted from stdin |
| `seed-encrypt` public key differs from the expected file | nothing is written |
| `seed-encrypt` passphrases differ, shorter than 12 characters, or the output exists | nothing is written or replaced |
| Read-back of the new encrypted file fails | the new file is removed and the command fails |

## 7. What was and was not tested

Test keys only; no production key was opened.

- Encrypt, decrypt, sign (identical signatures for raw and encrypted seeds), wrong passphrase, every single-byte
  change, truncation, trailing data, foreign formats, armored files, work-factor limit, migration checks and the
  unchanged key ID: automated, on Windows.
- Interoperability, both directions, with the official `age` CLI v1.4.0 (Go, SHA-256 of the Windows zip `127128b0b996b289f83515cf623665c720260cbfbb3546fbf5954e5f50b7b45f`) on disposable test data only: it decrypts our files (`test-seed.age`, and a work-factor-20 file from `encrypt_seed`), refuses a wrong passphrase, and our reader decrypts its binary and `-a` armored files (committed as own vectors, see `tests/fixtures/age/README.md`). The external CLI was driven with `age-plugin-batchpass` and `AGE_PASSPHRASE` set to the test passphrase; that is acceptable for test data only, never for B or P.
- The raw-seed and age-seed checks are separate: an age file needs no Unix owner or mode, a raw seed keeps all Unix rules and stays forbidden on Windows; the kind is decided from the bytes read on one open handle, and a failed age file never falls back to the raw path.
- exFAT: `encrypt_seed_to_file` (create-new write, sync, read back under the age rules) and loading of the result were run on a real exFAT volume with a test seed in a throw-away folder, which was removed afterwards; the same on NTFS. The Unix mode semantics of exFAT (mode bits reported as fixed by macOS) cannot be exercised on Windows; they are covered by a unit test that age files with modes 0644, 0666 and 0777 load.
- A committed test seed encrypted on Windows is decrypted by CI on macOS Intel and Apple Silicon.
- The Unix loader and its existing tests are unchanged and run on both macOS runners.
- **Not automated:** typing a passphrase into a real hidden prompt, on Windows or macOS (the tests inject
  passphrases through a trait; production reads only the terminal). Acceptance by the owner with a test key is
  part of the procedure in this document before touching B or P.
