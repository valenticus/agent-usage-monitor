//! Distribution-channel classification from injected evidence.
//!
//! Self-replacement requires **positive evidence** of a self-managed channel.
//! Every doubt (an unknown fact, two facts that disagree) selects a less
//! privileged channel, never a more privileged one: fail closed.

use serde::{Deserialize, Serialize};

/// A fact a native probe could establish, refute, or not determine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fact {
    Yes,
    No,
    /// The probe failed or the situation is ambiguous. Never counts as proof.
    Unknown,
}

impl Fact {
    pub fn from_bool(value: bool) -> Self {
        if value { Fact::Yes } else { Fact::No }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacArch {
    Intel,
    Arm64,
}

/// Distribution channel of the running process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    WindowsInstaller,
    WindowsPortable,
    /// Microsoft Store (MSIX). Updated by the Store; no network, no replacement.
    Msix,
    MacDmgIntel,
    MacDmgArm64,
    /// Homebrew cask. Notice only; never replaced by AUM.
    Homebrew,
    /// Not provably self-managed (developer/QA build, unwritable folder, copied
    /// executable, conflicting evidence). Notice only.
    Unmanaged,
    /// The package-identity query failed. No network, no replacement.
    Unknown,
}

impl Channel {
    /// Channels AUM may update by itself.
    pub fn self_updating(self) -> bool {
        matches!(
            self,
            Channel::WindowsInstaller
                | Channel::WindowsPortable
                | Channel::MacDmgIntel
                | Channel::MacDmgArm64
        )
    }

    /// Only a self-updating channel may have its files replaced.
    pub fn may_replace_files(self) -> bool {
        self.self_updating()
    }

    /// `Msix` and `Unknown` never contact the release server.
    pub fn may_contact_network(self) -> bool {
        !matches!(self, Channel::Msix | Channel::Unknown)
    }

    /// The release trust context is separate from the filesystem channel.
    pub fn trust_channel(self) -> crate::update::TrustChannel {
        #[cfg(feature = "macos-qa")]
        if matches!(self, Channel::MacDmgIntel | Channel::MacDmgArm64) {
            return crate::update::TrustChannel::Test;
        }
        crate::update::TrustChannel::Production
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageIdentity {
    Packaged,
    Unpackaged,
    /// The identity query failed unexpectedly.
    Unknown,
}

/// Windows facts, gathered by native probes next to the executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsFacts {
    /// Executable file name is `agent-usage-monitor.exe`.
    pub exe_name_ok: Fact,
    /// Path is a build-output, `Program Files` or `WindowsApps` location.
    pub protected_location: Fact,
    /// The executable's folder accepts a created-and-removed probe file.
    pub dir_writable: Fact,
    /// The Inno uninstall key for the AUM `AppId` exists and its
    /// `InstallLocation` is this folder.
    pub inno_registration_matches_dir: Fact,
    /// `unins000.exe` sits next to the executable.
    pub uninstaller_present: Fact,
}

/// macOS facts about the running bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacFacts {
    /// Running from a `.app` bundle.
    pub bundle_is_app: Fact,
    /// `CFBundleIdentifier` is `com.valenticus.agent-usage-monitor`.
    pub bundle_id_matches: Fact,
    /// Homebrew evidence (Caskroom directory or a Homebrew install marker).
    pub homebrew_evidence: Fact,
    /// **Positive, independently verified** evidence that this copy came from
    /// the controlled Direct Download flow. A writable marker, consent record,
    /// or missing Homebrew record is insufficient. Custom Homebrew prefixes
    /// and `--appdir` are signaled by the cask's Homebrew marker instead.
    pub direct_install_evidence: Fact,
    /// Path is inside App Translocation.
    pub translocated: Fact,
    /// Path is on a mounted volume (`/Volumes/...`, such as the DMG itself).
    pub on_mounted_volume: Fact,
    /// The bundle's parent folder accepts a created-and-removed probe file.
    pub parent_writable: Fact,
    pub arch: MacArch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows(WindowsFacts),
    MacOs(MacFacts),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelEvidence {
    pub package: PackageIdentity,
    /// QA isolation, `--demo`, or any developer build.
    pub dev_or_qa: bool,
    pub platform: Platform,
}

/// Native macOS self-update, activated for v0.5.0 for Direct Download (DMG)
/// installs only. Every other state stays notice-only or manual: Homebrew
/// evidence always wins, and a DMG marker alone is never enough (see
/// `classify_macos`: positive Homebrew-absent and direct-install evidence, not
/// translocated, not on a mounted volume, writable parent).
pub const NATIVE_MACOS_SELF_UPDATE: bool = true;

/// The only public entry point for channel classification. It always applies
/// the production policy (`NATIVE_MACOS_SELF_UPDATE`); there is no public way
/// to override that policy.
///
/// ```compile_fail
/// // The test-only override is private to this module and not re-exported.
/// use agent_usage_monitor_core::update::classify_with;
/// ```
///
/// ```compile_fail
/// use agent_usage_monitor_core::update::channel::classify_with;
/// ```
pub fn classify(evidence: &ChannelEvidence) -> Channel {
    classify_with(evidence, NATIVE_MACOS_SELF_UPDATE)
}

/// Feature-only policy for disposable physical updater QA. It preserves the
/// normal channel evidence checks and Homebrew precedence while leaving the
/// production activation constant unchanged.
#[cfg(feature = "macos-qa")]
pub fn classify_macos_qa(evidence: &ChannelEvidence) -> Channel {
    if matches!(evidence.platform, Platform::MacOs(_)) {
        classify_with(evidence, true)
    } else {
        classify(evidence)
    }
}

/// Classification with an explicit macOS policy. **Private on purpose**: only
/// `classify` (fixed production policy) and this module's tests can reach it,
/// so the evidence rules stay testable for F9.6 without a public bypass.
fn classify_with(evidence: &ChannelEvidence, native_macos_self_update: bool) -> Channel {
    match evidence.package {
        PackageIdentity::Packaged => return Channel::Msix,
        PackageIdentity::Unknown => return Channel::Unknown,
        PackageIdentity::Unpackaged => {}
    }
    if evidence.dev_or_qa {
        return Channel::Unmanaged;
    }
    match evidence.platform {
        Platform::Windows(facts) => classify_windows(&facts),
        Platform::MacOs(facts) => classify_macos(&facts, native_macos_self_update),
        Platform::Other => Channel::Unmanaged,
    }
}

fn classify_windows(w: &WindowsFacts) -> Channel {
    if w.exe_name_ok != Fact::Yes || w.protected_location != Fact::No || w.dir_writable != Fact::Yes
    {
        return Channel::Unmanaged;
    }
    match (w.inno_registration_matches_dir, w.uninstaller_present) {
        (Fact::Yes, Fact::Yes) => Channel::WindowsInstaller,
        (Fact::No, Fact::No) => Channel::WindowsPortable,
        // Partial or contradictory evidence (a registration without its
        // uninstaller, an uninstaller without its registration, any unknown).
        _ => Channel::Unmanaged,
    }
}

fn classify_macos(m: &MacFacts, native_self_update: bool) -> Channel {
    if m.bundle_is_app != Fact::Yes || m.bundle_id_matches != Fact::Yes {
        return Channel::Unmanaged;
    }
    // Homebrew evidence always wins, even next to a direct-install marker.
    if m.homebrew_evidence == Fact::Yes {
        return Channel::Homebrew;
    }
    // Positive Homebrew evidence is handled above; every other macOS state is
    // notice-only until a separate reviewed production activation.
    if !native_self_update {
        return Channel::Unmanaged;
    }
    // Not Homebrew is not the same as DMG: both must be positively established.
    if m.homebrew_evidence != Fact::No || m.direct_install_evidence != Fact::Yes {
        return Channel::Unmanaged;
    }
    if m.translocated != Fact::No
        || m.on_mounted_volume != Fact::No
        || m.parent_writable != Fact::Yes
    {
        return Channel::Unmanaged;
    }
    match m.arch {
        MacArch::Intel => Channel::MacDmgIntel,
        MacArch::Arm64 => Channel::MacDmgArm64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Fact::{No, Unknown, Yes};

    /// Evidence rules with the F9.6 policy on; production `classify` is below.
    fn classify(evidence: &ChannelEvidence) -> Channel {
        classify_with(evidence, true)
    }

    fn win(
        name: Fact,
        protected: Fact,
        writable: Fact,
        registration: Fact,
        uninstaller: Fact,
    ) -> ChannelEvidence {
        ChannelEvidence {
            package: PackageIdentity::Unpackaged,
            dev_or_qa: false,
            platform: Platform::Windows(WindowsFacts {
                exe_name_ok: name,
                protected_location: protected,
                dir_writable: writable,
                inno_registration_matches_dir: registration,
                uninstaller_present: uninstaller,
            }),
        }
    }

    fn mac(arch: MacArch) -> MacFacts {
        MacFacts {
            bundle_is_app: Yes,
            bundle_id_matches: Yes,
            homebrew_evidence: No,
            direct_install_evidence: Yes,
            translocated: No,
            on_mounted_volume: No,
            parent_writable: Yes,
            arch,
        }
    }

    fn mac_evidence(facts: MacFacts) -> ChannelEvidence {
        ChannelEvidence {
            package: PackageIdentity::Unpackaged,
            dev_or_qa: false,
            platform: Platform::MacOs(facts),
        }
    }

    #[test]
    fn package_identity_decides_before_any_other_evidence() {
        let mut evidence = win(Yes, No, Yes, Yes, Yes);
        evidence.package = PackageIdentity::Packaged;
        assert_eq!(classify(&evidence), Channel::Msix);
        evidence.package = PackageIdentity::Unknown;
        assert_eq!(classify(&evidence), Channel::Unknown);
        // A packaged process is Store even in a developer/QA context.
        evidence.package = PackageIdentity::Packaged;
        evidence.dev_or_qa = true;
        assert_eq!(classify(&evidence), Channel::Msix);
    }

    #[test]
    fn windows_matrix_requires_positive_evidence() {
        assert_eq!(
            classify(&win(Yes, No, Yes, Yes, Yes)),
            Channel::WindowsInstaller
        );
        assert_eq!(
            classify(&win(Yes, No, Yes, No, No)),
            Channel::WindowsPortable
        );
        // Contradictory or partial Inno evidence is never Portable or Installer.
        for (registration, uninstaller) in [(Yes, No), (No, Yes), (Yes, Unknown), (Unknown, Yes)] {
            assert_eq!(
                classify(&win(Yes, No, Yes, registration, uninstaller)),
                Channel::Unmanaged,
                "{registration:?}/{uninstaller:?}"
            );
        }
        // Unknown can never prove either channel.
        assert_eq!(
            classify(&win(Yes, No, Yes, Unknown, Unknown)),
            Channel::Unmanaged
        );
        assert_eq!(
            classify(&win(Yes, No, Yes, No, Unknown)),
            Channel::Unmanaged
        );
    }

    #[test]
    fn windows_location_and_name_rules_fail_closed() {
        for case in [
            win(No, No, Yes, Yes, Yes),      // renamed executable
            win(Unknown, No, Yes, Yes, Yes), // name probe failed
            win(Yes, Yes, Yes, No, No),      // target / Program Files / WindowsApps
            win(Yes, Unknown, Yes, Yes, Yes),
            win(Yes, No, No, Yes, Yes), // read-only folder
            win(Yes, No, Unknown, No, No),
        ] {
            assert_eq!(classify(&case), Channel::Unmanaged);
        }
    }

    #[test]
    fn developer_and_qa_builds_are_unmanaged_even_with_perfect_evidence() {
        let mut evidence = win(Yes, No, Yes, Yes, Yes);
        evidence.dev_or_qa = true;
        assert_eq!(classify(&evidence), Channel::Unmanaged);
        let mut evidence = mac_evidence(mac(MacArch::Arm64));
        evidence.dev_or_qa = true;
        assert_eq!(classify(&evidence), Channel::Unmanaged);
    }

    #[test]
    fn production_policy_activates_native_macos_self_update_for_dmg_only() {
        const { assert!(NATIVE_MACOS_SELF_UPDATE) };
        for arch in [MacArch::Intel, MacArch::Arm64] {
            // Complete DMG evidence self-updates in production.
            let evidence = mac_evidence(mac(arch));
            let expected = match arch {
                MacArch::Intel => Channel::MacDmgIntel,
                MacArch::Arm64 => Channel::MacDmgArm64,
            };
            assert_eq!(super::classify(&evidence), expected);
            assert!(super::classify(&evidence).self_updating());
            // Positive Homebrew evidence keeps priority: manual, never replaced.
            let brew = mac_evidence(MacFacts {
                homebrew_evidence: Yes,
                ..mac(arch)
            });
            assert_eq!(super::classify(&brew), Channel::Homebrew);
            assert!(!super::classify(&brew).self_updating());
            assert!(!super::classify(&brew).may_replace_files());
            // Missing or contradictory evidence stays notice-only.
            for weak in [
                MacFacts {
                    direct_install_evidence: Unknown,
                    ..mac(arch)
                },
                MacFacts {
                    translocated: Yes,
                    ..mac(arch)
                },
                MacFacts {
                    on_mounted_volume: Yes,
                    ..mac(arch)
                },
                MacFacts {
                    parent_writable: No,
                    ..mac(arch)
                },
            ] {
                assert_eq!(super::classify(&mac_evidence(weak)), Channel::Unmanaged);
            }
        }
        // A packaged (MSIX/Store) process is never a macOS or Windows self-updater.
        let mut packaged = mac_evidence(mac(MacArch::Intel));
        packaged.package = PackageIdentity::Packaged;
        assert_eq!(super::classify(&packaged), Channel::Msix);
        assert!(!Channel::Msix.may_contact_network());
        assert!(!Channel::Msix.self_updating());
    }

    #[test]
    fn macos_dmg_channels_are_per_architecture() {
        assert_eq!(
            classify(&mac_evidence(mac(MacArch::Intel))),
            Channel::MacDmgIntel
        );
        assert_eq!(
            classify(&mac_evidence(mac(MacArch::Arm64))),
            Channel::MacDmgArm64
        );
    }

    #[test]
    fn homebrew_evidence_wins_and_unknown_homebrew_is_not_a_dmg() {
        let mut facts = mac(MacArch::Arm64);
        facts.homebrew_evidence = Yes;
        assert_eq!(classify(&mac_evidence(facts)), Channel::Homebrew);
        // Stale Caskroom evidence is accepted: the cost is only "notice only".
        facts.parent_writable = No;
        assert_eq!(classify(&mac_evidence(facts)), Channel::Homebrew);
        facts.homebrew_evidence = Unknown;
        assert_eq!(classify(&mac_evidence(facts)), Channel::Unmanaged);
    }

    #[test]
    fn missing_homebrew_records_never_prove_a_direct_install() {
        // Custom prefix, custom --appdir, unreadable Caskroom: no Homebrew
        // record exists, yet nothing proves a DMG install either.
        for direct in [Unknown, No] {
            let facts = MacFacts {
                direct_install_evidence: direct,
                ..mac(MacArch::Arm64)
            };
            assert_eq!(
                classify(&mac_evidence(facts)),
                Channel::Unmanaged,
                "{direct:?}"
            );
            let facts = MacFacts {
                direct_install_evidence: direct,
                ..mac(MacArch::Intel)
            };
            assert_eq!(
                classify(&mac_evidence(facts)),
                Channel::Unmanaged,
                "{direct:?}"
            );
        }
    }

    #[test]
    fn contradictory_homebrew_and_direct_evidence_resolves_to_the_safer_channel() {
        let both = MacFacts {
            homebrew_evidence: Yes,
            direct_install_evidence: Yes,
            ..mac(MacArch::Arm64)
        };
        assert_eq!(classify(&mac_evidence(both)), Channel::Homebrew);
        let unreadable_with_marker = MacFacts {
            homebrew_evidence: Unknown,
            direct_install_evidence: Yes,
            ..mac(MacArch::Arm64)
        };
        assert_eq!(
            classify(&mac_evidence(unreadable_with_marker)),
            Channel::Unmanaged
        );
    }

    #[test]
    fn macos_conditions_each_fail_closed() {
        let base = mac(MacArch::Arm64);
        let mut cases = Vec::new();
        for (index, value) in [No, Unknown].into_iter().enumerate() {
            let _ = index;
            cases.push(MacFacts {
                bundle_is_app: value,
                ..base
            });
            cases.push(MacFacts {
                bundle_id_matches: value,
                ..base
            });
            cases.push(MacFacts {
                parent_writable: value,
                ..base
            });
            cases.push(MacFacts {
                direct_install_evidence: value,
                ..base
            });
        }
        for value in [Yes, Unknown] {
            cases.push(MacFacts {
                translocated: value,
                ..base
            });
            cases.push(MacFacts {
                on_mounted_volume: value,
                ..base
            });
        }
        for facts in cases {
            assert_eq!(
                classify(&mac_evidence(facts)),
                Channel::Unmanaged,
                "{facts:?}"
            );
        }
    }

    #[test]
    fn other_platforms_are_unmanaged() {
        let evidence = ChannelEvidence {
            package: PackageIdentity::Unpackaged,
            dev_or_qa: false,
            platform: Platform::Other,
        };
        assert_eq!(classify(&evidence), Channel::Unmanaged);
    }

    #[test]
    fn only_self_updating_channels_may_replace_files() {
        let all = [
            Channel::WindowsInstaller,
            Channel::WindowsPortable,
            Channel::Msix,
            Channel::MacDmgIntel,
            Channel::MacDmgArm64,
            Channel::Homebrew,
            Channel::Unmanaged,
            Channel::Unknown,
        ];
        let replaceable: Vec<_> = all.into_iter().filter(|c| c.may_replace_files()).collect();
        assert_eq!(
            replaceable,
            [
                Channel::WindowsInstaller,
                Channel::WindowsPortable,
                Channel::MacDmgIntel,
                Channel::MacDmgArm64
            ]
        );
        assert!(!Channel::Msix.may_contact_network());
        assert!(!Channel::Unknown.may_contact_network());
        assert!(Channel::Homebrew.may_contact_network());
        assert!(Channel::Unmanaged.may_contact_network());
        assert!(!Channel::Homebrew.may_replace_files());
        assert!(!Channel::Unmanaged.may_replace_files());
    }

    #[test]
    fn channel_names_are_stable_in_the_journal() {
        assert_eq!(
            serde_json::to_string(&Channel::MacDmgArm64).unwrap(),
            "\"mac_dmg_arm64\""
        );
        assert_eq!(
            serde_json::to_string(&Channel::WindowsInstaller).unwrap(),
            "\"windows_installer\""
        );
    }
}
