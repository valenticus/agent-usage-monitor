//! Pure recovery decision for an interrupted update.
//!
//! `recover` looks only at the journal and at facts the caller measured, so it
//! is deterministic and idempotent: running it again after the action was
//! carried out (or interrupted) yields a decision that converges. It never
//! guesses: when the installed state is neither provably the old nor the new
//! version and no complete backup exists, the answer is
//! [`RecoveryAction::ReportBrokenInstall`] and **no file is touched**.

use super::channel::Fact;
use super::journal::{Journal, JournalPhase};
use super::paths::TxName;

/// A new version that has not reported healthy within this time is rolled back.
pub const HEALTH_DEADLINE_SECONDS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryFacts {
    pub now_unix: i64,
    /// Installed files match the previous version's recorded hashes.
    pub installed_matches_old: Fact,
    /// Installed files match the target version's verified hashes.
    pub installed_matches_new: Fact,
    /// The staged files exist and re-verify.
    pub staged_intact: Fact,
    /// The process running this recovery is the target version.
    pub running_is_new_version: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Nothing to do.
    Nothing,
    /// Remove partial/staged files and return to idle (nothing was replaced).
    DiscardStagingAndIdle,
    /// Staged files are intact but the user's confirmation belongs to a run
    /// that no longer exists: ask again before continuing.
    RequireFreshConfirmation,
    /// The new version is installed and may still report healthy in time.
    AwaitHealthReport,
    /// Restore the complete backup, relaunch the previous version, record
    /// `RolledBack`. Resumable and idempotent.
    RestoreBackupAndRelaunchOld,
    /// The update succeeded: delete the backup.
    CleanUpBackup,
    /// Fail closed: the state cannot be repaired safely and automatically.
    ReportBrokenInstall,
}

/// What to do with a staging or backup folder found on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftoverAction {
    /// Belongs to the journal's own attempt: recovery may use it.
    Own,
    /// Belongs to another attempt (or to none): never adopted, resumed or
    /// restored from; the adapter deletes it (after `resolve_checked`).
    DiscardNeverReuse,
}

/// Recovery trusts only folders named by the journal itself, which contain its
/// unique attempt id. A folder left by an earlier attempt to the same version
/// has another id and is therefore foreign.
pub fn leftover_action(journal: Option<&Journal>, found: &TxName) -> LeftoverAction {
    match journal {
        Some(journal) if journal.owns(found) => LeftoverAction::Own,
        _ => LeftoverAction::DiscardNeverReuse,
    }
}

fn restore_or_report(journal: &Journal) -> RecoveryAction {
    if journal.backup_complete() {
        RecoveryAction::RestoreBackupAndRelaunchOld
    } else {
        RecoveryAction::ReportBrokenInstall
    }
}

pub fn recover(journal: &Journal, facts: &RecoveryFacts) -> RecoveryAction {
    match journal.phase {
        JournalPhase::Downloading => RecoveryAction::DiscardStagingAndIdle,
        JournalPhase::Verified | JournalPhase::Prepared | JournalPhase::WaitingForExit => {
            match (facts.installed_matches_old, facts.staged_intact) {
                (Fact::Yes, Fact::Yes) => RecoveryAction::RequireFreshConfirmation,
                (Fact::Yes, _) => RecoveryAction::DiscardStagingAndIdle,
                // Nothing should have been replaced yet, but the files say otherwise.
                _ => restore_or_report(journal),
            }
        }
        JournalPhase::Installing => {
            if facts.installed_matches_old == Fact::Yes {
                // The replacement never changed anything.
                RecoveryAction::DiscardStagingAndIdle
            } else if facts.running_is_new_version && facts.installed_matches_new == Fact::Yes {
                // The install finished before the helper could record it.
                awaiting_health(journal, facts)
            } else {
                restore_or_report(journal)
            }
        }
        JournalPhase::Installed => {
            if facts.running_is_new_version && facts.installed_matches_new == Fact::Yes {
                awaiting_health(journal, facts)
            } else if facts.installed_matches_old == Fact::Yes {
                RecoveryAction::DiscardStagingAndIdle
            } else {
                restore_or_report(journal)
            }
        }
        JournalPhase::RollingBack => restore_or_report(journal),
        JournalPhase::Healthy => {
            if journal.backup.is_some() {
                RecoveryAction::CleanUpBackup
            } else {
                RecoveryAction::Nothing
            }
        }
        JournalPhase::RolledBack | JournalPhase::Failed => {
            if facts.staged_intact == Fact::No {
                RecoveryAction::Nothing
            } else {
                RecoveryAction::DiscardStagingAndIdle
            }
        }
    }
}

fn awaiting_health(journal: &Journal, facts: &RecoveryFacts) -> RecoveryAction {
    let elapsed = facts.now_unix.saturating_sub(journal.updated_unix);
    // A negative elapsed time means the clock moved backwards: not trusted as
    // "still in time"; fall back toward the known-good previous version.
    if (0..=HEALTH_DEADLINE_SECONDS).contains(&elapsed) {
        RecoveryAction::AwaitHealthReport
    } else {
        restore_or_report(journal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::channel::Channel;
    use crate::update::paths::TxId;
    use Fact::{No, Unknown, Yes};

    const PHASES: [JournalPhase; 10] = [
        JournalPhase::Downloading,
        JournalPhase::Verified,
        JournalPhase::Prepared,
        JournalPhase::WaitingForExit,
        JournalPhase::Installing,
        JournalPhase::Installed,
        JournalPhase::Healthy,
        JournalPhase::RollingBack,
        JournalPhase::RolledBack,
        JournalPhase::Failed,
    ];

    fn journal(phase: JournalPhase, backup: Option<bool>) -> Journal {
        let mut journal = Journal::new(
            Channel::WindowsPortable,
            "0.5.0",
            "0.5.1",
            TxId::from_bytes([1; 16]).unwrap(),
            1_000,
        )
        .unwrap();
        journal.phase = phase;
        journal.updated_unix = 1_000;
        if let Some(complete) = backup {
            journal.record_backup(complete).unwrap();
        }
        journal
    }

    fn facts(old: Fact, new: Fact, staged: Fact, is_new: bool) -> RecoveryFacts {
        RecoveryFacts {
            now_unix: 1_010,
            installed_matches_old: old,
            installed_matches_new: new,
            staged_intact: staged,
            running_is_new_version: is_new,
        }
    }

    #[test]
    fn interrupted_download_is_discarded() {
        assert_eq!(
            recover(
                &journal(JournalPhase::Downloading, None),
                &facts(Yes, No, Unknown, false)
            ),
            RecoveryAction::DiscardStagingAndIdle
        );
    }

    #[test]
    fn staged_but_unreplaced_update_needs_a_fresh_confirmation() {
        for phase in [
            JournalPhase::Verified,
            JournalPhase::Prepared,
            JournalPhase::WaitingForExit,
        ] {
            let journal = journal(phase, Some(true));
            assert_eq!(
                recover(&journal, &facts(Yes, No, Yes, false)),
                RecoveryAction::RequireFreshConfirmation,
                "{phase:?}"
            );
            assert_eq!(
                recover(&journal, &facts(Yes, No, No, false)),
                RecoveryAction::DiscardStagingAndIdle
            );
            assert_eq!(
                recover(&journal, &facts(Yes, No, Unknown, false)),
                RecoveryAction::DiscardStagingAndIdle
            );
        }
    }

    #[test]
    fn unexpected_files_before_installing_restore_or_fail_closed() {
        let with_backup = journal(JournalPhase::WaitingForExit, Some(true));
        assert_eq!(
            recover(&with_backup, &facts(No, No, Yes, false)),
            RecoveryAction::RestoreBackupAndRelaunchOld
        );
        for backup in [None, Some(false)] {
            assert_eq!(
                recover(
                    &journal(JournalPhase::Prepared, backup),
                    &facts(Unknown, No, Yes, false)
                ),
                RecoveryAction::ReportBrokenInstall
            );
        }
    }

    #[test]
    fn killed_installer_with_mixed_files_restores_the_backup() {
        let journal = journal(JournalPhase::Installing, Some(true));
        assert_eq!(
            recover(&journal, &facts(No, No, Yes, false)),
            RecoveryAction::RestoreBackupAndRelaunchOld
        );
        // Even a complete-looking new install is restored by the old helper.
        assert_eq!(
            recover(&journal, &facts(No, Yes, Yes, false)),
            RecoveryAction::RestoreBackupAndRelaunchOld
        );
        // Nothing replaced yet.
        assert_eq!(
            recover(&journal, &facts(Yes, No, Yes, false)),
            RecoveryAction::DiscardStagingAndIdle
        );
        // The new process itself found a complete install: wait for its report.
        assert_eq!(
            recover(&journal, &facts(No, Yes, No, true)),
            RecoveryAction::AwaitHealthReport
        );
    }

    #[test]
    fn mixed_files_without_a_complete_backup_are_never_touched() {
        for backup in [None, Some(false)] {
            let journal = journal(JournalPhase::Installing, backup);
            for old in [No, Unknown] {
                assert_eq!(
                    recover(&journal, &facts(old, No, Yes, false)),
                    RecoveryAction::ReportBrokenInstall
                );
            }
        }
    }

    #[test]
    fn finished_install_waits_for_health_then_rolls_back_on_timeout() {
        let journal = journal(JournalPhase::Installed, Some(true));
        let mut f = facts(No, Yes, No, true);
        assert_eq!(recover(&journal, &f), RecoveryAction::AwaitHealthReport);
        f.now_unix = 1_000 + HEALTH_DEADLINE_SECONDS;
        assert_eq!(recover(&journal, &f), RecoveryAction::AwaitHealthReport);
        f.now_unix = 1_000 + HEALTH_DEADLINE_SECONDS + 1;
        assert_eq!(
            recover(&journal, &f),
            RecoveryAction::RestoreBackupAndRelaunchOld
        );
        // A clock that went backwards past the journal time does not extend trust.
        f.now_unix = 500;
        assert_eq!(
            recover(&journal, &f),
            RecoveryAction::RestoreBackupAndRelaunchOld
        );
    }

    #[test]
    fn old_binary_started_after_an_install_restores_or_discards() {
        let journal = journal(JournalPhase::Installed, Some(true));
        assert_eq!(
            recover(&journal, &facts(No, Yes, No, false)),
            RecoveryAction::RestoreBackupAndRelaunchOld
        );
        assert_eq!(
            recover(&journal, &facts(Yes, No, No, false)),
            RecoveryAction::DiscardStagingAndIdle
        );
    }

    #[test]
    fn new_version_that_fails_its_own_check_is_not_trusted() {
        let journal = journal(JournalPhase::Installed, Some(true));
        // Running as "new" but files do not match the verified hashes.
        assert_eq!(
            recover(&journal, &facts(No, Unknown, No, true)),
            RecoveryAction::RestoreBackupAndRelaunchOld
        );
    }

    #[test]
    fn interrupted_restore_resumes() {
        assert_eq!(
            recover(
                &journal(JournalPhase::RollingBack, Some(true)),
                &facts(No, No, No, false)
            ),
            RecoveryAction::RestoreBackupAndRelaunchOld
        );
        assert_eq!(
            recover(
                &journal(JournalPhase::RollingBack, Some(false)),
                &facts(No, No, No, false)
            ),
            RecoveryAction::ReportBrokenInstall
        );
    }

    #[test]
    fn terminal_phases_clean_up_only_what_is_left() {
        assert_eq!(
            recover(
                &journal(JournalPhase::Healthy, Some(true)),
                &facts(No, Yes, No, true)
            ),
            RecoveryAction::CleanUpBackup
        );
        assert_eq!(
            recover(
                &journal(JournalPhase::Healthy, None),
                &facts(No, Yes, No, true)
            ),
            RecoveryAction::Nothing
        );
        for phase in [JournalPhase::RolledBack, JournalPhase::Failed] {
            let journal = journal(phase, Some(true));
            assert_eq!(
                recover(&journal, &facts(Yes, No, No, false)),
                RecoveryAction::Nothing
            );
            assert_eq!(
                recover(&journal, &facts(Yes, No, Yes, false)),
                RecoveryAction::DiscardStagingAndIdle
            );
        }
    }

    fn all_facts() -> Vec<RecoveryFacts> {
        let mut all = Vec::new();
        for old in [Yes, No, Unknown] {
            for new in [Yes, No, Unknown] {
                for staged in [Yes, No, Unknown] {
                    for is_new in [false, true] {
                        for now in [500, 1_010, 5_000] {
                            let mut f = facts(old, new, staged, is_new);
                            f.now_unix = now;
                            all.push(f);
                        }
                    }
                }
            }
        }
        all
    }

    #[test]
    fn recovery_is_deterministic() {
        for phase in PHASES {
            for backup in [None, Some(false), Some(true)] {
                for f in all_facts() {
                    let j = journal(phase, backup);
                    assert_eq!(recover(&j, &f), recover(&j, &f));
                }
            }
        }
    }

    #[test]
    fn restore_is_never_chosen_without_a_complete_backup() {
        for phase in PHASES {
            for backup in [None, Some(false)] {
                for f in all_facts() {
                    let action = recover(&journal(phase, backup), &f);
                    assert_ne!(
                        action,
                        RecoveryAction::RestoreBackupAndRelaunchOld,
                        "{phase:?} {backup:?} {f:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn files_are_never_replaced_before_the_installing_phase_without_evidence() {
        // Early phases with files that still match the old version never restore.
        for phase in [
            JournalPhase::Downloading,
            JournalPhase::Verified,
            JournalPhase::Prepared,
            JournalPhase::WaitingForExit,
        ] {
            for f in all_facts()
                .into_iter()
                .filter(|f| f.installed_matches_old == Yes)
            {
                let action = recover(&journal(phase, Some(true)), &f);
                assert_ne!(action, RecoveryAction::RestoreBackupAndRelaunchOld);
                assert_ne!(action, RecoveryAction::ReportBrokenInstall);
            }
        }
    }

    #[test]
    fn leftovers_of_another_attempt_at_the_same_version_are_never_adopted() {
        use crate::update::paths::{expected_backup_name, expected_staged_name};
        let mut current = journal(JournalPhase::Prepared, Some(true));
        current.record_staged().unwrap();
        let channel = current.channel;
        let other = TxId::from_bytes([0x77; 16]).unwrap();
        assert_ne!(other, current.tx_id);
        let own_staged = current.staged.clone().unwrap();
        let own_backup = current.backup.as_ref().unwrap().location.clone();
        assert_eq!(
            leftover_action(Some(&current), &own_staged),
            LeftoverAction::Own
        );
        assert_eq!(
            leftover_action(Some(&current), &own_backup),
            LeftoverAction::Own
        );
        // Same channel, same versions, different attempt: foreign.
        for stale in [
            expected_staged_name(channel, &current.to_version, &other).unwrap(),
            expected_backup_name(channel, &current.from_version, &other).unwrap(),
        ] {
            assert_eq!(
                leftover_action(Some(&current), &stale),
                LeftoverAction::DiscardNeverReuse
            );
            // Without any journal nothing is adoptable.
            assert_eq!(
                leftover_action(None, &stale),
                LeftoverAction::DiscardNeverReuse
            );
        }
        assert_eq!(
            leftover_action(None, &own_staged),
            LeftoverAction::DiscardNeverReuse
        );
    }
}
