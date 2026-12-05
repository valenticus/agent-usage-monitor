#!/usr/bin/env python3
"""Write a portable SHA-256 sidecar without following its destination path."""

from __future__ import annotations

import hashlib
import os
import sys
import tempfile
from pathlib import Path


def write_checksum(artifact: Path, sidecar: Path) -> None:
    artifact = artifact.resolve(strict=True)
    sidecar_parent = sidecar.parent.resolve(strict=True)
    if artifact.parent != sidecar_parent:
        raise ValueError("artifact and checksum sidecar must share a directory")
    if not artifact.is_file():
        raise ValueError("artifact must be a regular file")

    digest = hashlib.sha256()
    with artifact.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    payload = f"{digest.hexdigest()}  {artifact.name}\n"

    descriptor, temporary_name = tempfile.mkstemp(
        prefix=f".{sidecar.name}.", suffix=".tmp", dir=sidecar_parent
    )
    try:
        with os.fdopen(descriptor, "w", encoding="utf-8", newline="\n") as temporary:
            temporary.write(payload)
            temporary.flush()
            os.fsync(temporary.fileno())
        os.replace(temporary_name, sidecar)
        directory_fd = os.open(sidecar_parent, os.O_RDONLY)
        try:
            os.fsync(directory_fd)
        finally:
            os.close(directory_fd)
    except BaseException:
        try:
            os.unlink(temporary_name)
        except FileNotFoundError:
            pass
        raise


def main() -> int:
    if len(sys.argv) != 3:
        print("Usage: write-dmg-checksum.py ARTIFACT SIDECAR", file=sys.stderr)
        return 2
    try:
        write_checksum(Path(sys.argv[1]), Path(sys.argv[2]))
    except (OSError, ValueError) as error:
        print(f"Could not write checksum sidecar: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
