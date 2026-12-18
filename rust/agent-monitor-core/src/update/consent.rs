//! What the user's saved choice permits for the automatic update check.
//!
//! The decision never depends on network state. While [`UpdateConsent::NeedsInvitation`]
//! applies, **nothing may contact the release server**.

use super::channel::Channel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateConsent {
    /// The channel never contacts the release server (Store, unknown identity)
    /// or the process is a demo/QA run.
    NotApplicable,
    /// Automatic checks are off (explicit refusal, or no choice on a channel
    /// that only shows notices).
    Disabled,
    /// Automatic checks may run.
    Enabled,
    /// A legacy profile never chose: show the one-time invitation first.
    NeedsInvitation,
}

/// `choice` is the tri-state `update_checks_choice` after legacy migration.
pub fn update_consent(choice: Option<bool>, channel: Channel, demo_or_qa: bool) -> UpdateConsent {
    if demo_or_qa || !channel.may_contact_network() {
        return UpdateConsent::NotApplicable;
    }
    match choice {
        Some(true) => UpdateConsent::Enabled,
        Some(false) => UpdateConsent::Disabled,
        None if channel.self_updating() => UpdateConsent::NeedsInvitation,
        // Notice-only channels have no invitation; nothing is checked silently.
        None => UpdateConsent::Disabled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_choices_are_always_respected() {
        for channel in [
            Channel::WindowsInstaller,
            Channel::WindowsPortable,
            Channel::MacDmgIntel,
            Channel::MacDmgArm64,
            Channel::Homebrew,
            Channel::Unmanaged,
        ] {
            assert_eq!(
                update_consent(Some(true), channel, false),
                UpdateConsent::Enabled
            );
            assert_eq!(
                update_consent(Some(false), channel, false),
                UpdateConsent::Disabled
            );
        }
    }

    #[test]
    fn unset_choice_invites_only_self_updating_channels() {
        for channel in [
            Channel::WindowsInstaller,
            Channel::WindowsPortable,
            Channel::MacDmgIntel,
            Channel::MacDmgArm64,
        ] {
            assert_eq!(
                update_consent(None, channel, false),
                UpdateConsent::NeedsInvitation
            );
        }
        for channel in [Channel::Homebrew, Channel::Unmanaged] {
            assert_eq!(
                update_consent(None, channel, false),
                UpdateConsent::Disabled
            );
        }
    }

    #[test]
    fn store_unknown_demo_and_qa_never_contact_the_server() {
        for choice in [None, Some(true), Some(false)] {
            for channel in [Channel::Msix, Channel::Unknown] {
                assert_eq!(
                    update_consent(choice, channel, false),
                    UpdateConsent::NotApplicable
                );
            }
            assert_eq!(
                update_consent(choice, Channel::WindowsInstaller, true),
                UpdateConsent::NotApplicable
            );
        }
    }
}
