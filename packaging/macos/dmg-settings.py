"""dmgbuild settings for the Agent Usage Monitor installer image.

dmgbuild writes Finder's .DS_Store layout directly; no Finder UI automation and no
Finder preference is involved. Values come from build-dmgs.sh via -D defines so the
Intel and Apple Silicon images share one layout. Coordinates are Finder content points.
"""

import os
import types

import dmgbuild.core as _core

win_w, win_h = int(defines["win_w"]), int(defines["win_h"])  # noqa: F821
icon_y = int(defines["icon_y"])  # noqa: F821
app_name = defines["app_name"]  # noqa: F821

format = "UDZO"  # noqa: A001
filesystem = "HFS+"
files = [(defines["app"], app_name)]  # noqa: F821
symlinks = {"Applications": "/Applications"}
# Single 1x PNG. (A @2x sibling would make dmgbuild build a HiDPI TIFF; not used.)
background = defines["background"]  # noqa: F821

# dmgbuild 1.6.5 also writes a `pBBk` bookmark whose path is relative to the volume root.
# On this macOS, Finder prefers that bookmark over the alias and then shows its default
# background (owner QA of disposable variants: alias only renders, volume-relative
# bookmark does not). Skip the bookmark so Finder resolves the standard `icvp` alias,
# which mac_alias builds for the real file on the real volume. The version is pinned in
# dmg-requirements.txt; verify-dmg-layout.py asserts the record is absent.
_core.Bookmark = types.SimpleNamespace(for_file=lambda _path: None)

window_rect = ((120, 100), (win_w, win_h))
default_view = "icon-view"
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
arrange_by = None
icon_size = int(defines["icon_size"])  # noqa: F821
text_size = 12
label_pos = "bottom"
icon_locations = {
    app_name: (int(defines["app_x"]), icon_y),  # noqa: F821
    "Applications": (int(defines["apps_x"]), icon_y),  # noqa: F821
}
hide = [".background.png"]  # noqa: F821
