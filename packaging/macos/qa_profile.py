"""Secure file creation for isolated synthetic macOS notification QA."""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any


def write_private_json(path: str | Path, value: dict[str, Any]) -> None:
    destination = Path(path)
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    descriptor = os.open(destination, flags, 0o600)
    try:
        with os.fdopen(descriptor, "w") as stream:
            json.dump(value, stream, indent=2)
            stream.write("\n")
        os.chmod(destination, 0o600, follow_symlinks=False)
    except BaseException:
        destination.unlink(missing_ok=True)
        raise
