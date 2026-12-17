#!/usr/bin/env python3
"""Prepare the UNSIGNED key-status.json and release-manifest.json for review.

Public data only: it reads the final release assets (names, sizes, SHA-256) and
the public half of key P. It never reads a seed and signs nothing; signing is
the owner's offline step (docs/release-signing-v0.5.0.md).

  prepare-release-docs.py --version 0.5.0 --assets-dir DIR --out DIR \
      --p-public <64 hex> [--status-id 1] [--sequence 1]

Recognised asset names in --assets-dir (any subset, at least one):
  Agent-Usage-Monitor-<v>-macOS-Intel.dmg
  Agent-Usage-Monitor-<v>-macOS-Apple-Silicon.dmg
  AgentUsageMonitor-<v>-win-x64-setup.exe
  AgentUsageMonitor-<v>-win-x64-portable.zip
"""
import argparse, hashlib, json, os, sys, time

PREFIX = "https://github.com/valenticus/agent-usage-monitor/releases/download/"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--version", required=True)
    ap.add_argument("--assets-dir", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--p-public", required=True, help="64 hex chars, public key P")
    ap.add_argument("--status-id", type=int, default=1)
    ap.add_argument("--sequence", type=int, default=1)
    ap.add_argument("--valid-days", type=int, default=364, help="max 365")
    a = ap.parse_args()

    v = a.version
    if not (1 <= a.valid_days <= 365):
        sys.exit("valid-days must be 1..365")
    pub = bytes.fromhex(a.p_public)
    if len(pub) != 32:
        sys.exit("p-public must be 32 bytes (64 hex)")
    key_id = hashlib.sha256(pub).hexdigest()[:16]

    wanted = [
        (f"Agent-Usage-Monitor-{v}-macOS-Intel.dmg", "macos", "x86_64", "dmg"),
        (f"Agent-Usage-Monitor-{v}-macOS-Apple-Silicon.dmg", "macos", "arm64", "dmg"),
        (f"AgentUsageMonitor-{v}-win-x64-setup.exe", "windows", "x86_64", "installer"),
        (f"AgentUsageMonitor-{v}-win-x64-portable.zip", "windows", "x86_64", "portable"),
    ]
    artifacts = []
    for name, platform, arch, dist in wanted:
        path = os.path.join(a.assets_dir, name)
        if not os.path.isfile(path):
            continue
        data = open(path, "rb").read()
        artifacts.append({
            "platform": platform, "arch": arch, "distribution": dist,
            "name": name, "url": f"{PREFIX}v{v}/{name}",
            "size": len(data), "sha256": hashlib.sha256(data).hexdigest(),
        })
    if not artifacts:
        sys.exit("no recognised assets found")

    now = int(time.time())
    status = {
        "schema": 1, "channel": "production", "statement_id": a.status_id,
        "issued_at": now, "valid_until": now + a.valid_days * 86400,
        "release_keys": [{"key_id": key_id, "public_key": a.p_public.lower(),
                          "not_before": now}],
        "revoked_key_ids": [], "version_ceiling": v,
        "sequence_floor": 0, "sequence_ceiling": 1000,
    }
    manifest = {
        "schema": 1, "channel": "production", "key_id": key_id,
        "key_status_id": a.status_id, "version": v, "sequence": a.sequence,
        "published_at": now, "artifacts": artifacts, "revoked_versions": [],
    }
    os.makedirs(a.out, exist_ok=True)
    for fname, doc in (("key-status.json", status), ("release-manifest.json", manifest)):
        target = os.path.join(a.out, fname)
        if os.path.exists(target):
            sys.exit(f"{target} exists; refusing to overwrite")
        with open(target, "wb") as f:
            f.write(json.dumps(doc, separators=(",", ":")).encode())
    print(f"key_id(P)={key_id}")
    for art in artifacts:
        print(f"{art['sha256']}  {art['name']}  ({art['size']} bytes)")
    print("Review both files byte by byte, then sign them offline within one hour.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
