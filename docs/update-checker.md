# Update behavior

## Current behavior in this branch

Application update checks and self-update are disabled in production. The
master switch `APP_UPDATES_ENABLED` is `false`; consequently startup, scheduled,
and manual checks do not run, and the update controls are hidden. The application
does not request GitHub release metadata or download update artifacts.

The saved automatic-check preference is dormant while this switch is off. A
fresh profile currently stores that preference as enabled; this does not start
network activity. Existing saved choices are preserved. No future default is
implied by this implementation.

The Windows Installer and Portable updater adapters are implemented but not
ready for production (`WINDOWS_ADAPTER_READY` and
`PORTABLE_ADAPTER_READY` are `false`). macOS self-update is disabled and the
production update UI is hidden. Microsoft Store and Homebrew installations are
updated through their respective distribution channels; AUM does not install
updates for them. Direct-download macOS installs require a manual release
update while AUM self-update remains disabled.

## Planned activation

The verified updater architecture is implemented behind the production gates.
See the [F-9 updater architecture](f9-updater-architecture.md) for its design
and release gates.
Activating it requires a separate owner-approved release decision and security
QA, including production trust metadata and signing preparation. This document
does not activate those paths or set a future automatic-check default. Until
that decision and gate are complete, users must obtain application updates
through the distribution's published/manual process.

## Privacy

Because application update checks are disabled, the current production build
makes no update-check network request and sends no update-check metadata to
GitHub. If checks are activated in a future release, update transport, data
handling, and the default preference must be documented against that release's
approved behavior.
