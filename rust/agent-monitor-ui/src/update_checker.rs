//! Distribution identity and the master switch of the application updater.
//!
//! F9.3: the old GitHub-API checker is gone. Checks, trust verification and the
//! download are done by the verified core through `update_service`.

/// Master switch of the application updater (enabled for v0.5.0). Which
/// installation channels may actually install is decided per channel:
/// macOS Direct Download (`NATIVE_MACOS_SELF_UPDATE`), Windows Installer and
/// Windows Portable (`WINDOWS_ADAPTER_READY`, `PORTABLE_ADAPTER_READY`);
/// Microsoft Store (MSIX), Homebrew, Unmanaged and Unknown installs never
/// self-replace. Microsoft Store updates and
/// installer upgrades do not depend on this switch.
pub const APP_UPDATES_ENABLED: bool = true;

/// Scheduling policy moved to the platform-independent core (F9.2), with its tests.
#[allow(unused_imports)]
pub use agent_usage_monitor_core::update::automatic_check_due;

fn unpackaged_distribution(has_inno_uninstaller: bool) -> Distribution {
    if has_inno_uninstaller {
        Distribution::GitHubInstaller
    } else {
        Distribution::GitHubPortable
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distribution {
    GitHubInstaller,
    GitHubPortable,
    MicrosoftStore,
    Unknown,
}

impl Distribution {
    pub fn current() -> Self {
        match crate::packaged::state() {
            crate::packaged::PackageState::Packaged => Self::MicrosoftStore,
            crate::packaged::PackageState::Unpackaged => {
                let installed = std::env::current_exe()
                    .ok()
                    .is_some_and(|exe| exe.with_file_name("unins000.exe").is_file());
                unpackaged_distribution(installed)
            }
            crate::packaged::PackageState::Unknown => Self::Unknown,
        }
    }
}

pub fn distribution_label(
    distribution: Distribution,
    locale: crate::localization::Locale,
) -> &'static str {
    use crate::localization::Locale::*;
    match (distribution, locale) {
        (Distribution::MicrosoftStore, Uk) => "Дистрибутив: Microsoft Store (MSIX)",
        (Distribution::MicrosoftStore, En) => "Distribution: Microsoft Store (MSIX)",
        (Distribution::MicrosoftStore, Pl) => "Dystrybucja: Microsoft Store (MSIX)",
        (Distribution::MicrosoftStore, Ru) => "Дистрибутив: Microsoft Store (MSIX)",
        (Distribution::GitHubInstaller, Uk) => "Дистрибутив: інсталятор GitHub",
        (Distribution::GitHubInstaller, En) => "Distribution: GitHub Installer",
        (Distribution::GitHubInstaller, Pl) => "Dystrybucja: instalator GitHub",
        (Distribution::GitHubInstaller, Ru) => "Дистрибутив: установщик GitHub",
        (Distribution::GitHubPortable, Uk) => "Дистрибутив: портативна версія GitHub",
        (Distribution::GitHubPortable, En) => "Distribution: GitHub Portable",
        (Distribution::GitHubPortable, Pl) => "Dystrybucja: wersja przenośna GitHub",
        (Distribution::GitHubPortable, Ru) => "Дистрибутив: портативная версия GitHub",
        (Distribution::Unknown, Uk) => "Дистрибутив: невідомий",
        (Distribution::Unknown, En) => "Distribution: unknown",
        (Distribution::Unknown, Pl) => "Dystrybucja: nieznana",
        (Distribution::Unknown, Ru) => "Дистрибутив: неизвестен",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_cannot_offer_a_github_update() {
        assert_eq!(unpackaged_distribution(true), Distribution::GitHubInstaller);
        assert_eq!(unpackaged_distribution(false), Distribution::GitHubPortable);
    }
}
