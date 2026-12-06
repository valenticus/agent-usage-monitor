# Update signing keys: generation, storage, rotation and recovery (procedure)

Status: **procedure only. No production key exists and none may be generated until the owner schedules the ceremony.** Development uses separate test keys. Companion to [f9-updater-architecture.md](f9-updater-architecture.md), section 13.

## 1. Keys and roles

| Key | Role | Where its public half lives | Private half |
| --- | --- | --- | --- |
| `P` (primary release key) | Signs `release-manifest.json` | Embedded in the application | Offline signing machine/hardware token; used per release |
| `B` (backup/root key) | Signs `key-status.json`; authorises or revokes release keys; can authorise a successor `P2` | Embedded in the application | Cold storage; used only for statements, rotation, recovery |
| Test keys `T1`, `T2` | Development and CI fixtures only | `cfg(test)` / explicit non-release build feature; never in a release binary | Committed test fixtures are allowed **only** for keys that are labelled test and rejected by production builds |

Key ID = the first 8 bytes of SHA-256 of the 32-byte public key, hex. Algorithm: Ed25519 (pure signatures, no pre-hashing). The signed payload starts with the context `AUM-UPDATE-MANIFEST-v1` (manifest) or `AUM-UPDATE-KEYSTATUS-v1` (statement) and carries `channel: production|test`.

## 2. Offline generation ceremony (when approved)

1. Use a machine that is offline for the whole ceremony (fresh OS boot from read-only media, or a dedicated laptop with networking disabled). Generate with a small purpose-built tool added in F9.3 (`tools/` in this repository, built from source with `--locked`, hash of the binary recorded), not an ad-hoc script. The tool prints only the public key, key ID and a fingerprint; the private key is written encrypted (passphrase-protected, a modern KDF) straight to the target media.
2. Generate `P` and `B` in separate sessions. Never generate both on the same media.
3. Record the public keys, key IDs and fingerprints on paper and in the repository documentation (public data only).
4. Do a **sign-and-verify drill** with a throwaway payload before the keys are used for anything, then wipe the session.
5. Never put a private key, passphrase, recovery code or signing log with secrets into the repository, CI, chat, e-mail or cloud notes.

## 3. Storage

- `P`: hardware token or encrypted drive kept offline; one encrypted backup copy in a different physical location.
- `B`: two encrypted offline copies in two different physical locations; passphrase stored separately from the media (for example a sealed paper copy). Access is exceptional and logged on paper.
- Passphrases are unique per key. A third person or sealed instruction ("break glass") is recommended so the project survives the owner being unavailable; that is an owner decision.

## 4. Signing a release (manual, owner-approved)

1. Build the release assets from the tagged commit; compute SHA-256 and sizes.
2. Generate the manifest (reproducible tool, no network), review it by eye (version, URLs, hashes), then sign it on the offline machine with `P`; transfer only the `.sig` back.
3. Verify the signature with the embedded public key using the release verification tool, then attach `release-manifest.json`, `.sig` and the current `key-status.json` (+ its signature) to the draft GitHub Release.
4. Publish only after a dry-run of the updater against the draft in a disposable profile (F9.8).

## 5. Key status statement cadence

`B` signs a new `key-status.json` **quarterly**: `valid_until` = issue + 120 days, reminder at issue + 90 days (rationale in the architecture document, section 13.1). Each statement has a higher `statement_id` than the previous one.

## 6. Rotation

- **Planned `P` rotation** (for example yearly or on staff change): generate `P2`; `B` signs a statement authorising `P2` with `not_before`; the next release embeds `P2`; after one overlap period `B` revokes `P`.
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

The verifier in `rust/agent-monitor-core/src/update/trust.rs` fixes the formats this procedure signs: the signed message is `CONTEXT ":" channel "\n" document` (exact file bytes), the detached `.sig` is `<key_id>:<128 hex>`, and `key-status.json` carries each authorised release key as `{key_id, public_key, not_before}` together with `revoked_key_ids`, `version_ceiling`, `sequence_floor`, `sequence_ceiling`, `statement_id`, `issued_at`, `valid_until`. The application embeds only `B`; `P` reaches clients through the `B`-signed statement (architecture section 18.2). The ceremony tool must use `signing_input()` from that module. `PRODUCTION_ROOT_KEYS` is empty until the ceremony; the `B` public key is added there in a reviewed commit.
