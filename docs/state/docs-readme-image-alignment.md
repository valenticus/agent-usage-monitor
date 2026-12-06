# State: docs/readme-image-alignment

## Goal and constraints
- README.md only: centre all showcase images and give Hero and feature images the same displayed width. No image file, text or link changes.

## Done
- Hero width 900 -> 800 (it was clamped to the content column, so it looked wider than the left-aligned 800px images).
- Each feature image wrapped in `<p align="center">`, width 800; GitHub adds max-width:100% and auto height, so aspect ratios are kept and phones scale down.

## Limits
- Rendering was checked on github.com in a headless browser (desktop and phone widths); not on a physical device.

## Next actions
1. Review the PR; do not merge without the user's request.
