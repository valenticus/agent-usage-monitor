# State: feat/v0.5.0-updater

## Goal and constraints
- F9.1: audit of F-9 Phase 1 and technical plan for the one-click updater (target v0.5.0). Documentation only.
- No updater implementation, no activation of the old checker, no version change (stays 0.4.1), no production-code change, no release, no merge.

## Done
- Branch created from `origin/main` 6cf697d (clean tree before start).
- Audit and architecture written: `docs/f9-updater-architecture.md` (F9.1.1–F9.1.6, decisions D1–D7, stage plan F9.2–F9.8, QA matrix).
- Verified: `cargo test -p agent-usage-monitor-ui --locked update` → 13 passed (old checker tests still green).
- Key findings: checker hidden by product-scope decision (`a20b91e`, `APP_UPDATES_ENABLED=false`); `automatic_update_checks_enabled` is always serialized so v0.3.0–v0.4.1 files hold a never-chosen `false` (needs tri-state); macOS has no transport and no distribution detection; Homebrew cask is at 0.4.0 vs release 0.4.1.

- Owner decisions D1–D5 recorded; D6/D7 specified; Windows Installer rollback, key-compromise policy, Homebrew/DMG QA blockers and the F9.2 scope added (`docs/f9-updater-architecture.md` sections 7, 10–15); key procedure in `docs/update-key-management.md`. No production key generated.

## Limitations (not verified, no Mac / no real install used)
- Homebrew Caskroom layout and `--appdir` behaviour, macOS permission continuity after bundle replacement, Gatekeeper behaviour, Inno silent-mode behaviour of the existing script, Store runtime.

## Next actions
1. Decisions final: D6 deferred to F9.6; D7 no `.iss` change (confirm in F9.4); D8 P signs manifests, B manages trust, no 2-of-2; Q1 no quarantine manipulation, one-click on macOS not guaranteed until F9.6 runtime QA.
2. F9.2: tri-state setting + channel detection + core skeleton (no network).

## Git state
- Base `origin/main` 6cf697d; branch `feat/v0.5.0-updater`; nothing committed or pushed.
