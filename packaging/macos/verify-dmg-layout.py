#!/usr/bin/env python3
"""Check the Finder layout persisted in a mounted DMG (run with the dmgbuild venv python).

Usage: verify-dmg-layout.py MOUNT APP_NAME WIN_W WIN_H ICON_SIZE APP_X APPS_X ICON_Y
Reads .DS_Store directly; opens no windows and touches no Finder setting.
"""

from __future__ import annotations

import os
import sys

from ds_store import DSStore
from mac_alias import Alias


def main() -> None:
    mount, app_name = sys.argv[1], sys.argv[2]
    win_w, win_h, icon_size, app_x, apps_x, icon_y = (int(v) for v in sys.argv[3:9])
    volume = os.path.basename(mount.rstrip("/"))
    root, items = {}, {}
    with DSStore.open(os.path.join(mount, ".DS_Store"), "r") as store:
        for entry in store:
            if entry.filename == ".":
                root[entry.code] = entry.value
            else:
                items[(entry.filename, entry.code)] = entry.value

    bwsp, icvp = root[b"bwsp"], root[b"icvp"]
    assert bwsp["WindowBounds"].endswith(f"{{{win_w}, {win_h}}}}}"), f"window bounds {bwsp['WindowBounds']}"
    assert root[b"icvl"] == b"icnv", "Finder view is not icon view"
    assert icvp["iconSize"] == float(icon_size), f"icon size {icvp['iconSize']}"
    assert icvp["arrangeBy"] == "none" and icvp["labelOnBottom"] is True
    assert icvp["backgroundType"] == 2, "background picture is not configured"
    assert b"pBBk" not in {code for (_, code) in items} and b"pBBk" not in root and b"pBB0" not in root, (
        "unexpected volume-relative background bookmark; Finder would ignore the background"
    )
    bg = os.path.join(mount, ".background.png")
    alias = Alias.from_bytes(icvp["backgroundImageAlias"])
    assert alias.volume.name == volume, f"alias volume {alias.volume.name!r} != {volume!r}"
    assert alias.target.filename == ".background.png" and alias.target.folder_cnid == 2, "alias target path"
    assert alias.target.cnid == os.stat(bg).st_ino, "alias file ID does not match the background file"
    assert alias.volume.posix_path == mount.rstrip("/"), f"alias mount path {alias.volume.posix_path!r}"

    app_pos, apps_pos = items[(app_name, b"Iloc")], items[("Applications", b"Iloc")]
    assert tuple(app_pos) == (app_x, icon_y), f"app icon at {app_pos}"
    assert tuple(apps_pos) == (apps_x, icon_y), f"Applications icon at {apps_pos}"
    assert app_pos[1] == apps_pos[1], "icons are not horizontally aligned"

    magic = open(bg, "rb").read(8)
    assert magic == b"\x89PNG\r\n\x1a\n", "background is not a PNG"
    width, height = int.from_bytes(open(bg, "rb").read(24)[16:20], "big"), int.from_bytes(open(bg, "rb").read(24)[20:24], "big")
    assert width >= win_w and height >= win_h, f"background {width}x{height} smaller than window"
    print(
        f"Layout verified: window {win_w}x{win_h}, icons {icon_size} pt at x={app_x}/{apps_pos[0]} y={icon_y}, "
        f"background PNG {width}x{height} aliased to {volume!r} (file ID {alias.target.cnid}), no pBBk"
    )


if __name__ == "__main__":
    main()
