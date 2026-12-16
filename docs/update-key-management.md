# Update signing keys: generation, storage, rotation and recovery (procedure)

Status: **procedure only. No production key exists and none may be generated until the owner schedules the ceremony.** Development uses separate test keys. Companion to [f9-updater-architecture.md](f9-updater-architecture.md), section 13.

## 1. Keys and roles

| Key | Role | Where its public half lives | Private half |
| --- | --- | --- | --- |
| `P` (primary release key) | Signs `release-manifest.json` | **Not embedded.** Delivered to clients inside the `B`-signed `key-status.json` | Local, offline signing machine/hardware token; used per release |
| `B` (root key) | Signs `key-status.json`; authorises or revokes release keys; can authorise a successor `P2` | **The only key embedded in the production binary** (public half) | Local, cold storage; used for every release's key-status statement, rotation and recovery |
| Test keys `T1`, `T2` | Development and CI fixtures only | `cfg(test)` / explicit non-release build feature; never in a release binary | Committed test fixtures are allowed **only** for keys that are labelled test and rejected by production builds |

Key ID = the first 8 bytes of SHA-256 of the 32-byte public key, hex. Algorithm: Ed25519 (pure signatures, no pre-hashing). The signed payload starts with the context `AUM-UPDATE-MANIFEST-v1` (manifest) or `AUM-UPDATE-KEYSTATUS-v1` (statement) and carries `channel: production|test`.

## 2. One-time offline bootstrap ceremony (when approved)

This is a one-time ceremony to establish the initial `B` and `P` keys and
publish status statement ID 1. `key-status bootstrap` is only for that initial
statement; all later statements must use `key-status rotate` with the previous
published signed status pair and the operator-maintained trusted minimum.

1. Use a machine that is offline for the whole ceremony (fresh OS boot from read-only media, or a dedicated laptop with networking disabled). Generate with a small purpose-built tool added later in the F9.2 stage (`tools/` in this repository, built from source with `--locked`, hash of the binary recorded), not an ad-hoc script. The tool prints only the public key, key ID and a fingerprint; the private key is written encrypted (passphrase-protected, a modern KDF) straight to the target media.
2. Generate `P` and `B` in separate sessions. Never generate both on the same media.
3. Record the public keys, key IDs and fingerprints on paper and in the repository documentation (public data only).
4. Do a **sign-and-verify drill** with a throwaway payload before the keys are used for anything, then wipe the session.
5. Never put a private key, passphrase, recovery code or signing log with secrets into the repository, CI, chat, e-mail or cloud notes.

## 3. Storage

- `P`: hardware token or encrypted drive kept offline; one encrypted backup copy in a different physical location.
- `B`: two encrypted offline copies in two different physical locations; passphrase stored separately from the media (for example a sealed paper copy). Access is exceptional and logged on paper.
- Passphrases are unique per key. A third person or sealed instruction ("break glass") is recommended so the project survives the owner being unavailable; that is an owner decision.
- Keep key files in a private directory owned by the signing operator with mode `0700`; seed files must have mode `0600`. Store keys only on encrypted offline media and outside the repository. The signer does not decrypt encrypted containers or implement Windows ACL checks; Windows key loading fails closed.
- Before publication, inspect the exact candidate and upload paths and run the project's approved secret scanner over that file set. Also inspect `git status --short --ignored` and `git ls-files` for seed/private-key paths. Never print secret contents or include key files in an artifact upload. Ignore rules are a backstop, not a substitute for this check.

## 4. Signing a release (manual, offline, owner-approved)

The signer is an explicit, feature-gated Core binary, separate from the shipped
UI executable. It uses the existing `signing_input()`, `SignatureFile`, strict
parsers and verifier; it does not generate keys or contact a network. Run it on
the offline signing machine with Cargo offline mode and `--locked`:

```sh
cargo run --offline --locked --manifest-path rust/Cargo.toml \
  -p agent-usage-monitor-core --features offline-signer --bin release_signer -- \
  public-key /offline/keys/B.seed /offline/public/B.pub

cargo run --offline --locked --manifest-path rust/Cargo.toml \
  -p agent-usage-monitor-core --features offline-signer --bin release_signer -- \
  public-key /offline/keys/P.seed

cargo run --offline --locked --manifest-path rust/Cargo.toml \
  -p agent-usage-monitor-core --features offline-signer --bin release_signer -- \
  key-status bootstrap production /offline/keys/B.seed key-status.json \
  key-status.json.sig /offline/public/B.pub

# Later statements verify the previous published status/signature pair.
cargo run --offline --locked --manifest-path rust/Cargo.toml \
  -p agent-usage-monitor-core --features offline-signer --bin release_signer -- \
  key-status rotate production /offline/keys/B.seed key-status.json \
  key-status.json.sig /offline/history/previous-key-status.json \
  /offline/history/previous-key-status.json.sig <trusted-minimum-id> \
  /offline/public/B.pub

cargo run --offline --locked --manifest-path rust/Cargo.toml \
  -p agent-usage-monitor-core --features offline-signer --bin release_signer -- \
  manifest production /offline/keys/P.seed release-manifest.json \
  release-manifest.json.sig key-status.json key-status.json.sig \
  /offline/public/B.pub <authoritative-status-id> <trusted-minimum-id>
```

The signer currently accepts private-key files only on Unix, where it enforces
no-follow opens and restrictive file modes; Windows signing fails closed until
the signer can verify Windows file ACLs. Use an offline macOS/Unix signing
machine for this workflow.

`public-key` prints only the public key and key ID. Compare the B public-key
fingerprint with the separately recorded ceremony value before using it as the
manifest checker's root. Private key inputs are raw 32-byte Ed25519 seeds in
owner-managed files on encrypted offline media; the signer does not encrypt
private-key files. Unix inputs must be regular files owned by the current user,
with mode denying group and other access; the loader checks metadata before and
after opening and rejects symlinks and special files. Prepare and independently
review the exact JSON document bytes before signing. `key-status bootstrap` only
accepts statement ID 1. `key-status rotate` verifies the previous published
status and signature, requires its ID to equal the operator-maintained trusted
minimum, enforces strictly increasing statement ID and `issued_at`, and
preserves every prior revocation. The signer cannot discover the globally
latest published status; the operator must maintain authoritative signed status
history offline and supply the latest pair and minimum ID. On recovery, restore
that history from independently protected encrypted backups and reconcile the
latest published IDs before signing. If continuity cannot be established, stop
and follow the root-loss recovery procedure rather than signing from stale
state. `manifest` verifies the status signature against the
supplied 32-byte root public key, then refuses an unauthorized/revoked release
key, malformed manifest, a status older than the trusted minimum or different
from the declared authoritative status ID, invalid date, version above the
status ceiling, or sequence outside its window. Both commands refuse oversized
inputs and only create a new signature output if the destination does not
already exist. No private-key bytes are printed or written by the signer.

1. Build the release assets from the tagged commit; compute and independently
   review all names, URLs, SHA-256 hashes and sizes in the manifest.
2. Prepare a new status statement and matching manifest; confirm their IDs,
   sequence/version bounds, release key, and dates against the last published
   signed pair. Keep the private keys on the offline signing machine.
3. Sign status with `B`, then sign the exact manifest bytes with authorized `P`.
   Verify both detached signatures and the final DMG/asset bindings with the
   production verifier after the production root is installed in a reviewed
   application change. Transfer only public documents, signatures and assets.
4. Publish only after owner approval and a dry-run against a draft release in a
   disposable profile (F9.8). Signing alone does not authorize activation or
   publication.

### Production activation prerequisites

Production signing is not sufficient to turn updater behavior on. Before any
production activation, the owner must separately approve the release and the
activation scope, complete the B/P key ceremony and independent recovery drill,
review and install the production B public anchor in a separate code change,
verify the signed status/manifest and exact release assets with the production
verifier, and complete all required platform gates and release QA. Keep current
activation flags/defaults unchanged until that separate approval. This signer
does not enable macOS self-update, install anchors, publish assets, or alter
application configuration.

## 5. Key status statement: one per release, 365 days

Final owner decision (supersedes the earlier 120-day/quarterly plan):

- **Every release creates a new `key-status.json`** with a new, monotonic `statement_id` (strictly higher than every earlier one) and `valid_until` = the moment of signing + **365 days** at most (`MAX_STATUS_VALIDITY_SECONDS`; 365 days exactly is accepted, one second more is rejected by the verifier). There is no separate periodic re-signing.
- An expired statement **blocks installing updates only**; AUM itself keeps working. A new valid statement (the next release, or an incident statement) restores updating without reinstalling.
- Signing the statement is part of the **mandatory release ceremony**; the private keys `B` and `P` stay local with the owner and never enter CI, the repository, chat or cloud storage.
- The feature-gated signer validates and signs caller-prepared exact document bytes; it does not generate or serialize status/manifest documents, assets, production keys, or encryption. Operators must retain the authoritative latest signed status pair and trusted minimum statement ID in protected offline history; the signer cannot independently discover globally latest publication state. Signatures are reverified by the helper, but the normal production verifier still fails closed until an owner-approved production root is installed. Signing must be offline and separate from public CI.

## 6. Rotation

- **Planned `P` rotation** (for example yearly or on staff change): generate `P2`; `B` signs a statement authorising `P2` with `not_before`, which delivers the public `P2` to clients (no new binary needed); after one overlap period `B` revokes `P`. A revoked key can never be authorised again by a later statement.
- **Planned `B` rotation:** a release signed by `P` that embeds `B2` and is itself accompanied by a statement signed by `B` authorising the change; one overlap release carries both.

## 7. Compromise and loss

| Event | Action |
| --- | --- |
| `P` suspected leaked | Immediately: `B` signs a statement revoking `P`, authorising `P2`, lowering `version_ceiling` to the last good version, raising `statement_id`; publish it; ship a release signed by `P2`; announce in the repository and release notes (UA, EN, PL, RU). Review every manifest signed since the suspected date. |
| `P` lost (not leaked) | As above without urgency; revoke to be safe. |
| `B` leaked | Trust roots are broken: publish a security notice, release a new version that embeds new roots, and require a **manual reinstall** (Store and Homebrew users get it through their channels). Old clients cannot be repaired remotely. |
| `B` lost | Same as above (no authority can sign statements). Prevent with two copies and a tested recovery. |
| Poisoned `sequence` or version high-water mark | `B` statement with `sequence_floor` and `version_ceiling`. |
| GitHub account compromise (no key leak) | Attacker cannot sign; revoke tokens, restore releases, verify no `key-status.json` replay beyond `valid_until`. |

## 8. Recovery drill

Once per year, and before the first production release: restore `P` and `B` from backups on an offline machine, sign a test statement with the test channel, and verify it with a release-profile build of the verifier.

## 9. Development keys

`T1`/`T2` are generated with the same tool, are labelled `channel: test`, are accepted only by non-release builds, and may be stored in the repository's test fixtures. A test in CI asserts that a release-profile build rejects every test-signed fixture and embeds no test public key.

## 10. Implemented formats (F9.2 verifier)

The verifier in `rust/agent-monitor-core/src/update/trust.rs` fixes the formats this procedure signs: the signed message is `CONTEXT ":" channel "\n" document` (exact file bytes), the detached `.sig` is `<key_id>:<128 hex>`, and `key-status.json` carries each authorised release key as `{key_id, public_key, not_before}` together with `revoked_key_ids`, `version_ceiling`, `sequence_floor`, `sequence_ceiling`, `statement_id`, `issued_at`, `valid_until`. The production application embeds only the public root key `B`; `P` reaches clients through the `B`-signed statement (architecture section 18.2). The feature-gated offline signer uses `signing_input()` and the verifier's parsers. `PRODUCTION_ROOT_KEYS` remains empty until the separate owner key ceremony and reviewed anchor change.

## 11. macOS release asset verification (F9.6-C)

After the offline signing ceremony supplies the production status/manifest documents and detached signatures, validate those exact files together with the built DMGs before attaching anything to a release:

```sh
cd rust
cargo run --locked -p agent-usage-monitor-core --bin verify_macos_release -- \
  /path/to/key-status.json /path/to/key-status.json.sig \
  /path/to/release-manifest.json /path/to/release-manifest.json.sig \
  0.4.1 /path/to/Agent-Usage-Monitor-0.4.1-macOS-Intel.dmg \
  /path/to/Agent-Usage-Monitor-0.4.1-macOS-Apple-Silicon.dmg
```

The production entrypoint has no anchor argument and uses only `TrustAnchors::production()`. It verifies status and manifest signatures, exact status-to-manifest statement binding and production channel, then compares both architecture/version-specific DMG filenames, sizes and streaming SHA-256 digests to the authenticated manifest. The test-only anchor injection is compiled only under `cfg(test)` inside Core; no CLI, environment or config route can supply roots. The current repository intentionally has no production root key, so the production entrypoint fails closed and a successful production release check remains unavailable until the separately approved key ceremony and reviewed anchor commit. CI's ad-hoc bundle signatures and test-only signed fixtures are packaging/contract tests, not publisher trust.

### Checker limits and publication procedure

- On macOS, the checker uses `O_NOFOLLOW` for the final file component it opens. It does not pin or reject symlinks in all parent components. On non-macOS hosts it cannot apply this macOS-specific no-follow flag. An open descriptor protects against path replacement after open, but does not prevent another process from modifying the same underlying file while it is being read.
- The checker prints the authenticated expected size and SHA-256 for each DMG. Run it against the exact files in a private release staging directory immediately before publication. At the upload boundary, compute SHA-256 again and compare it with the checker output; upload those same staged files. Re-download the published assets and compare hashes. Any mismatch means stop publication/use and rerun verification. This narrows but cannot eliminate same-user mutation between checking and upload; the checker is not an atomic publisher.
- Offline verification starts with an empty `TrustState`: it validates signatures, freshness and the exact status/manifest binding, but cannot detect replay against earlier releases it has not been given. Before signing/publishing, compare `statement_id`, manifest `sequence`, `version_ceiling`, and version with the last published signed pair per the release ceremony. Client-side anti-rollback remains enforced by the updater's persistent F9.2 trust store.
- CI coverage: `.github/workflows/rust.yml` runs the normal Rust suite and ad-hoc app validation on native Intel and Apple Silicon. `.github/workflows/macos-dmg.yml` separately builds both native bundle variants and assembles/verifies both DMGs; its focused DMG-binding fixture test runs on the final macOS packaging job. CI checks app structure, helper, architecture slices, bundle signature validity (ad-hoc), DMG layout and checksum. Since production anchors are empty and CI has no signing credentials, CI does not validate a production-signed status/manifest pair or production publisher signatures. Physical Gatekeeper, quarantine, user interaction, and release publication remain outside CI.

### Offline test-channel release-manifest rehearsal

The F9.8 dry run uses the existing `cfg(test)` test kit and the signed macOS
release-asset fixture. It creates a `channel: test` key-status and manifest in a
temporary directory, signs them with deterministic test-only seeds, and checks
the status/manifest binding plus the names, sizes and hashes of synthetic Intel
and ARM64 DMG bytes. It makes no network requests and writes no signing key to a
file. Run it with:

```powershell
$env:CARGO_NET_OFFLINE = 'true'
cargo test --offline --locked -p agent-usage-monitor-core `
  update::macos_release::tests::signed_status_manifest_and_both_dmg_assets_verify_end_to_end
```

This verifies the existing test-channel format and asset-check path; it is not a
release-manifest generator, production signer, or check of real release assets.
The production CLI intentionally has no test-key override and fails closed while
the production root list is empty. The production ceremony and release remain
blocked pending separately approved keys/tooling and owner decisions.
