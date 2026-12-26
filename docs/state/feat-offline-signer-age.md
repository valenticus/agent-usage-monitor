# State: feat/offline-signer-age

## Goal and constraints
- Cross-platform offline release signer: age passphrase-encrypted Ed25519 seeds on Windows and macOS. Independent of the v0.5.2 hotfix and of v0.6.0.
- Dependencies only through the `offline-signer` feature; hidden terminal prompt; decrypt in memory only; Unix raw-seed loader kept; raw seeds stay forbidden on Windows.
- Unchanged: Ed25519, production anchors, signature/manifest/key-status formats, updater, the shipped app. No production key was opened. Commit/push only after acceptance.

## Done
- `rust/agent-monitor-core/src/update/seed_age.rs` (new, feature-gated): age scrypt encrypt/decrypt of a 32-byte seed, limits, tests, own test vectors (our encrypt output, official age CLI v1.4.0 output) and a committed test seed (`tests/fixtures/age/`).
- `src/bin/release_signer.rs`: loads age or (Unix) raw seeds, `seed-encrypt` migration command (Unix only), `PassphraseSource` trait (production = `rpassword` on `/dev/tty`/`CONIN$`).
- `Cargo.toml` (age 0.13 without default features + `armor`, rpassword 7, both optional) and `Cargo.lock`; the shipped app's dependency tree is identical.
- CI: lint and test of the signer on windows-x64, macos-intel, macos-arm64 (test keys only).
- Docs: `docs/offline-signer-age-seeds.md` (owner-only migration of B and P keeping key IDs), edits to `docs/update-key-management.md`.
- Audit fixes: raw-seed and age-seed checks are separate (age needs no Unix mode or owner; raw keeps all Unix rules and stays forbidden on Windows); checks bound to one open handle, kind decided from bytes read; read-back of `seed-encrypt` output under age rules; third-party CCTV fixtures removed and replaced by own vectors; external age CLI interop both directions; exFAT check.
- Verified on Windows: seed_age 14 + signer 15 tests, core lib 362 with feature, fmt, clippy `-D warnings` for windows, aarch64-apple-darwin and x86_64-linux (check only for the Unix targets), `cargo check --workspace --all-targets`; UI dependency tree has no age/rpassword.

## Limitations (not verified)
- Typing a passphrase into the real hidden prompt (Windows console, macOS Terminal) is not automated; tests inject passphrases. Acceptance with a test key by the owner is required.
- Unix code paths were compiled (check/clippy) but not executed locally; CI runs them on both macOS runners.
- `seed-encrypt` itself is Unix only and was not run on Windows; its platform-neutral core and our `encrypt_seed` output were verified against the external age CLI.
- exFAT was tested on Windows only (create, sync, read back, load); macOS exFAT mode-bit semantics are covered by a unit test, not a real macOS volume.
- The external age CLI interop was run by hand (Windows, age v1.4.0), not in CI.
- Offline machine needs the new crates in its Cargo cache (`cargo fetch --locked` while online).

## Local verification follow-up (2026-12-22)
- Added an end-to-end command-dispatch test using two disposable age seeds: `public-key` → `key-status rotate` → `manifest` → test-root verifier. The same test checks wrong passphrase and missing key file.
- Windows signer tests: 16 passed, 1 ignored; core library: 362 passed, 2 ignored; `cargo fmt --check` and Windows Clippy with `-D warnings` passed. Windows release EXE built at `rust/target/release/release_signer.exe` (SHA-256 `c5a1e3b60e4bdc1e04f3d5c14a80364953836f3ea75d42e44e9dc6695c70a772`). No production seed was opened.
- The real interactive Windows Terminal prompt was not typed into. Cross-target Clippy was started and stopped after a macOS dead-code warning from the local test refactor; the 4/4 CI result is for the branch commit before these local edits. No commit or push.
- v0.5.2 release assets and metadata were not changed during this follow-up.

## Integration into main (2026-12-26)
- The approved tools used for the v0.6.x releases are built from commit `9b0bddf` of this branch; `main` had no `.seed.age` support until this PR.
- Committed the end-to-end command-flow test and its `run_with_args` refactor; `load_signing_key` is now `cfg(all(test, unix))` (it would have been dead code on macOS).
- Merged `main` (v0.6.2). One conflict in `update/mod.rs`: kept the gated `seed_age`, dropped `state` (removed on `main`). No version change.
- Windows: fmt, workspace Clippy and tests, signer-feature Clippy and core tests passed (test keys only). The app's dependency tree is identical to `main` for Windows and both macOS targets; every `main` package version is kept in `Cargo.lock`.
- The approved EXEs were not rebuilt or replaced. A rebuild from this code is a new binary and needs separate approval and new pinned hashes.

## Next actions
- Required CI on the PR, then a short independent audit (Antigravity). Do not merge before the owner accepts.
- After acceptance: centralise signing materials in `aum-signing`, drop the Python dependency on another project, remove the extra worktree.
