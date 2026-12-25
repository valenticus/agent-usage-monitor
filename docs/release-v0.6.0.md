# v0.6.0 release order and offline signing

> **Superseded (2026-12-25).** v0.6.0 reached only the Microsoft Store; its GitHub release is an
> unpublished draft. The Mac/DMG signing steps below were **not** used. The verified Windows
> procedure with two USB sticks is in [release-v0.6.1.md](release-v0.6.1.md).

Status: **draft for the owner's approval.** Nothing here authorises a merge, tag, signature or
publication; each is a separate owner decision. The commands below have not been run.
Keys: [update-key-management.md](update-key-management.md).
[release-signing-v0.5.0.md](release-signing-v0.5.0.md) covers the first release only (`bootstrap`,
IDs `1 1`) and must **not** be replayed for v0.6.0.

## Published trust chain (public data, read 2026-12-25 from the GitHub releases)

| Release | `statement_id` | `sequence` | Root `B` | Release key `P` |
| --- | ---: | ---: | --- | --- |
| v0.5.0 | 1 | 1 | `750c0e542ff0ff4a` | `ec4f35f41ed14031` |
| v0.5.2 (latest) | 3 | 3 | same | same |
| **v0.6.0** | **4** | **4** | same | same |

**No key is rotated.** v0.6.0 issues a new status statement (4) signed by the unchanged root `B` and
listing the unchanged release key `P`. The signer command is named `key-status rotate`, but here it
only publishes the next statement. Changing `B` or `P` is a different procedure and out of scope.

## Signer compatibility (by reading the code, not by a build)

- `release_signer.rs`, `offline_signer.rs`, `manifest.rs` and `rollback.rs` are unchanged since
  v0.5.2; `trust.rs` changed only the `macos-qa` test root. The document and signature formats are the
  ones v0.5.2 shipped, so v0.5.x clients on Windows and macOS read v0.6.0 documents.
- The signer loads private keys on **Unix only** and fails closed on Windows. Sign on the Mac; one
  signature pair serves all four packages.
- CI does not build the `offline-signer` feature, so steps 1 and 4 build and test it on the Mac.

## Rules for every command block

Run on the Mac, in `bash`, with strict mode: start with `bash`, then `set -euo pipefail`. A failed
command ends that shell. **Stop, do not skip the step and do not edit a document to make a check
pass.** Every block from step 4 on starts with `source "$HOME/AUM-release-0.6.0/env.sh"`; all paths
are absolute, so the current directory does not matter.

## Order

1. **Signer preflight (online, no keys)**, on the pull request head, to fail early:
   ```sh
   REPO=$(git rev-parse --show-toplevel)     # run inside the clone to be released
   ( cd "$REPO/rust"
     cargo fetch --locked
     cargo test --locked -p agent-usage-monitor-core --features offline-signer offline_signer
     cargo test --locked -p agent-usage-monitor-core --features offline-signer --bin release_signer )
   ```
   The second test command runs the CLI tests of `release_signer` (key-file loading; Unix only). Both
   must run at least one test and pass.
2. **Approve the documents**, put the release date into `CHANGELOG.md`, commit everything except the
   READMEs, `docs/update-checker.md` and the Homebrew cask (their links do not exist yet).
3. **Pull request into `main`**, all required checks green (Rust CI and macOS DMGs), owner merges.
4. **Fix the release commit.** Everything from here on comes from one full merge SHA.
   ```sh
   export GH_REPO=valenticus/agent-usage-monitor
   RELEASE_SHA=$(gh pr view <PR number> --json mergeCommit -q .mergeCommit.oid)
   WORK=$HOME/AUM-release-0.6.0
   mkdir -m 700 "$WORK"                      # fails if it already exists
   cat > "$WORK/env.sh" <<EOF
   export GH_REPO=$GH_REPO RELEASE_SHA=$RELEASE_SHA
   export WORK="$WORK" REPO="$WORK/src" ASSETS="$WORK/assets" CARGO_TARGET_DIR="$WORK/target"
   EOF
   source "$WORK/env.sh"
   git clone "https://github.com/$GH_REPO.git" "$REPO"
   git -C "$REPO" checkout --detach "$RELEASE_SHA"
   test "$(git -C "$REPO" rev-parse HEAD)" = "$RELEASE_SHA"
   test -z "$(git -C "$REPO" status --porcelain)"
   ( cd "$REPO/rust"
     cargo fetch --locked
     cargo test --locked -p agent-usage-monitor-core --features offline-signer offline_signer
     cargo test --locked -p agent-usage-monitor-core --features offline-signer --bin release_signer
     cargo build --locked --release -p agent-usage-monitor-core --features offline-signer --bin release_signer
     cargo build --locked -p agent-usage-monitor-core --bin verify_macos_release )
   shasum -a 256 "$CARGO_TARGET_DIR/release/release_signer" \
     "$CARGO_TARGET_DIR/debug/verify_macos_release" | tee "$WORK/tools.sha256"
   ```
5. **Take the final packages from CI runs of exactly `RELEASE_SHA`.** The Rust CI run is the push run
   of the merge commit. The DMG workflow is started by hand, so `main` must still be at that commit.
   ```sh
   source "$HOME/AUM-release-0.6.0/env.sh"
   RUST_RUN=$(gh run list --workflow rust.yml --branch main --event push --commit "$RELEASE_SHA" \
     --json databaseId,conclusion -q 'map(select(.conclusion=="success"))[0].databaseId')
   test "$(gh run view "$RUST_RUN" --json headSha,conclusion -q '.headSha+" "+.conclusion')" = "$RELEASE_SHA success"

   test "$(gh api "repos/$GH_REPO/commits/main" -q .sha)" = "$RELEASE_SHA"
   gh workflow run macos-dmg.yml --ref main
   ```
   Wait for the DMG run to finish, then:
   ```sh
   source "$HOME/AUM-release-0.6.0/env.sh"
   RUST_RUN=$(gh run list --workflow rust.yml --branch main --event push --commit "$RELEASE_SHA" \
     --json databaseId,conclusion -q 'map(select(.conclusion=="success"))[0].databaseId')
   DMG_RUN=$(gh run list --workflow macos-dmg.yml --event workflow_dispatch --commit "$RELEASE_SHA" \
     --json databaseId,conclusion -q 'map(select(.conclusion=="success"))[0].databaseId')
   test "$(gh run view "$DMG_RUN" --json headSha -q .headSha)" = "$RELEASE_SHA"

   gh run download "$RUST_RUN" -n "agent-usage-monitor-windows-packages-$RELEASE_SHA" -D "$WORK/dl/win"
   gh run download "$RUST_RUN" -n "agent-usage-monitor-msix-unsigned-$RELEASE_SHA" -D "$WORK/dl/msix"
   gh run download "$DMG_RUN" -n "aum-macos-dmgs-$RELEASE_SHA" -D "$WORK/dl/mac"
   ( cd "$WORK/dl/mac" && shasum -a 256 -c ./*.sha256 )

   mkdir "$ASSETS"
   cp "$WORK/dl/mac/Agent-Usage-Monitor-0.6.0-macOS-Intel.dmg" \
      "$WORK/dl/mac/Agent-Usage-Monitor-0.6.0-macOS-Apple-Silicon.dmg" \
      "$WORK/dl/win/AgentUsageMonitor-0.6.0-win-x64-setup.exe" \
      "$WORK/dl/win/AgentUsageMonitor-0.6.0-win-x64-portable.zip" "$ASSETS/"
   ( cd "$ASSETS" && shasum -a 256 \
       Agent-Usage-Monitor-0.6.0-macOS-Apple-Silicon.dmg Agent-Usage-Monitor-0.6.0-macOS-Intel.dmg \
       AgentUsageMonitor-0.6.0-win-x64-portable.zip AgentUsageMonitor-0.6.0-win-x64-setup.exe \
       > SHA256SUMS.txt && shasum -a 256 -c SHA256SUMS.txt )
   printf 'RELEASE_SHA %s\nrust run %s\ndmg run %s\n' "$RELEASE_SHA" "$RUST_RUN" "$DMG_RUN" > "$WORK/provenance.txt"
   ( cd "$WORK/dl" && shasum -a 256 msix/*.msix ) >> "$WORK/provenance.txt"
   ```
   The MSIX from the same run is the one for the separate Store submission. CI keeps artifacts 14
   days. Never rebuild a package after this step; if one must change, start again from step 4.
6. **Check the Windows files on a real machine** (copy them from `$ASSETS`, compare SHA-256 there):
   clean install, install over v0.5.2 and the portable ZIP. This replaces the installed AUM and needs
   the owner's approval.
7. **Tag** exactly `RELEASE_SHA`:
   ```sh
   source "$HOME/AUM-release-0.6.0/env.sh"
   git -C "$REPO" tag -a v0.6.0 -m v0.6.0 "$RELEASE_SHA"
   git -C "$REPO" push origin refs/tags/v0.6.0
   test "$(git -C "$REPO" ls-remote origin 'refs/tags/v0.6.0^{}' | cut -f1)" = "$RELEASE_SHA"
   ```
8. **Prepare the unsigned documents and compare them with the published pair (online).**
   ```sh
   source "$HOME/AUM-release-0.6.0/env.sh"
   PREV="$WORK/prev"; mkdir "$PREV"
   test "$(gh release view --json tagName -q .tagName)" = v0.5.2
   gh release download v0.5.2 -D "$PREV" -p key-status.json -p key-status.json.sig \
     -p release-manifest.json -p release-manifest.json.sig \
     -p 'Agent-Usage-Monitor-0.5.2-macOS-*.dmg'
   # The published pair must verify against the compiled-in production root:
   "$CARGO_TARGET_DIR/debug/verify_macos_release" \
     "$PREV/key-status.json" "$PREV/key-status.json.sig" \
     "$PREV/release-manifest.json" "$PREV/release-manifest.json.sig" 0.5.2 \
     "$PREV/Agent-Usage-Monitor-0.5.2-macOS-Intel.dmg" \
     "$PREV/Agent-Usage-Monitor-0.5.2-macOS-Apple-Silicon.dmg"

   python3 -I "$REPO/packaging/release-keys/prepare-release-docs.py" --version 0.6.0 \
     --assets-dir "$ASSETS" --out "$WORK/docs" --status-id 4 --sequence 4 \
     --p-public 41dd9787e8d1f0a72bf90e06a22cda80227f06b34500268607127e1f40d7abbd

   cat > "$WORK/check.py" <<'PY'
   import hashlib, json, os, sys, time

   prev_dir, docs, assets = sys.argv[1:4]
   signed = sys.argv[4:] == ["signed"]   # after signing: everything except the one-hour limit
   P = "41dd9787e8d1f0a72bf90e06a22cda80227f06b34500268607127e1f40d7abbd"
   URL = "https://github.com/valenticus/agent-usage-monitor/releases/download/v0.6.0/"
   WANT = {
       "Agent-Usage-Monitor-0.6.0-macOS-Apple-Silicon.dmg": ("macos", "arm64", "dmg"),
       "Agent-Usage-Monitor-0.6.0-macOS-Intel.dmg": ("macos", "x86_64", "dmg"),
       "AgentUsageMonitor-0.6.0-win-x64-portable.zip": ("windows", "x86_64", "portable"),
       "AgentUsageMonitor-0.6.0-win-x64-setup.exe": ("windows", "x86_64", "installer"),
   }

   def need(ok, what):
       if not ok:
           sys.exit("CHECK FAILED: " + what)

   def load(folder, name):
       with open(os.path.join(folder, name), "rb") as f:
           return json.load(f)

   ps, pm = load(prev_dir, "key-status.json"), load(prev_dir, "release-manifest.json")
   s, m = load(docs, "key-status.json"), load(docs, "release-manifest.json")
   now = time.time()
   pid = hashlib.sha256(bytes.fromhex(P)).hexdigest()[:16]

   need(set(s) == set(ps) and set(m) == set(pm), "field names differ from the published documents")
   need(s["schema"] == ps["schema"] == 1 and m["schema"] == pm["schema"] == 1, "schema")
   need(ps["channel"] == pm["channel"] == s["channel"] == m["channel"] == "production", "channel")
   need(ps["statement_id"] == 3 and s["statement_id"] == 4, "statement_id must go 3 -> 4")
   need(pm["sequence"] == 3 and m["sequence"] == 4, "sequence must go 3 -> 4")
   need(m["key_status_id"] == s["statement_id"], "manifest key_status_id")
   need(s["sequence_floor"] == ps["sequence_floor"] == 0, "sequence_floor")
   need(s["sequence_ceiling"] == ps["sequence_ceiling"] == 1000, "sequence_ceiling")
   need(ps["version_ceiling"] == "0.5.2" and s["version_ceiling"] == "0.6.0", "version_ceiling")
   need(m["version"] == "0.6.0", "manifest version")
   # Revocation history may only grow. The generator always writes empty lists.
   need(set(ps["revoked_key_ids"]) <= set(s["revoked_key_ids"]), "a revoked key disappeared")
   need(set(pm["revoked_versions"]) <= set(m["revoked_versions"]), "a revoked version disappeared")
   need(pid not in s["revoked_key_ids"] and "0.6.0" not in m["revoked_versions"], "self-revoked")
   # Trust policy: the same single release key, a fresh statement of at most 365 days.
   keys = lambda d: [(k["key_id"], k["public_key"]) for k in d["release_keys"]]
   need(keys(s) == keys(ps) == [(pid, P)], "release_keys changed")
   need(m["key_id"] == pm["key_id"] == pid, "manifest key_id")
   need(ps["issued_at"] < s["issued_at"] <= now, "issued_at")
   need(0 < s["valid_until"] - s["issued_at"] <= 365 * 86400, "validity period")
   need(s["release_keys"][0]["not_before"] <= m["published_at"] <= now, "not_before / published_at")
   need(signed or now - s["issued_at"] < 3600, "documents older than one hour: regenerate them")

   # Exactly four packages; any difference is an error.
   arts = m["artifacts"]
   need(len(arts) == 4 and sorted(a["name"] for a in arts) == sorted(WANT), "artifact names")
   sums = []
   for a in arts:
       name = a["name"]
       need((a["platform"], a["arch"], a["distribution"]) == WANT[name], name + ": platform")
       need(a["url"] == URL + name, name + ": url")
       with open(os.path.join(assets, name), "rb") as f:
           data = f.read()
       digest = hashlib.sha256(data).hexdigest()
       need(a["size"] == len(data), name + ": size")
       need(a["sha256"] == digest, name + ": sha256")
       sums.append(digest + "  " + name)
   with open(os.path.join(assets, "SHA256SUMS.txt"), encoding="ascii") as f:
       need(sorted(f.read().splitlines()) == sorted(sums), "SHA256SUMS.txt")
   print("ALL CHECKS PASSED")
   PY
   python3 -I "$WORK/check.py" "$PREV" "$WORK/docs" "$ASSETS"

   # Offline history: every production statement and manifest ever signed.
   : "${HISTORY:?set HISTORY to the folder with the offline signing history}"
   printf 'export HISTORY=%q\n' "$HISTORY" >> "$WORK/env.sh"
   cat > "$WORK/history.py" <<'PY'
   import json, pathlib, sys

   history, docs = map(pathlib.Path, sys.argv[1:3])

   def need(ok, what):
       if not ok:
           sys.exit("CHECK FAILED: " + what)

   statements, manifests = [], []
   for path in history.rglob("*.json"):
       d = json.loads(path.read_bytes())
       if not isinstance(d, dict) or d.get("channel") != "production":
           continue
       if "statement_id" in d:
           statements.append(d)
       elif "sequence" in d:
           manifests.append(d)
   need(statements and manifests, "history holds no production statement or no manifest")
   top_statement = max(d["statement_id"] for d in statements)
   top_sequence = max(d["sequence"] for d in manifests)
   print("history: max statement_id", top_statement, "max sequence", top_sequence)
   need(top_statement == 3, "max statement_id in history must be 3")
   need(top_sequence == 3, "max sequence in history must be 3")

   s = json.loads((docs / "key-status.json").read_bytes())
   m = json.loads((docs / "release-manifest.json").read_bytes())
   for d in statements:
       need(set(d["revoked_key_ids"]) <= set(s["revoked_key_ids"]), "a revoked key is missing")
   for d in manifests:
       need(set(d["revoked_versions"]) <= set(m["revoked_versions"]), "a revoked version is missing")
   print("HISTORY CHECK PASSED")
   PY
   python3 -I "$WORK/history.py" "$HISTORY" "$WORK/docs"
   ```
   The history must contain the published statement 3 and manifest 3 and nothing newer; if a maximum
   is different, find out why before signing. Read both new JSON files. If the latest published pair
   is no longer statement 3 / sequence 3, stop.
9. **Sign (go offline, within an hour of step 8).**
   ```sh
   source "$HOME/AUM-release-0.6.0/env.sh"
   test "$(git -C "$REPO" rev-parse HEAD)" = "$RELEASE_SHA"
   test -z "$(git -C "$REPO" status --porcelain)"
   shasum -a 256 -c "$WORK/tools.sha256"
   python3 -I "$WORK/check.py" "$WORK/prev" "$WORK/docs" "$ASSETS"
   python3 -I "$WORK/history.py" "$HISTORY" "$WORK/docs"
   R="$CARGO_TARGET_DIR/release/release_signer"; D="$WORK/docs"

   ( hdiutil attach -nobrowse /Volumes/transcend/AUM-offline/AUM-B.dmg
     trap 'hdiutil detach /Volumes/AUM-B' EXIT
     cp /Volumes/AUM-B/keys/B.pub "$WORK/B.pub"
     "$R" key-status rotate production /Volumes/AUM-B/keys/B.seed \
       "$D/key-status.json" "$D/key-status.json.sig" \
       "$WORK/prev/key-status.json" "$WORK/prev/key-status.json.sig" 3 "$WORK/B.pub" )

   ( hdiutil attach -nobrowse "$HOME/AUM-offline-backup/AUM-P.dmg"
     trap 'hdiutil detach /Volumes/AUM-P' EXIT
     "$R" manifest production /Volumes/AUM-P/keys/P.seed \
       "$D/release-manifest.json" "$D/release-manifest.json.sig" \
       "$D/key-status.json" "$D/key-status.json.sig" "$WORK/B.pub" 4 4 )
   ```
10. **Verify the signed documents and assemble the nine files.**
    ```sh
    source "$HOME/AUM-release-0.6.0/env.sh"
    D="$WORK/docs"
    mkdir "$WORK/stage"
    cp "$ASSETS"/Agent-Usage-Monitor-0.6.0-macOS-*.dmg "$ASSETS"/AgentUsageMonitor-0.6.0-win-x64-* \
       "$ASSETS/SHA256SUMS.txt" "$D"/key-status.json{,.sig} "$D"/release-manifest.json{,.sig} "$WORK/stage/"
    test "$(ls -A "$WORK/stage" | wc -l | tr -d ' ')" = 9
    ( cd "$WORK/stage" && shasum -a 256 -c SHA256SUMS.txt )
    S="$WORK/stage"
    # Signatures of the signed documents (and the two DMGs), on the files to be uploaded:
    "$CARGO_TARGET_DIR/debug/verify_macos_release" \
      "$S/key-status.json" "$S/key-status.json.sig" \
      "$S/release-manifest.json" "$S/release-manifest.json.sig" 0.6.0 \
      "$S/Agent-Usage-Monitor-0.6.0-macOS-Intel.dmg" \
      "$S/Agent-Usage-Monitor-0.6.0-macOS-Apple-Silicon.dmg"
    # All four packages against that signed manifest (name, platform, URL, size, SHA-256):
    python3 -I "$WORK/check.py" "$WORK/prev" "$S" "$S" signed
    ```
    Both commands must pass: `verify_macos_release` alone does not check the two Windows packages.
    Then keep both signed pairs (status and manifest) in the offline history.
11. **Draft release, then verify what GitHub holds.**
    ```sh
    source "$HOME/AUM-release-0.6.0/env.sh"
    gh release create v0.6.0 --verify-tag --draft --title v0.6.0 \
      --notes-file "$REPO/docs/release-notes/v0.6.0.md" "$WORK/stage"/*
    mkdir "$WORK/draft"; gh release download v0.6.0 -D "$WORK/draft"
    test "$(gh release view v0.6.0 --json isDraft -q .isDraft)" = true
    diff <(ls -A "$WORK/stage" | sort) <(gh release view v0.6.0 --json assets -q '.assets[].name' | sort)
    diff <(ls -A "$WORK/stage" | sort) <(ls -A "$WORK/draft" | sort)
    for f in "$WORK/stage"/*; do cmp "$f" "$WORK/draft/$(basename "$f")"; done
    ( cd "$WORK/draft" && shasum -a 256 -c SHA256SUMS.txt )
    ```
12. **Quarantine and Gatekeeper check of a browser download.** Signed in as the owner, download both
    DMGs from the draft release page **with a browser** (not `gh` or `curl`, which set no quarantine).
    ```sh
    source "$HOME/AUM-release-0.6.0/env.sh"
    for flavor in Intel Apple-Silicon; do
      f="$HOME/Downloads/Agent-Usage-Monitor-0.6.0-macOS-$flavor.dmg"
      xattr -p com.apple.quarantine "$f"        # fails if the file is not quarantined
      cmp "$f" "$WORK/stage/$(basename "$f")"
    done
    ```
    Then open each DMG and run `codesign --verify --deep --strict` and `codesign -dv` on the app
    inside: the app is ad-hoc signed (`Signature=adhoc`); the DMG itself is not signed and nothing is
    notarized. On the Intel Mac, copy the Intel app to Applications and confirm that Gatekeeper blocks
    the first launch and that **Open Anyway** starts it (replaces the installed AUM: owner's approval).
    The Apple Silicon app can be launched only on Apple Silicon.
13. **Publish only after steps 11 and 12 passed**: clients read `releases/latest/download/`.
    ```sh
    source "$HOME/AUM-release-0.6.0/env.sh"
    gh release edit v0.6.0 --draft=false --latest
    test "$(gh api "repos/$GH_REPO/releases/latest" -q .tag_name)" = v0.6.0
    mkdir "$WORK/published"
    for f in "$WORK/stage"/*; do          # all nine, as the public gets them (no authentication)
      n=$(basename "$f")
      curl -fsSL "https://github.com/$GH_REPO/releases/latest/download/$n" -o "$WORK/published/$n"
      cmp "$f" "$WORK/published/$n"
    done
    test "$(ls -A "$WORK/published" | wc -l | tr -d ' ')" = 9
    ( cd "$WORK/published" && shasum -a 256 -c SHA256SUMS.txt )
    ```
14. **Right after publishing:** a real in-app update from the published v0.5.2 on Windows (installer and
    portable) and on macOS. This cannot be tested earlier.
15. **After that:** commit the READMEs, `docs/update-checker.md` and the cask (version and both
    SHA-256), update `valenticus/homebrew-tap`, run the cask check. Microsoft Store is a separate
    submission.

## If the published release is broken (emergency)

- Turning the release back into a draft returns `latest` to v0.5.2. This **only stops new offers**.
  Hiding is a production action that needs the owner's approval. Then verify that `latest` really
  serves v0.5.2 again (repeat after a few minutes if a cached answer is still served):
  ```sh
  source "$HOME/AUM-release-0.6.0/env.sh"
  gh release edit v0.6.0 --draft=true
  test "$(gh api "repos/$GH_REPO/releases/latest" -q .tag_name)" = v0.5.2
  mkdir "$WORK/after-hide"
  for n in key-status.json key-status.json.sig release-manifest.json release-manifest.json.sig; do
    curl -fsSL "https://github.com/$GH_REPO/releases/latest/download/$n" -o "$WORK/after-hide/$n"
    cmp "$WORK/prev/$n" "$WORK/after-hide/$n"
  done
  ```
- It **does not stop update transactions already started**. A client that has downloaded or staged
  v0.6.0, or is installing it, continues from its local copy of the signed documents without asking
  the server again. There is no remote stop: tell affected users what to do (let it finish, then fix
  forward, or install the previous official package by hand).
- A client that already accepted statement 4 rejects statement 3 as a replay, so it sees no update
  until a newer release. Fix forward with v0.6.1 (statement 5, sequence 5). To revoke 0.6.0 itself,
  `prepare-release-docs.py` needs a reviewed change first: it always writes empty revocation lists.
- Never re-sign or replace files under the v0.6.0 tag.

## Open risks (none of them is accepted)

A risk stays **open** until the owner accepts it explicitly, by name; approving this document or the
release order is not acceptance.

- macOS v0.5.x update risk (S1): see [state](state/integration-v0.6.0.md). The release notes give a
  manual workaround; the cause is not established.
- Not verified: physical Apple Silicon, Developer ID/notarization, browser-download Gatekeeper (until
  step 12), clean Windows machine without the Visual C++ Redistributable, MSIX runtime.
- The other open items of the [state checklist](state/integration-v0.6.0.md), including the TOCTOU
  boundaries and the known macOS and Windows interface defects.
