# Test fixtures for the age seed files

Every file here was produced by this project, with a disposable TEST seed that is not a key of
the project: the 32 bytes `AUM test seed, not a real key!!!`, passphrase
`test-only passphrase for fixtures`. No third-party test vectors are included.

| File | Made by | What it checks |
| --- | --- | --- |
| `test-seed.age` | this project's own `encrypt_seed` (Windows, work factor 10) | portable decrypt on Windows and macOS in CI |
| `go-age-seed.age` | official `age` CLI v1.4.0 (Go reference implementation), `age -e -j batchpass`, work factor 12 | our reader accepts the reference implementation's binary files |
| `go-age-seed.armor.age` | same, with `-a` (ASCII armor) | the same, armored |

The must-fail cases (wrong passphrase, forged work factor, changed tag, trailing data) are made in the
tests by changing copies of these files, so no further files are stored.

Reverse direction (external `age -d` reading our files) cannot be a unit test; it is run by hand, see
`docs/offline-signer-age-seeds.md`.

Regenerate `test-seed.age`: `cargo test -p agent-usage-monitor-core --features offline-signer -- --ignored regenerate`.
