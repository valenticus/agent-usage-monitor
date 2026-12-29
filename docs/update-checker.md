# Update behavior

## Current behavior (v0.6.3)

Starting with v0.5.0, AUM includes a signed, one-click updater. The master switch
`APP_UPDATES_ENABLED` is `true`; the production trust root is compiled in and the
Windows Installer, Windows Portable and macOS (Intel and Apple Silicon) adapters
are enabled.

| Distribution | Checks for updates | Installs updates |
| --- | --- | --- |
| Windows installer (Inno Setup) | Yes | Yes, after you press **Update** |
| Windows portable ZIP | Yes | Yes, after you press **Update** |
| macOS DMG, Intel and Apple Silicon | Yes | Yes, after you switch on **AUM update management** once and press **Update** |
| Microsoft Store (MSIX) | No (no network request) | No: the Store updates it |
| Homebrew cask | Notice only | No: use `brew upgrade --cask valenticus/tap/agent-usage-monitor` |
| Unmanaged copy (developer build, read-only folder, copied executable) | Notice only | No |

- **Consent:** a new profile starts with automatic checks on. A profile saved by an
  earlier version that never made a choice is asked once, and nothing is requested
  until it answers. The choice can be changed at any time in **Settings → Updates**.
- **Schedule:** an automatic check at most once per 24 hours (24 hours from the last
  automatic attempt or success, whichever is later); manual checks are always
  allowed.
- **Flow:** check → notification (once per version) and tray / menu bar entry →
  **Settings → Updates → Update** → download → verification of the signed manifest,
  size and SHA-256 → install → automatic restart. Settings and opt-ins are kept.
- **Redirects (since v0.5.2):** the release fetch records the short GitHub redirect chain for each of the four signed metadata documents. Redirect recording has a fixed limit.
- **Safety:** signed `key-status.json` and `release-manifest.json`, downgrade,
  replay and revocation protection, and automatic rollback to the previous version
  if installation or the first start of the new version fails. A failed version is
  not retried in a loop.
- **Nothing installs without confirmation.**
- **Interrupted updates:** at the next start, a transaction that stopped before the
  app was replaced (downloading, verified or prepared) is closed; the same version
  may be offered again after 24 hours, a newer one at once. One interrupted during
  replacement is handed to a recovery helper, which finishes it or restores the
  previous version. On macOS the closing of abandoned transactions is new in 0.6.2.

## Installing by hand once

- Versions before 0.5.0 have no updater, and the in-app update in 0.5.0 and 0.5.1
  did not work: install the current version manually.
- macOS with 0.5.x in `/Applications`, or 0.6.1 that keeps reporting that the update
  store is in use: install the current DMG manually. Settings are kept.
- Windows Installer 0.5.2 whose update fails every time because of a subfolder in the
  program folder: run the current installer manually.

## Verification

- Published 0.6.2 to 0.6.3 through the public release channel: Windows Installer,
  Windows Portable and an Intel Mac reached `healthy` and kept their settings.
- Earlier real updates through the public release channel: 0.5.2 to 0.6.1 on Windows, and
  0.6.1 to 0.6.2 on an Intel Mac, after the unfinished transaction of an earlier
  attempt had been moved aside by hand.
- Physical QA of 0.6.2 on an Intel Mac: update, recovery from a stuck transaction,
  a further update and rollback, 4 of 4 passed.
- Apple Silicon: CI build and tests only, no physical update test.

The design is described in the [F-9 updater architecture](f9-updater-architecture.md)
and key handling in [update key management](update-key-management.md).

## Privacy

Update requests go to public GitHub release endpoints over HTTPS and carry no
provider usage, credentials, settings or account identifier. See
[privacy](privacy.md).
