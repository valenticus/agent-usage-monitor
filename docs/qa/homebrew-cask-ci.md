# Homebrew Cask CI QA

The native workflow runs Cask style, strict online audit, default-prefix install/uninstall, 0.4.0→current-candidate upgrade, and custom `--appdir` checks on Intel and Apple Silicon. The structured hooks must create the exact `channel=homebrew` marker in Homebrew's isolated HOME and remove it on uninstall.

## Custom-prefix scenario

- **Apple Silicon (ARM64):** required. Installs a second Homebrew at `/opt/aum`, checks its cache and prefix, then installs and uninstalls the Cask using a separate custom app directory. Every command and assertion is fatal on failure.
- **Intel:** **NOT SUPPORTED.** The official Homebrew macOS installer rejects Intel with `Homebrew on macOS is only supported on Apple Silicon processors!`, before a separate custom-prefix installation can be tested. The custom-prefix assertion is not reported as passed. Intel still runs and asserts the default-prefix lifecycle and custom `--appdir` scenarios above.

The workflow does not modify or publish the production tap. Trust is granted only to the isolated test Cask. No production marker is created manually.

## Latest native run

Run `48579298771` on commit `9d8fa92e7646b21a78eeb4ad7fce31d2d9fa4b94` completed **PASS** on both native runners. Intel emitted the `NOT SUPPORTED` result above and passed the remaining assertions. ARM64 executed and passed the required custom-prefix install, cache, trust, Cask install, marker, and uninstall assertions. The online audit remained strict and enabled on both architectures.
