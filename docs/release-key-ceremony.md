# Owner quick guide: B and P key bootstrap (offline)

Companion to [update-key-management.md](update-key-management.md), which stays authoritative. No production key exists yet; the agent never generates or sees private keys. Public keys are the only thing that leaves this procedure.

Helper: `packaging/release-keys/ceremony.sh` (macOS). It only automates checks and file mechanics: it refuses key folders inside the repository or in synced folders, refuses to overwrite, writes seeds as `0600`, and never prints a seed.

## Before you start

- Primary SSD: `/Volumes/transcend` (exFAT, empty when checked). Encrypted images go to `/Volumes/transcend/AUM-offline/` (`export AUM_OFFLINE_DIR=/Volumes/transcend/AUM-offline`). exFAT has no Unix permissions; the keys live inside the encrypted APFS image (`/Volumes/AUM-<name>/keys`, mode 0700), not on exFAT.
- Backups (`B-BACKUP`, `P-BACKUP`) MUST be on a different physical drive. The helper refuses a backup image on the same volume as its primary. Use a second USB drive: `export AUM_OFFLINE_DIR=/Volumes/<second-drive>/AUM-offline` for those commands. Do not use the Mac's internal disk for the final copy (FileVault is OFF).
- B and P share the one SSD unless you use a third drive; the helper warns. The documented ideal is separate media for B and P; accepting the shared SSD is an owner decision.
- Paper sheet for: signer SHA-256, source commit, key IDs. Wi-Fi off during sessions; build the signer beforehand: `cd rust && cargo fetch --locked`.

## Session 1: key B (root)

```sh
cd ~/Projects/agent-usage-monitor
C=packaging/release-keys/ceremony.sh
export AUM_OFFLINE_DIR=/Volumes/transcend/AUM-offline
$C media B                                   # passphrase prompt x2; mounts /Volumes/AUM-B
AUM_OFFLINE_DIR=/Volumes/<second-drive>/AUM-offline $C media B-BACKUP
$C preflight /Volumes/AUM-B/keys
$C generate  B /Volumes/AUM-B/keys
$C verify    B /Volumes/AUM-B/keys
$C backup    B /Volumes/AUM-B/keys /Volumes/AUM-B-BACKUP/keys
hdiutil detach /Volumes/AUM-B; hdiutil detach /Volumes/AUM-B-BACKUP
```

## Session 2: key P (release), separate session

Same commands with `P` and `P-BACKUP` (`AUM-P`, `AUM-P-BACKUP`).

## Afterwards

Check that each image mounts from its drive, keep the backup drive in a different physical place, and make sure no copy of a seed or image remains on the Mac.

## What to send back

Only the contents of `B.public.txt` and `P.public.txt` (lines `public_key=` and `key_id=`), plus the signer SHA-256 and source commit from `preflight`. Never send `*.seed`, `*.seed.enc`, passphrases or screenshots of them.

## Drill (required before the first release)

Run the recovery drill from section 8 of `update-key-management.md`: restore from the encrypted backup (`openssl enc -d -aes-256-cbc -pbkdf2 -iter 600000 -in B.seed.enc -out B.seed`, then `chmod 600` and `ceremony.sh verify`) on an offline machine.

## After the public keys arrive (agent work, no private keys needed)

1. Put the `B` public key in `PRODUCTION_ROOT_KEYS` (`rust/agent-monitor-core/src/update/trust.rs`) in a reviewed change.
2. Prepare `key-status.json` / `release-manifest.json` bytes for the exact DMGs; you sign them offline with `release_signer` (section 4 of `update-key-management.md`).
3. Verify the signed documents and the final DMGs with `verify_macos_release` (section 11).
