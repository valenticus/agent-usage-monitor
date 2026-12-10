# F9.6 macOS native updater — audited plan

**Plan status (2026-12-10):** F9.6-A and F9.6-B are owner-accepted. F9.6-B accepted at `f70404d3b83e95a4f4e7521a0ddb91f017806139`; owner independently confirmed GitHub CI 8/8 PASS, including native Intel and Apple Silicon Clippy. F9.6-C accepted at `7b78816678a32d4429321d9da6a63d93a5b671ba`; owner independently confirmed GitHub CI 11/11 PASS. F9.6-D implementation is in progress; E–G remain not started. P1–P15 remain the controlling accepted decisions. No production key ceremony or production anchor activation is authorized.

## Decisions incorporated (P1–P15)

1. Update-management consent is an explicit, revocable opt-in for one AUM installation. Its record is bound to that installation's identity: generated install UUID, `CFBundleIdentifier`, canonical bundle location, and validated code-signing designated requirement/team identity. It is revalidated at every update boundary. Copying or moving a bundle does not transfer consent; if identity cannot be proven, consent does not apply. Consent authorizes update management only; it is not evidence that the app came from a DMG.
2. Channel classification and consent are separate gates. Homebrew evidence has priority over all other signals. Contradictory or ambiguous evidence is `Unmanaged`. Direct Download requires positive, independent install provenance; a writable marker alone cannot establish it. Only a positively classified Direct Download copy with matching consent can become update-eligible. Homebrew remains managed by Homebrew and is never self-replaced by AUM.
3. Homebrew casks support structured `postflight_steps` and `uninstall_postflight_steps`; official casks must use structured steps rather than legacy Ruby flight blocks. Third-party taps retain temporary legacy compatibility. Therefore the release tap can use these hooks, subject to the supported literal-step DSL and exact Homebrew version compatibility being checked in implementation. A hook-created marker is only a Homebrew signal, never update permission. [Homebrew Cask Cookbook](https://docs.brew.sh/Cask-Cookbook)
4. Both Assisted Update and One-click Update are in scope. Assisted Update also requires native QA. One-click is the primary target, but production activation stays off until security review and runtime QA pass. Developer ID will not be purchased for this work; ad-hoc CI artifacts remain test-only, and production signing/notarization is an open release prerequisite.
5. Replacement uses `renameatx_np(..., RENAME_SWAP)` only after querying the volume's `volumeSupportsSwapRenaming` capability and confirming same-volume staging. Unsupported or failed capability checks fail closed; there is no two-rename fallback. Probe/API result and actual swap errors are checked. Apple documents the volume capability and that FSKit volumes do not support flagged `renamex_np` calls; this makes runtime capability checking material. [Apple volumeSupportsSwapRenaming](https://developer.apple.com/documentation/foundation/urlresourcevalues/volumesupportsswaprenaming), [Apple FSKit rename semantics](https://developer.apple.com/documentation/fskit/fsvolume/handler/renameitem%28_%3Aindirectory%3Anamed%3Ato%3Aindirectory%3Aoveritem%3Acontext%3Areplyhandler%3A)
6. Retain the downloaded DMG and signed manifest/status documents through transaction completion and recovery. Verify signature, freshness, artifact identity, size, and digest before invoking `hdiutil`; also verify the mounted bundle's identity, version, architecture, helper contents, and strict code signature.
7. No `sudo`, authorization prompt for elevation, privileged helper, or privilege escalation. If the current user cannot safely update the selected bundle location, refuse and explain.
8. Select artifact architecture from the running AUM executable/process architecture (`current_exe`/Mach-O slice), not the host hardware. Under Rosetta, select the x86_64 artifact for the x86_64 process. Unsupported or unprovable runtime architecture is `Unmanaged`/refusal.
9. A behavior-preserving refactor of the shared helper engine is a separate gated stage before macOS adapter integration. It must preserve F9.2–F9.5 authorization, journal, recovery, locking, freshness, rollback, and refusal semantics.
10. Preserve quarantine metadata. Do not clear quarantine, bypass Gatekeeper, weaken code-signature checks, or claim downloaded-app Gatekeeper behavior without physical QA.
11. Verify the Claude Bridge mechanism remains explicit opt-in, independent of provider credentials/global CLI configuration, distribution-specific, and preserved across update/rollback. Do not invoke `/usage` during updater QA absent separate explicit authorization.
12. Add the official Homebrew tap update and review to the release checklist; include install/uninstall hook behavior and custom prefix/`--appdir` validation.
13. CI must include Windows plus native macOS Intel and Apple Silicon jobs. Physical Intel and Apple Silicon QA is a later mandatory gate for platform behavior that CI cannot establish.

## F9.6-A — contracts, channel table, and trust model (accepted)

### Contracts

- **Installation identity and consent:** on first explicit opt-in, issue a per-install UUID and bind the record to bundle ID, canonical install location, and validated code-signing identity. Re-check those fields and the recorded install identity before offer, download, handoff, swap, health acceptance, and recovery. Identity mismatch, unreadable consent, revocation, or uncertain copy identity means no update. Consent never establishes distribution source.
- **Channel/provenance:** determine source independently of consent. Homebrew has precedence. Direct Download needs positive provenance from the controlled installation flow and cannot be inferred from the presence/absence of a Caskroom, a DMG-looking path, a marker, or user consent alone. Unprovable, conflicting, moved/copied, translocated, mounted-image, or otherwise ambiguous copies are `Unmanaged`.
- **Authorization:** reuse the signed manifest and key-status, freshness and anti-replay rules, exact channel/artifact/architecture binding, held verified package, transaction journal, exclusive transaction ownership, and recovery guarantees from F9.2–F9.5. Re-detect consent, channel, path identity, and package identity at each dangerous boundary. Never accept an unsigned substitute or reduce cryptographic checks.
- **Filesystem commit:** prepare the complete verified `.app` in a private same-volume staging location; pin/recheck identities and content; query volume swap support; commit only with `renameatx_np(RENAME_SWAP)`. Unsupported semantics, cross-volume staging, an unexpected object, or any ambiguous result is a hard refusal. Preserve the original bundle and journal evidence for rollback; never touch foreign leftovers.
- **DMG / `hdiutil` TOCTOU:** signed manifest verification plus a full DMG hash authenticates the bytes at verification time. `hdiutil` accepts a path, not the updater's already-verified file descriptor, so hashing a download and later attaching its pathname leaves a path-replacement race. Mitigation for implementation: copy the verified DMG to a transaction-private, owner-only staging directory on a controlled volume; flush and hash the staged object; retain identity and recheck it immediately before attach; attach read-only with auto-open disabled; select only the exact expected bundle; copy into private same-volume app staging through no-follow, identity-checked operations; validate files/signature/hash after copy; then detach. `hdiutil verify` detects image corruption but does not prove publisher identity. Read-only mounting reduces writes through the mounted view but does not defend against a same-user process that can alter the backing staged file, nor does it turn path-based attach into descriptor binding. This residual same-user/kernel/filesystem race must remain documented and fail closed on any identity/hash change; native macOS race QA is required.
- **Privacy and privileges:** use isolated QA profiles/bundle IDs and never inspect or rewrite production preferences, login items, provider accounts, credentials, transcripts, or global Claude configuration. Operate as the current user only; no `sudo` or elevated helper.
- **Platform handling:** preserve quarantine and Gatekeeper behavior. Architecture follows the running binary. Keep macOS code isolated behind macOS-specific modules and shared settings/protocol behavior platform-neutral.

### Channel and update eligibility table

| Evidence and consent | Classified channel | Update eligibility |
|---|---|---|
| Positive Homebrew ownership evidence, with or without stale Direct Download marker or opt-in | Homebrew | No AUM self-update; Homebrew owns lifecycle |
| Positive controlled Direct Download provenance; no contradictory Homebrew evidence; valid matching per-install consent; supported location and identity | Direct Download | Eligible for signed update flow |
| Positive Direct Download provenance but no, revoked, unreadable, or identity-mismatched consent | Direct Download | Not eligible; ask through approved consent flow, otherwise notice-only |
| Marker only, consent only, missing Caskroom, unknown installation origin, copied/moved bundle, conflicting signals | Unmanaged | Not eligible |
| Translocated app, app still on mounted DMG, unsupported/unknown running architecture, unwritable or unsupported volume | Unmanaged/refused | Not eligible |
| Homebrew evidence conflicts with Direct Download evidence | Homebrew if positively identified; otherwise Unmanaged | Never AUM self-update |

### Trust model

1. **Publisher/update authorization:** signed status and manifest authorize version, channel, runtime architecture, exact DMG name/size/hash, validity window, and anti-replay state. Download is streamed into transaction-owned storage and verified before `hdiutil` sees it.
2. **Apple bundle trust:** after read-only mount and after copying into target-volume staging, validate exact bundle ID/version/runtime slice, main and helper executable identities, and strict code-signature requirements. The manifest signature/hash and Apple code signature are distinct checks; both must pass.
3. **Installation authority:** matching per-copy consent plus positive Direct Download provenance grants the updater permission to manage that copy. It does not attest to DMG origin or replace either signature check. Homebrew ownership takes precedence.
4. **Atomicity and recovery:** filesystem swap capability, transaction journal, pinned identities, exclusive locks, terminal cleanup, and rollback must retain F9.2–F9.5 fail-closed semantics. No update proceeds when swap support or recovery ownership is uncertain.
5. **Gatekeeper:** preserve quarantine and normal Gatekeeper evaluation; do not strip flags, re-sign ad hoc for production, or automate bypass UI.

**F9.6-A acceptance:** owner accepted the contracts, channel table, and trust/TOCTOU limits above.

## Subsequent stages

### F9.6-B — Behavior-preserving shared helper-engine refactor (accepted)
Extract/refactor shared helper behavior without changing externally observable behavior or weakening F9.2–F9.5 guarantees. Keep macOS-specific filesystem calls out of shared code.

**Gate:** focused equivalence/fault tests and Windows CI pass; independent diff review confirms no policy, state-machine, cryptographic, journal, rollback, UI, or version change.

**Acceptance:** owner accepted F9.6-B at `f70404d3b83e95a4f4e7521a0ddb91f017806139`; GitHub CI independently confirmed 8/8 PASS, including native macOS Intel and ARM64 Clippy.

### F9.6-B audit follow-up (M1, L2, L3, M2)

- Preserve fail-closed recovery marker handling: an absent marker means no broken marker; malformed, mismatched, oversized/truncated, unreadable, or inaccessible marker state is treated as broken. Compared with baseline `c033d3f`, an inability to open the recovery directory or to inspect whether the marker exists previously returned `false`; it now returns `true`. A marker file read/parse error already returned `true` at that baseline. This deliberately prevents automatic helper handoff loops when marker state cannot be established.
- Regression coverage must prove a missing marker remains non-broken, unavailable directory and marker read errors are broken, runtime lock errors retain their Busy/Io mapping, and bounded file reads preserve the missing/limit/access-error semantics. Integration coverage must assert unreadable marker state reports Unconfirmed, causes no repeated helper handoff or app exit, leaves live files/journal unchanged, and keeps the authoritative unfinished journal blocking another update.
- Keep one `unix_now` implementation shared by Engine and the Windows host adapter. Correct the Engine module header to describe the platform-independent transaction driver.
- Both native macOS CI jobs now run Clippy with `-D warnings`. Baseline comparison against `c033d3f` showed the same 78 app and 45 test-target diagnostics before the F9.6-B refactor; no new Clippy diagnostics were introduced by the refactor. Existing target-inactive Windows code is now cfg-gated to its platform, and the existing macOS lint findings were corrected without lint allowances or code deletion. Windows, Intel cross-target, and ARM64 cross-target Clippy now pass with `-D warnings`. Cross-target results do not substitute for native macOS workflow execution.

**M1/L2/L3 verification:** focused regressions cover fail-closed recovery marker handling (including missing marker, inaccessible directory, and marker read error), no repeated Portable recovery handoff/app exit and refusal of a new update, lock-error mapping, and bounded/missing/error private-file reads. `unix_now` has a single Engine implementation and the Engine header describes its platform-independent role.

**Verification status (2026-12-10):** Engine + Installer + Portable regression filters passed 108/108 (the 106 established cases plus two new M1 cases); lock adapter tests passed 4/4, including the two new L2 cases. The later M2 lint cleanup passed 160 focused Windows regressions across autostart, flyout, settings, tray and updater; Windows workspace Clippy and Intel/ARM64 cross-target workspace Clippy pass with `-D warnings`. Formatting and `git diff --check` pass. Apple Intel and ARM64 `cargo check` cross-target commands pass on Windows; these do not establish native macOS builds or runtime tests. Native workflow results remain separately verifiable in GitHub CI.

### F9.6-C — Packaging and signed artifact contract
Native builds for Intel and Apple Silicon, distinct DMGs, signed manifest/status binding, architecture-from-running-binary behavior, ad-hoc CI only. No Developer ID purchase now.

Implementation retains `build-app.sh`, `validate-app.sh`, and `build-dmgs.sh` as the native packaging path. The shared Core verifier exposes a DMG asset check that accepts only a `VerifiedManifest` (authenticated and status-bound by F9.2), then requires exact architecture, filename, declared byte count and SHA-256. The production release checker has no trust-root input: its public entrypoint creates `TrustAnchors::production()` itself. A test-only injected-anchor path is compiled only under `cfg(test)` for signed end-to-end fixtures; the CLI cannot override roots. The checker does not generate or sign documents. Rust CI runs unit tests on native Intel and Apple Silicon; the DMG workflow assembles both native app bundles, runs the focused binding tests on its macOS runner, and validates the two DMG layouts/checksums. CI uses ad-hoc app signatures and test-only signing fixtures; it does not verify production publisher signatures while production roots are empty. Production flags remain off.

**Offline checker limits:** on macOS it applies `O_NOFOLLOW` to the final file component it opens, not to every parent directory. Other host OS builds do not provide that leaf no-follow behavior. Open file descriptors do not prevent another same-user process from modifying the same inode during hashing; path-based publication also creates a gap after verification. Re-run the checker on the exact files in the private release staging directory immediately before upload, compare its reported SHA-256 values at the upload boundary, and re-hash the published downloads. This reduces, but cannot eliminate, same-user mutation between check and publication. The offline checker starts with an empty `TrustState`; signatures, validity, and exact status-to-manifest binding are checked, but it has no prior publication history to enforce release sequence anti-rollback. Release review must compare `statement_id`, sequence and version ceiling to the last published signed pair. Client anti-rollback remains enforced by the F9.2 persistent trust store.

**F9.6-C audit remediation (M1/L1):** the CLI is argument-only and calls `verify_production_macos_release`, whose only root source is `TrustAnchors::production()`. The injectable core function and test anchors exist only in `cfg(test)` builds. End-to-end test fixtures exercise test-signed status → status-bound manifest → both architecture-specific DMG byte streams, plus empty anchors, wrong version, tampered bytes, swapped architecture paths, extra/missing manifest assets, missing DMG, wrong names and CLI argument order. The empty-anchor regression constructs an empty test anchor set directly and does not depend on production-root contents.

**Gate:** native macOS CI validates both app/DMG variants, signatures, slices, helper contents, layout, and hostile package fixtures.

### F9.6-D — Channel detection and Homebrew boundary
Injectable positive channel probes, consent persistence/identity, channel changes and transitions. Review/update the Homebrew tap using supported structured `postflight_steps` and `uninstall_postflight_steps`; include custom prefix and `--appdir` cases.

**Gate:** channel matrix and consent identity tests pass; Homebrew app never reaches AUM updater; tap hooks and uninstall cleanup are reviewed.

**D implementation note:** production macOS channel detection treats a local `channel=dmg` marker as insufficient provenance; without an independent controlled Direct Download source it returns `Unknown` for that fact and classification stays `Unmanaged`. The separate update-management consent record stores a generated UUID v4, exact bundle ID, canonical bundle path, Apple designated requirement and Team ID, and grants only for an exact current identity. It is distinct from automatic update-check consent. The record is persisted in macOS settings, but no UI or update path consumes it yet; a current code-signature/provenance probe is still required before consent can authorize anything. Production macOS self-update remains disabled pending its separate activation gate. The Homebrew cask hook writes only a `channel=homebrew` signal to the stable per-user Application Support path, independent of Homebrew prefix and `--appdir`, and removes only that marker after uninstall; the hook never changes bundle metadata, quarantine, or Gatekeeper. The Homebrew step syntax and `write_file`/guard behavior are reviewed against the structured Cask Cookbook; actual `brew audit`, install/uninstall, custom-prefix and custom-`--appdir` runtime validation remains required on macOS.

**F9.6-D boundary and activation blockers:** D covers the Homebrew lifecycle boundary and the per-install consent data model. It does not implement or activate a Direct Download updater. In any future update flow, consent and the current bundle identity must be freshly revalidated at every trust/ownership boundary: offer eligibility, download authorization, handoff to the installer, transaction/swap, post-restart health acceptance, and recovery/rollback. The persisted record is not a substitute for those checks. Native semantic validation of the designated code requirement must use macOS Security Framework APIs (`SecRequirementCreateWithString` and code-signing validation); the current portable shape checks only reject malformed fields and do not establish signature truth. Positive Direct Download provenance, semantic requirement verification, and a production signing identity/provenance policy remain mandatory blockers before updater activation.

**Consent corruption rule:** unknown consent schema, unknown nested fields, type errors, or invalid identity/schema are treated as absent consent; they must not make unrelated settings unreadable. The consent record's strict nested validation remains in force. Invalid JSON syntax for the entire settings document remains a settings-file parse error because no field boundary can safely recover it.

**Orphaned Homebrew marker:** the normal Cask uninstall hook removes only `~/Library/Application Support/Agent Usage Monitor/install-channel`. If Homebrew is forcibly removed, the app or profile is manually deleted, or uninstall cleanup is interrupted, the marker can outlive the Cask. It is deliberately fail-safe: while present, it classifies the app as Homebrew-managed and blocks AUM self-update; it never grants consent or provenance. Reinstall/upgrade refreshes it, and normal uninstall removes it. Users can remove the exact stale marker after confirming Homebrew no longer manages the app; do not automatically clear it from AUM based on missing Caskroom evidence.

**Homebrew native CI prepared:** `.github/workflows/homebrew-cask-macos.yml` runs only on native Intel (`macos-15-intel`) and Apple Silicon (`macos-15`) runners. It exercises `brew style`, `brew audit --cask --strict --online`, default-prefix/default-appdir install and uninstall, 0.4.0→0.4.1 upgrade using a temporary local tap, and a separate disposable custom Homebrew prefix plus custom `--appdir`. The runner uses an isolated HOME and does not publish or modify the main tap. These are configured checks, not PASS until the jobs execute successfully. The AUM repo keeps a candidate Cask snapshot and a 0.4.0 test fixture solely for this CI.

**Release checksum verification:** the Intel and Apple Silicon 0.4.1 DMG SHA-256 values in the candidate Cask were compared byte-for-byte by filename with the published GitHub Release `SHA256SUMS.txt`; both match. No DMG was republished.

### F9.6-E — macOS filesystem adapter and bundle transaction
Native pinned/no-follow filesystem operations, private same-volume staging, runtime swap-capability query, `renameatx_np(RENAME_SWAP)`, journal phases and rollback; no elevation.

**Gate:** native Intel and ARM64 CI fault tests cover races, symlinks, permissions, unsupported filesystems, interruption, recovery, and rollback; every uncertainty refuses safely.

### F9.6-F — Helper, restart, health, rollback, and update modes
Implement Assisted Update and One-click Update on shared authorization/transaction contracts. Preserve settings, quarantine, login item, notifications, and Claude Bridge opt-in. One-click is primary; Assisted receives the same required native QA.

**Gate:** native macOS runtime QA for both modes on Intel and Apple Silicon validates process exit, restart, health, rollback, second-start stability, and distribution-scoped state. Physical QA is required for Gatekeeper, App Translocation, permissions, GUI prompts, and other CI-inaccessible behaviors.

### F9.6-G — Activation and release review
Security review and runtime evidence review before any separate request to activate production flags/anchors. Release checklist includes both signed manifest/DMG pairs and Homebrew tap changes. No Developer ID purchase is included; production signing/notarization remains unresolved and must be decided before a production release.

**Gate:** explicit owner approval after Windows and native macOS CI plus required physical QA; production activation is a separate change and must not occur in this plan. No merge or release here.

## Windows, CI, and physical Mac boundary

| Work | Windows workstation | Native macOS CI | Physical Intel + Apple Silicon Mac |
|---|---|---|---|
| Contracts, channel table, trust docs, schemas, pure logic review | Yes | Optional | No |
| Shared helper-engine refactor and platform-neutral fault tests | Yes | Required | No |
| Compile native APIs, build/inspect app and DMGs, run adapter tests | Source/static review only | Required on both architectures | Runtime confirmation later |
| Homebrew Cask style/audit/install/uninstall/upgrade | Static review and workflow preparation | Native Intel + ARM64 workflow is configured; pending run | Physical QA still required for manual custom-prefix/`--appdir` workflows |
| App Translocation, quarantine, Gatekeeper, real GUI/process/login behavior | No | Partial only | Required |
| Assisted and One-click end-to-end runtime QA | No | Partial isolated runtime | Required on both architectures |

## Open technical decisions

1. Exact independent provenance mechanism for a drag-and-drop DMG install that remains durable without treating consent or a user-writable marker as proof.
2. Supported code-signing identity model for future production updates and rollback while Developer ID purchase is deferred; ad-hoc CI is not production trust.
3. Execute the prepared native Homebrew Intel/ARM64 CI and review its logs. The Windows workstation has no Homebrew runtime; no Cask is published to the main tap as part of this work.
4. Whether production will require notarization and which owner-managed signing route is used; no secrets or identities in repository/CI.
5. Exact recovery and retention policy for the verified DMG and signed documents after terminal journal cleanup.

## Preserved F9.8 work

- Reduce Settings window height within approved accessibility/readability constraints.
- Diagnose the exact native/system deletion error and timing behind delayed OneDrive Portable cleanup (P13c). Accepted limits remain: update Healthy, initial 30-second cleanup assertion unmet, deferred cleanup after restart confirmed, exact cause unknown.

**Next action:** independent review of D plus native Homebrew CI and physical custom-prefix/`--appdir` install/uninstall QA. Keep F9.6-E not started until D is accepted.
