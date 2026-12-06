# State: docs/readme-visual-consistency

## Goal and constraints
- Docs-only polish of README screenshot presentation for v0.4.1; no app code, text, link or release changes.

## Done
- Settings, Notifications and About screenshots tightened: empty background bands cut from the existing images (no scaling, no redrawing); the seam is cross-faded in the background only. Windows and macOS windows keep their original pixels.
- Tray screenshot: one empty band and the empty bottom edge trimmed.
- README: the four 640px images now use width="800", matching every other feature image (hero stays 900 as the banner).

## Sizes (px, before -> after)
- settings-dark / settings-light / about: 1000x800 -> 1000x740
- notifications: 1000x860 -> 1000x803
- tray: 1500x1174 -> 1500x1110

## Limits
- Source windows are 470px wide in 1000px canvases, so legibility gains come from the 640 -> 800 display width, not from re-capture. Fresh native captures were not taken.
- Rendering on github.com was checked from the PR branch only after push.

## Next actions
1. Review the PR; do not merge without the user's request.
