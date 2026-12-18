# macOS updater QA: health-timeout rollback and startup-recovery handoff

Independent QA for Codex on the Intel MacBook. Everything here uses the existing `macos-qa` build mode, the isolated QA settings folder
(`~/Library/Application Support/AUM macOS Updater QA`), the local controlled feed and QA-only keys that live outside the repository.
Production flags, trust anchors, version metadata, Gatekeeper and SIP are untouched. Never touch `/Applications/Agent Usage Monitor.app`
or the daily AUM process. Stop only processes you started.

## Prepared artifacts (rebuilt from the working tree that contains the M1/M2/L4/L5 changes)

| Item | Path / value |
| --- | --- |
| Old app 0.5.0 (install copy) | `~/Applications/AUM-health-timeout-qa-20261217/Agent Usage Monitor.app`, executable SHA-256 `3a0ec283b1f8641a5e5ba416a5e777ee516d3e4160d2f471b995956c0305072d` |
| New app 0.5.1 | `rust/target/macos-update-qa/health-timeout/v0.5.1/Agent Usage Monitor.app`, executable SHA-256 `aaeb6b16d3c4373e5ce9de1233464f118ccb0e096971f492541790583f3fe5f0` |
| Feed root | `rust/target/macos-update-qa/health-timeout/serve` (signed `release-manifest.json`, `key-status.json`, `v0.5.1/…dmg`) |
| DMG | `Agent-Usage-Monitor-0.5.1-macOS-Intel.dmg`, SHA-256 `7ee2a1160aa9562cddd0aadf4de272e259bde62e5058ed5296196573a5fa2361` (9,275,378 bytes; feed checksums in `…/health-timeout/SHA256SUMS-feed` |
| TLS | server cert/key and CA in `~/Documents/AUM-macos-self-update-qa-20261217/macOS-self-update-implementation/` (`feed-server.pem/.key`, `feed-ca.pem`); the app resolves `aum-update-qa.local:8443` to `127.0.0.1` itself |

The 0.5.1 build contains a `macos-qa`-only hook: while the file `$(getconf DARWIN_USER_TEMP_DIR)aum-qa-suppress-health`
(= `std::env::temp_dir()/aum-qa-suppress-health`) exists, the relaunched app stays alive but does not report health and logs
`MACOS_UPDATE_QA_HEALTH: report suppressed by QA marker`. Without the file 0.5.1 reports health normally.

## 0. Preconditions

```sh
git rev-parse HEAD && git status --short          # note the uncommitted M1/M2/L4/L5 diff
S="$HOME/Library/Application Support/AUM macOS Updater QA"
mkdir -p "$HOME/Documents/AUM-health-timeout-qa-evidence"
[ -e "$S" ] && mv "$S" "$S.backup-$(date +%Y%m%d%H%M%S)"   # start from a clean isolated QA profile
pgrep -fl agent-usage-monitor                        # only the daily /Applications one may be present
```

Start the feed (keep the PID; stop it afterwards):

```sh
cd rust/target/macos-update-qa/health-timeout/serve
python3 - <<'PY' &
import http.server, ssl, os
D = os.path.expanduser("~/Documents/AUM-macos-self-update-qa-20261217/macOS-self-update-implementation")
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(f"{D}/feed-server.pem", f"{D}/feed-server.key")
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 8443), http.server.SimpleHTTPRequestHandler)
srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
srv.serve_forever()
PY
echo $! > "$HOME/Documents/AUM-health-timeout-qa-evidence/feed.pid"
curl --resolve aum-update-qa.local:8443:127.0.0.1 --cacert "$HOME/Documents/AUM-macos-self-update-qa-20261217/macOS-self-update-implementation/feed-ca.pem" \
  -s -o /dev/null -w '%{http_code}\n' https://aum-update-qa.local:8443/release-manifest.json   # expect 200
```

Launch the old app with a visible log (stderr is `/dev/null` under `open`, so run the executable directly from Terminal, which the
earlier QA showed to work; `--qa-isolated --empty` are implied by the `macos-qa` feature):

```sh
APP="$HOME/Applications/AUM-health-timeout-qa-20261217/Agent Usage Monitor.app"
"$APP/Contents/MacOS/agent-usage-monitor" 2> "$HOME/Documents/AUM-health-timeout-qa-evidence/app-0.5.0.log" &
```

## 1. Settings preservation baseline

In Settings change two visible values that persist (for example language and one alert threshold). Record the settings file hash:

```sh
shasum -a 256 "$S"/*.json | tee "$HOME/Documents/AUM-health-timeout-qa-evidence/settings-before.sha256"
```

## 2. Physical rollback caused by health timeout

1. `touch "$(getconf DARWIN_USER_TEMP_DIR)aum-qa-suppress-health"`.
2. In the old app, Settings → Updates → check, accept the 0.5.1 offer, let AUM restart.
3. Expected: helper installs 0.5.1, `open` relaunches it, 0.5.1 stays alive without health for 30 s
   (`HEALTH_SECONDS`), then the helper stops it (SIGTERM, bounded 5 s, then SIGKILL, bounded 5 s: change L4) and restores 0.5.0, which
   relaunches. Record the timeline, the transaction id, the helper outcome and the final journal phase.
4. Pass criteria: installed bundle reports 0.5.0 again; `codesign --verify --deep --strict` passes; no 0.5.1 process remains
   (`pgrep -fl agent-usage-monitor` shows only the restored 0.5.0 and the daily app); rollback reason is the health timeout, not a relaunch
   failure; the helper process exits; the settings file hash equals `settings-before.sha256`; update journal is terminal and the next offer is possible.
5. Negative control: remove the marker, repeat the update; it must finish `Healthy` as 0.5.1 (previously proven at 8,187 ms readiness).

## 3. Startup-recovery handoff (L5), real production gate

Finding: `main.rs` ran `macos_startup_recovery_gate` only for `!qa_isolated`, and the `macos-qa` build is always isolated, so no QA
build ever entered startup recovery (the earlier run could not reach it). The QA build now runs the same gate
(`!qa_isolated || cfg!(feature = "macos-qa")`); non-QA builds are unchanged. A second QA-only hook makes the update **helper** die
(`_exit(137)`, like SIGKILL) exactly once, right after the application has exited and before the bundle is touched, when the one-shot
marker `$(getconf DARWIN_USER_TEMP_DIR)aum-qa-crash-helper-before-install` exists (the hook deletes the marker first). That leaves a
real unfinished journal (`WaitingForExit`), an untouched 0.5.0 bundle and no helper, so no manual `kill -9` race is needed.

Build for this scenario: `~/Applications/AUM-health-timeout-qa-20261217-recovery/Agent Usage Monitor.app` (0.5.0, see the hash in the
state document). Use it instead of the earlier installs; the feed and the 0.5.1 DMG are unchanged. Isolation: only the QA settings
folder (`AUM macOS Updater QA`), the QA instance lock and this copy are involved; never `/Applications`.

1. Start from a clean QA profile (move the existing one aside as in §0, copy your QA consent settings like in the earlier attempts).
   The suppress-health marker must be **absent**; `ls "$(getconf DARWIN_USER_TEMP_DIR)" | grep aum-qa` must list nothing.
2. `touch "$(getconf DARWIN_USER_TEMP_DIR)aum-qa-crash-helper-before-install"`.
3. Start the feed (§0) and launch the app from Terminal with stderr captured to the evidence folder. Updates → check → accept 0.5.1 →
   Restart. Expected: the app quits, the helper dies once; no helper process remains; the marker file is gone.
4. Verify the interrupted state before anything else: journal phase `WaitingForExit` (record the tx id), bundle still 0.5.0
   (`Info.plist` version, executable SHA-256, `codesign --verify --deep --strict`), no `agent-usage-monitor` process of the QA bundle.
5. Launch the same app again from Terminal with stderr captured. Expected log: `MACOS_UPDATE_QA_HANDOFF: helper spawned;
   ready_wait_ms=15000`, then `helper readiness acknowledged; elapsed_ms=<n>`; the launched app exits at once (the gate returns false).
   Flag any `elapsed_ms` above 5000 (the old recovery-only bound).
6. Record what the recovery helper does and the final journal phase. Recovery has no forward authorization
   (`RecoveryOnlyAuthorizer`), so a terminal rollback/failure of the interrupted update is an acceptable outcome; a half-swapped or
   unverifiable bundle, a second helper, a leftover process or a lost settings value is a FAIL.
7. Pass criteria: readiness acknowledged within 15 s; journal terminal; bundle is a complete signed 0.5.0 (or a complete healthy 0.5.1);
   no QA helper/app left running except the one you started; settings equal to the baseline (compare user-choice fields, the update-check
   timestamps may differ).

## 3a. Additional checks for the L4 and M1 changes

* L4: if the helper cannot confirm that the stopped 0.5.1 process is gone, it must **not** swap the bundle: log/journal must show the
  transaction left in `Installed` (`TxError::AumStillRunning`) and the 0.5.1 bundle untouched. This cannot be forced safely on a real
  process (never signal root-owned processes). Record it as covered by the unit test `health_timeout_with_an_unconfirmed_stop_replaces_no_bundle`
  and verify only the normal path (process confirmed gone, then swap) physically.
* M1: a separate bridge executable exists (`Contents/Helpers/agent-usage-monitor-claude-bridge`, short-lived, started by Claude's
  status line). It is intentionally not part of process discovery. Do **not** run it against a real Claude profile; optionally confirm
  `codesign --verify --deep --strict` on the restored bundle covers it.

## 4. Cleanup

Stop only the feed (`kill "$(cat "$HOME/Documents/AUM-health-timeout-qa-evidence/feed.pid")"`) and the QA app processes you started; remove the marker file; leave the
`.backup-*` profile in place; do not delete the evidence folder. Record all results, with PASS/FAIL/NOT RUN, in the branch state document.

## Explicit limitations

Intel only. Apple Silicon GUI runtime, downloaded-app Gatekeeper/quarantine behaviour, Developer ID/notarization and the Windows paths are
not covered and must not be claimed from this run.
