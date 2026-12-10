# Homebrew Cask CI QA

The native workflow runs Cask style, strict online audit, default-prefix install/uninstall, 0.4.0→0.4.1 upgrade, and custom `--appdir` checks on Intel and Apple Silicon. The structured hooks must create the exact `channel=homebrew` marker in Homebrew's isolated HOME and remove it on uninstall.

## Custom-prefix scenario

- **Apple Silicon (ARM64):** required. Installs a second Homebrew at `/opt/aum`, checks its cache and prefix, then installs and uninstalls the Cask using a separate custom app directory. Every command and assertion is fatal on failure.
- **Intel:** **NOT SUPPORTED.** The official Homebrew macOS installer rejects Intel with `Homebrew on macOS is only supported on Apple Silicon processors!`, before a separate custom-prefix installation can be tested. The custom-prefix assertion is not reported as passed. Intel still runs and asserts the default-prefix lifecycle and custom `--appdir` scenarios above.

The workflow does not modify or publish the production tap. Trust is granted only to the isolated test Cask. No production marker is created manually.
