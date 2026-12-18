# v0.5.0 release signing: exact owner commands (offline)

Owner-only. The agent never sees `B.seed`, `P.seed` or passphrases. Companion to
[update-key-management.md](update-key-management.md) §4 and §11. Releasing, tagging and
publishing stay separate owner decisions.

Public keys (compiled / authorised): `B` key ID `750c0e542ff0ff4a` (production anchor),
`P` key ID `ec4f35f41ed14031`, `P` public `41dd9787e8d1f0a72bf90e06a22cda80227f06b34500268607127e1f40d7abbd`.

## 0. Inputs

Final assets in one folder `$ASSETS` (never rebuilt after signing; any change needs a new signature):
`Agent-Usage-Monitor-0.5.0-macOS-Intel.dmg`, `Agent-Usage-Monitor-0.5.0-macOS-Apple-Silicon.dmg`
and, when built, `AgentUsageMonitor-0.5.0-win-x64-setup.exe`, `AgentUsageMonitor-0.5.0-win-x64-portable.zip`.
Check their SHA-256 against the build records first.

```sh
cd ~/Projects/agent-usage-monitor
export ASSETS=<folder with the final assets>
export WORK=$HOME/AUM-release-0.5.0 && mkdir -m 700 -p "$WORK"
R=rust/target/release/release_signer       # built by ceremony.sh preflight (offline, --locked)
```

## 1. Prepare and REVIEW the unsigned documents (public data only)

```sh
packaging/release-keys/prepare-release-docs.py --version 0.5.0 \
  --assets-dir "$ASSETS" --out "$WORK" \
  --p-public 41dd9787e8d1f0a72bf90e06a22cda80227f06b34500268607127e1f40d7abbd
cat "$WORK/key-status.json"; echo; cat "$WORK/release-manifest.json"; echo
```

Check: channel `production`, `statement_id` 1 (first status: bootstrap), P key ID above, every
`sha256`/`size` equals the asset, URLs `.../releases/download/v0.5.0/<name>`. The status is valid for
364 days and must be signed within one hour of preparation; otherwise re-run into a new folder.

## 2. Sign key-status with B (Wi-Fi off)

```sh
hdiutil attach -nobrowse /Volumes/transcend/AUM-offline/AUM-B.dmg     # passphrase prompt
cp /Volumes/AUM-B/keys/B.pub "$WORK/B.pub"
$R key-status bootstrap production /Volumes/AUM-B/keys/B.seed \
   "$WORK/key-status.json" "$WORK/key-status.json.sig" "$WORK/B.pub"
hdiutil detach /Volumes/AUM-B
```

## 3. Sign the manifest with P

```sh
hdiutil attach -nobrowse "$HOME/AUM-offline-backup/AUM-P.dmg"         # passphrase prompt
$R manifest production /Volumes/AUM-P/keys/P.seed \
   "$WORK/release-manifest.json" "$WORK/release-manifest.json.sig" \
   "$WORK/key-status.json" "$WORK/key-status.json.sig" "$WORK/B.pub" 1 1
hdiutil detach /Volumes/AUM-P
```

(`1 1` = authoritative status ID and trusted minimum ID; both 1 for the first release. Keep the
signed `key-status.json(.sig)` pair in your offline history: later releases use `key-status rotate`.)

## 4. Verify with the PRODUCTION verifier (production anchor B compiled in)

```sh
cd rust && cargo run --locked -p agent-usage-monitor-core --bin verify_macos_release -- \
  "$WORK/key-status.json" "$WORK/key-status.json.sig" \
  "$WORK/release-manifest.json" "$WORK/release-manifest.json.sig" 0.5.0 \
  "$ASSETS/Agent-Usage-Monitor-0.5.0-macOS-Intel.dmg" \
  "$ASSETS/Agent-Usage-Monitor-0.5.0-macOS-Apple-Silicon.dmg"
```

Release files to attach later (owner decision): the assets plus `key-status.json`, `key-status.json.sig`,
`release-manifest.json`, `release-manifest.json.sig`, `SHA256SUMS.txt`. Never attach `*.seed`, `*.enc` (`B.pub` is public).
