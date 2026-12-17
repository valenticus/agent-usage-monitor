# Owner quick guide: B and P key bootstrap (offline)

Companion to [update-key-management.md](update-key-management.md), which stays authoritative. No production key exists yet; the agent never generates or sees private keys. Public keys are the only thing that leaves this procedure.

Helper: `packaging/release-keys/ceremony.sh` (macOS). It only automates checks and file mechanics: it refuses key folders inside the repository or in synced folders, refuses to overwrite, writes seeds as `0600`, and never prints a seed.

## Before you start

- Two separate encrypted volumes (for example two encrypted disk images or encrypted USB drives): one for `B`, one for `P`. Create a folder `keys` on each and `chmod 700` it.
- A paper sheet for: signer SHA-256, source commit, key IDs and fingerprints.
- Networking off for the whole session (Wi-Fi off, no cable). Build once beforehand while online: `cargo fetch --locked` in `rust/`.

## Session 1: key `B` (root)

```sh
cd <repo>
git checkout <approved commit>            # note: git rev-parse HEAD
packaging/release-keys/ceremony.sh preflight /Volumes/B-VOLUME/keys
packaging/release-keys/ceremony.sh generate  B /Volumes/B-VOLUME/keys
packaging/release-keys/ceremony.sh verify    B /Volumes/B-VOLUME/keys
packaging/release-keys/ceremony.sh backup    B /Volumes/B-VOLUME/keys /Volumes/B-BACKUP/keys
```

`backup` asks for a unique passphrase twice (encrypt, then decrypt check). Keep the passphrase apart from the media (sealed paper). Store the backup in a different physical place.

## Session 2: key `P` (release), separate media, separate session

Same four commands with `P` and the P volumes.

## What to send back

Only the contents of `B.public.txt` and `P.public.txt` (lines `public_key=` and `key_id=`), plus the signer SHA-256 and source commit from `preflight`. Never send `*.seed`, `*.seed.enc`, passphrases or screenshots of them.

## Drill (required before the first release)

Run the recovery drill from section 8 of `update-key-management.md`: restore from the encrypted backup (`openssl enc -d -aes-256-cbc -pbkdf2 -iter 600000 -in B.seed.enc -out B.seed`, then `chmod 600` and `ceremony.sh verify`) on an offline machine.

## After the public keys arrive (agent work, no private keys needed)

1. Put the `B` public key in `PRODUCTION_ROOT_KEYS` (`rust/agent-monitor-core/src/update/trust.rs`) in a reviewed change.
2. Prepare `key-status.json` / `release-manifest.json` bytes for the exact DMGs; you sign them offline with `release_signer` (section 4 of `update-key-management.md`).
3. Verify the signed documents and the final DMGs with `verify_macos_release` (section 11).
