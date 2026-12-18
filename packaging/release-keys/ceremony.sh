#!/usr/bin/env bash
# Owner-run helper for the offline B/P key bootstrap (docs/update-key-management.md,
# docs/release-key-ceremony.md). It automates checks and mechanics only. It never
# prints, logs or transmits a private seed, and it never runs in CI.
#
#   ceremony.sh media     <B|P|B-BACKUP|P-BACKUP>   creates+mounts an encrypted 64 MB volume (you type its passphrase)
#   ceremony.sh preflight <key-dir>            checks + builds/hashes the signer
#   ceremony.sh generate  <B|P> <key-dir>      creates <NAME>.seed (0600), <NAME>.pub, <NAME>.public.txt
#   ceremony.sh verify    <B|P> <key-dir>      re-derives the public key and compares it
#   ceremony.sh backup    <B|P> <key-dir> <backup-dir>   passphrase-encrypted copy + decrypt check
#
# <key-dir> must be on encrypted offline media (never in the repository, iCloud,
# Dropbox or other synced folders). Generate B and P in SEPARATE sessions on
# separate media, with networking off.
set -euo pipefail
umask 077

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
signer="$repo/rust/target/release/release_signer"

die() { echo "ceremony: $*" >&2; exit 1; }

name_of() { case "${1:-}" in B|P) echo "$1" ;; *) die "key name must be B or P" ;; esac; }

check_dir() {
  local dir="$1" real
  [ -d "$dir" ] || die "key directory does not exist: $dir"
  real="$(cd "$dir" && pwd -P)"
  case "$real/" in
    "$repo"/*) die "key directory is inside the repository" ;;
    */Library/Mobile\ Documents/*|*/iCloud*|*/Dropbox/*|*/Google\ Drive/*|*/OneDrive/*|*/CloudStorage/*)
      die "key directory looks cloud-synced: $real" ;;
  esac
  [ "$(stat -f %Lp "$real")" = "700" ] || die "key directory must have mode 0700 (chmod 700 '$real')"
  [ "$(stat -f %u "$real")" = "$(id -u)" ] || die "key directory is not owned by you"
  echo "$real"
}

build_signer() {
  (cd "$repo/rust" && cargo build --offline --locked --release \
    -p agent-usage-monitor-core --features offline-signer --bin release_signer) >&2
  [ -x "$signer" ] || die "signer was not built"
}

cmd="${1:-}"; shift || true
case "$cmd" in
  media)
    m="${1:-}"; case "$m" in B|P|B-BACKUP|P-BACKUP) ;; *) die "media name: B, P, B-BACKUP or P-BACKUP" ;; esac
    odir="${AUM_OFFLINE_DIR:-$HOME/AUM-offline}"
    mkdir -p "$odir"; odir="$(cd "$odir" && pwd -P)"
    case "$odir/" in "$repo"/*) die "image folder is inside the repository" ;; esac
    img="$odir/AUM-$m.dmg"
    dev() { stat -f %d "$1"; }  # filesystem id: one per volume
    here="$(dev "$odir")"
    for other in B P B-BACKUP P-BACKUP; do
      [ "$other" != "$m" ] || continue
      for f in "$odir/AUM-$other.dmg" "$HOME/AUM-offline/AUM-$other.dmg" "${AUM_OTHER_DIR:-/nonexistent}/AUM-$other.dmg"; do
        [ -e "$f" ] || continue
        same=$([ "$(dev "$(dirname "$f")")" = "$here" ] && echo yes || echo no)
        [ "$same" = yes ] || continue
        case "$m:$other" in
          B:B-BACKUP|B-BACKUP:B|P:P-BACKUP|P-BACKUP:P) die "$m and $other would share one volume/drive; use another drive via AUM_OFFLINE_DIR" ;;
          B:P|P:B) echo "WARNING: B and P images share one volume/drive; the guide recommends separate media." >&2 ;;
        esac
      done
    done
    [ ! -e "$img" ] || die "$img already exists"
    echo "Choose a UNIQUE passphrase for volume AUM-$m (hdiutil prompts; it is not stored)."
    hdiutil create -size 64m -fs APFS -encryption AES-256 -volname "AUM-$m" -type UDIF "$img"
    echo "Enter the passphrase again to mount it."
    hdiutil attach -nobrowse "$img" >/dev/null
    mkdir -m 700 "/Volumes/AUM-$m/keys"
    echo "Ready: /Volumes/AUM-$m/keys   (image: $img)"; echo "Image folder: $odir"
    ;;
  preflight)
    dir="$(check_dir "${1:?usage: preflight <key-dir>}")"
    if ifconfig 2>/dev/null | awk '/^en[0-9]+:/{i=$1} /status: active/{print i}' | grep -q .; then
      echo "WARNING: a network interface is active. Disable Wi-Fi/Ethernet before generating keys." >&2
    fi
    build_signer
    echo "key_dir=$dir"
    echo "signer_sha256=$(shasum -a 256 "$signer" | cut -d' ' -f1)"
    echo "source_commit=$(git -C "$repo" rev-parse HEAD)"
    echo "Record signer_sha256 and source_commit on paper (docs/update-key-management.md, step 1)."
    ;;
  generate)
    name="$(name_of "${1:-}")"; dir="$(check_dir "${2:?usage: generate <B|P> <key-dir>}")"
    [ -x "$signer" ] || build_signer
    for f in "$name.seed" "$name.pub" "$name.public.txt"; do
      [ ! -e "$dir/$f" ] || die "$dir/$f already exists; refusing to overwrite"
    done
    # 32 random bytes straight into a 0600 file; never echoed.
    dd if=/dev/urandom of="$dir/$name.seed" bs=32 count=1 2>/dev/null
    chmod 600 "$dir/$name.seed"
    [ "$(wc -c < "$dir/$name.seed" | tr -d ' ')" = "32" ] || die "seed has wrong length"
    "$signer" public-key "$dir/$name.seed" "$dir/$name.pub" > "$dir/$name.public.txt"
    cat "$dir/$name.public.txt"
    echo "Public data above is safe to send. NEVER send $name.seed anywhere."
    ;;
  verify)
    name="$(name_of "${1:-}")"; dir="$(check_dir "${2:?usage: verify <B|P> <key-dir>}")"
    [ -x "$signer" ] || build_signer
    [ "$(stat -f %Lp "$dir/$name.seed")" = "600" ] || die "$name.seed must have mode 0600"
    now="$("$signer" public-key "$dir/$name.seed")"
    [ "$now" = "$(cat "$dir/$name.public.txt")" ] || die "seed does not match $name.public.txt"
    [ "$(xxd -p -c 64 "$dir/$name.pub")" = "$(sed -n 's/^public_key=//p' <<<"$now")" ] || die "$name.pub mismatch"
    echo "OK: $name seed matches its recorded public key."
    echo "$now"
    ;;
  backup)
    name="$(name_of "${1:-}")"; dir="$(check_dir "${2:?usage: backup <B|P> <key-dir> <backup-dir>}")"
    out="${3:?usage: backup <B|P> <key-dir> <backup-dir>}"
    out="$(check_dir "$out")"
    [ ! -e "$out/$name.seed.enc" ] || die "$out/$name.seed.enc already exists"
    echo "Choose a UNIQUE passphrase for $name (prompted by openssl; not stored anywhere)."
    openssl enc -aes-256-cbc -pbkdf2 -iter 600000 -salt -in "$dir/$name.seed" -out "$out/$name.seed.enc"
    chmod 600 "$out/$name.seed.enc"
    echo "Decrypt check: enter the same passphrase again."
    want="$(shasum -a 256 < "$dir/$name.seed" | cut -d' ' -f1)"
    got="$(openssl enc -d -aes-256-cbc -pbkdf2 -iter 600000 -in "$out/$name.seed.enc" | shasum -a 256 | cut -d' ' -f1)"
    [ "$want" = "$got" ] || { rm -f "$out/$name.seed.enc"; die "backup did not decrypt to the same seed; removed"; }
    echo "OK: encrypted backup written to $out/$name.seed.enc and verified."
    ;;
  *) sed -n 2,12p "$0" >&2; exit 2 ;;
esac
