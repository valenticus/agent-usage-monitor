# Owner quick guide: B and P key bootstrap (offline)

Companion to [update-key-management.md](update-key-management.md), which stays authoritative. No production key exists yet; the agent never generates or sees private keys. Public keys are the only thing that leaves this procedure.

Helper: `packaging/release-keys/ceremony.sh` (macOS). It only automates checks and file mechanics: it refuses key folders inside the repository or in synced folders, refuses to overwrite, writes seeds as `0600`, and never prints a seed.

## Before you start

- Paper sheet for: signer SHA-256, source commit, key IDs.
- Wi-Fi off for the sessions below. Build the signer beforehand while online: `cd rust && cargo fetch --locked`.
- Encrypted volumes are created by the helper in `~/AUM-offline/` (AES-256 disk images, mounted at `/Volumes/AUM-<name>`). Key folder: `/Volumes/AUM-<name>/keys`. Primary copies stay on this Mac only while you work; afterwards copy `AUM-B.dmg` / `AUM-P.dmg` and the `*-BACKUP.dmg` images to **different physical USB drives** and delete them from the Mac (FileVault is currently OFF, so do not leave seeds unencrypted anywhere).

## Session 1: key B (root)

```sh
cd ~/Projects/agent-usage-monitor
C=packaging/release-keys/ceremony.sh
$C media B                      # passphrase prompt x2; mounts /Volumes/AUM-B
$C media B-BACKUP               # a different passphrase is not required, a different USB later is
$C preflight /Volumes/AUM-B/keys
$C generate  B /Volumes/AUM-B/keys
$C verify    B /Volumes/AUM-B/keys
$C backup    B /Volumes/AUM-B/keys /Volumes/AUM-B-BACKUP/keys
hdiutil detach /Volumes/AUM-B; hdiutil detach /Volumes/AUM-B-BACKUP
```

## Session 2: key P (release), separate session

Same commands with `P` and `P-BACKUP` (`AUM-P`, `AUM-P-BACKUP`).

## Afterwards

Copy the four images from `~/AUM-offline/` to separate USB drives (B and its backup on different drives; P likewise), verify they mount from the USB, then delete them from the Mac.

## What to send back

Only the contents of `B.public.txt` and `P.public.txt` (lines `public_key=` and `key_id=`), plus the signer SHA-256 and source commit from `preflight`. Never send `*.seed`, `*.seed.enc`, passphrases or screenshots of them.

## Drill (required before the first release)

Run the recovery drill from section 8 of `update-key-management.md`: restore from the encrypted backup (`openssl enc -d -aes-256-cbc -pbkdf2 -iter 600000 -in B.seed.enc -out B.seed`, then `chmod 600` and `ceremony.sh verify`) on an offline machine.

## After the public keys arrive (agent work, no private keys needed)

1. Put the `B` public key in `PRODUCTION_ROOT_KEYS` (`rust/agent-monitor-core/src/update/trust.rs`) in a reviewed change.
2. Prepare `key-status.json` / `release-manifest.json` bytes for the exact DMGs; you sign them offline with `release_signer` (section 4 of `update-key-management.md`).
3. Verify the signed documents and the final DMGs with `verify_macos_release` (section 11).
