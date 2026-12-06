# State: docs/readme-visual-consistency

## Goal and constraints
- README presentation only for v0.4.1. Approved scope excludes any change to the PNG assets; no app code, text, link or release changes.

## Done
- README: the four images shown at 640px (settings-dark, settings-light, notifications, about) now use width="800", matching the other feature images. The hero stays at 900 as the banner.
- An earlier commit on this branch cropped five PNGs (about, notifications, settings-dark, settings-light, tray). That was outside the approved scope and has been reverted: all files under assets/ are byte-identical to main.

## Decisions (and why)
- No image is cropped, resized, re-encoded or regenerated; scope is display width only.

## Limits
- Source windows are ~470px wide in 1000px canvases, so the gain comes only from the larger display width. Empty space inside Settings, Notifications and About compositions is unchanged; fixing it needs a separate, approved asset task.
- Rendering was checked through the GitHub markdown API and raw file URLs, not in a browser.

## Next actions
1. Review the PR; do not merge without the user's request.
