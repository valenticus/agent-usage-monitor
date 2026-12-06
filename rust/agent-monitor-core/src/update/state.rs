//! Update state machine as a pure transition function.
//!
//! The only user decisions are the notification (`Available`) and the single
//! confirmation (`Available` → `Confirmed`). Cancelling is allowed only before
//! the application exits for installation. Failures after installation began
//! lead to `RollingBack`, never straight to `Failed`.

use serde::{Deserialize, Serialize};

/// What failed. Each phase accepts exactly one kind (see
/// [`UpdateState::permitted_failure`]); a mismatching report is a bug in the
/// caller and is rejected instead of being recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Check,
    Download,
    Verify,
    Prepare,
    Install,
    Relaunch,
}

impl FailureKind {
    /// Failures that block a new attempt of the same version for 24 hours (and,
    /// after `MAX_ATTEMPTS`, until a newer version exists). A failed check
    /// belongs to no version, and a failed download is a transient network
    /// condition: both are governed by the automatic-check schedule only.
    pub fn blocks_version(self) -> bool {
        matches!(
            self,
            FailureKind::Verify
                | FailureKind::Prepare
                | FailureKind::Install
                | FailureKind::Relaunch
        )
    }

    /// Failures after the replacement began lead to a rollback.
    pub fn requires_rollback(self) -> bool {
        matches!(self, FailureKind::Install | FailureKind::Relaunch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking,
    Available {
        version: String,
    },
    Confirmed {
        version: String,
    },
    Downloading {
        version: String,
        received: u64,
        total: u64,
    },
    Verifying {
        version: String,
    },
    Preparing {
        version: String,
    },
    WaitingForExit {
        version: String,
    },
    Installing {
        version: String,
    },
    Restarting {
        version: String,
    },
    Done {
        version: String,
    },
    Failed {
        kind: FailureKind,
        version: Option<String>,
    },
    RollingBack {
        kind: FailureKind,
        version: String,
    },
    RolledBack {
        version: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateEvent {
    CheckStarted,
    CheckFinished { newer_version: Option<String> },
    UserConfirmed,
    DownloadProgress { received: u64, total: u64 },
    DownloadFinished,
    VerifyPassed,
    Prepared,
    AppExited,
    InstallFinished,
    RelaunchHealthy,
    Failure(FailureKind),
    RollbackFinished,
    Cancel,
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionError {
    /// The event is not valid in this state.
    Invalid {
        state: &'static str,
        event: &'static str,
    },
    /// Download progress went backwards, changed the total, or overran it.
    BadProgress,
    /// `DownloadFinished` before every byte was received.
    IncompleteDownload,
    /// Cancelling is not possible once the installation has begun.
    CancelNotAllowed,
    /// The failure kind does not belong to the phase that reported it.
    WrongFailureKind {
        state: &'static str,
        kind: FailureKind,
    },
}

impl UpdateState {
    pub fn name(&self) -> &'static str {
        match self {
            UpdateState::Idle => "idle",
            UpdateState::Checking => "checking",
            UpdateState::Available { .. } => "available",
            UpdateState::Confirmed { .. } => "confirmed",
            UpdateState::Downloading { .. } => "downloading",
            UpdateState::Verifying { .. } => "verifying",
            UpdateState::Preparing { .. } => "preparing",
            UpdateState::WaitingForExit { .. } => "waiting_for_exit",
            UpdateState::Installing { .. } => "installing",
            UpdateState::Restarting { .. } => "restarting",
            UpdateState::Done { .. } => "done",
            UpdateState::Failed { .. } => "failed",
            UpdateState::RollingBack { .. } => "rolling_back",
            UpdateState::RolledBack { .. } => "rolled_back",
        }
    }

    /// States that end a run; only `Reset` or a new check leaves them.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            UpdateState::Done { .. } | UpdateState::Failed { .. } | UpdateState::RolledBack { .. }
        )
    }

    /// True once the application may already be replaced: the user can no
    /// longer cancel and a restart must not discard state.
    pub fn is_committed(&self) -> bool {
        matches!(
            self,
            UpdateState::WaitingForExit { .. }
                | UpdateState::Installing { .. }
                | UpdateState::Restarting { .. }
                | UpdateState::RollingBack { .. }
        )
    }

    /// The only failure kind this phase may report, `None` for phases that
    /// cannot fail.
    pub fn permitted_failure(&self) -> Option<FailureKind> {
        match self {
            UpdateState::Checking => Some(FailureKind::Check),
            UpdateState::Confirmed { .. } | UpdateState::Downloading { .. } => {
                Some(FailureKind::Download)
            }
            UpdateState::Verifying { .. } => Some(FailureKind::Verify),
            UpdateState::Preparing { .. } | UpdateState::WaitingForExit { .. } => {
                Some(FailureKind::Prepare)
            }
            UpdateState::Installing { .. } => Some(FailureKind::Install),
            UpdateState::Restarting { .. } => Some(FailureKind::Relaunch),
            _ => None,
        }
    }

    fn version(&self) -> Option<&str> {
        match self {
            UpdateState::Available { version }
            | UpdateState::Confirmed { version }
            | UpdateState::Downloading { version, .. }
            | UpdateState::Verifying { version }
            | UpdateState::Preparing { version }
            | UpdateState::WaitingForExit { version }
            | UpdateState::Installing { version }
            | UpdateState::Restarting { version }
            | UpdateState::Done { version }
            | UpdateState::RollingBack { version, .. }
            | UpdateState::RolledBack { version } => Some(version),
            UpdateState::Failed { version, .. } => version.as_deref(),
            UpdateState::Idle | UpdateState::Checking => None,
        }
    }
}

impl UpdateEvent {
    pub fn name(&self) -> &'static str {
        match self {
            UpdateEvent::CheckStarted => "check_started",
            UpdateEvent::CheckFinished { .. } => "check_finished",
            UpdateEvent::UserConfirmed => "user_confirmed",
            UpdateEvent::DownloadProgress { .. } => "download_progress",
            UpdateEvent::DownloadFinished => "download_finished",
            UpdateEvent::VerifyPassed => "verify_passed",
            UpdateEvent::Prepared => "prepared",
            UpdateEvent::AppExited => "app_exited",
            UpdateEvent::InstallFinished => "install_finished",
            UpdateEvent::RelaunchHealthy => "relaunch_healthy",
            UpdateEvent::Failure(_) => "failure",
            UpdateEvent::RollbackFinished => "rollback_finished",
            UpdateEvent::Cancel => "cancel",
            UpdateEvent::Reset => "reset",
        }
    }
}

/// Applies `event` to `state`. On `Err` the caller keeps its current state.
pub fn transition(
    state: &UpdateState,
    event: &UpdateEvent,
) -> Result<UpdateState, TransitionError> {
    use UpdateEvent as E;
    use UpdateState as S;
    let invalid = || TransitionError::Invalid {
        state: state.name(),
        event: event.name(),
    };
    let version = || state.version().unwrap_or_default().to_string();
    Ok(match (state, event) {
        (S::Idle | S::Failed { .. } | S::Done { .. } | S::RolledBack { .. }, E::CheckStarted) => {
            S::Checking
        }
        (S::Checking, E::CheckFinished { newer_version }) => match newer_version {
            Some(version) if !version.is_empty() => S::Available {
                version: version.clone(),
            },
            Some(_) => return Err(invalid()),
            None => S::Idle,
        },
        (S::Available { version }, E::UserConfirmed) => S::Confirmed {
            version: version.clone(),
        },
        (S::Confirmed { version }, E::DownloadProgress { received, total }) => {
            if *total == 0 || received > total {
                return Err(TransitionError::BadProgress);
            }
            S::Downloading {
                version: version.clone(),
                received: *received,
                total: *total,
            }
        }
        (
            S::Downloading {
                version,
                received: before,
                total: expected,
            },
            E::DownloadProgress { received, total },
        ) => {
            if total != expected || received < before || received > total {
                return Err(TransitionError::BadProgress);
            }
            S::Downloading {
                version: version.clone(),
                received: *received,
                total: *total,
            }
        }
        (
            S::Downloading {
                version,
                received,
                total,
            },
            E::DownloadFinished,
        ) => {
            if received != total {
                return Err(TransitionError::IncompleteDownload);
            }
            S::Verifying {
                version: version.clone(),
            }
        }
        (S::Verifying { version }, E::VerifyPassed) => S::Preparing {
            version: version.clone(),
        },
        (S::Preparing { version }, E::Prepared) => S::WaitingForExit {
            version: version.clone(),
        },
        (S::WaitingForExit { version }, E::AppExited) => S::Installing {
            version: version.clone(),
        },
        (S::Installing { version }, E::InstallFinished) => S::Restarting {
            version: version.clone(),
        },
        (S::Restarting { version }, E::RelaunchHealthy) => S::Done {
            version: version.clone(),
        },
        // Failures: each phase accepts exactly its own kind.
        (_, E::Failure(kind)) => {
            let Some(permitted) = state.permitted_failure() else {
                return Err(invalid());
            };
            if permitted != *kind {
                return Err(TransitionError::WrongFailureKind {
                    state: state.name(),
                    kind: *kind,
                });
            }
            if kind.requires_rollback() {
                S::RollingBack {
                    kind: *kind,
                    version: version(),
                }
            } else if matches!(state, S::Checking) {
                S::Failed {
                    kind: *kind,
                    version: None,
                }
            } else {
                S::Failed {
                    kind: *kind,
                    version: Some(version()),
                }
            }
        }
        (S::RollingBack { version, .. }, E::RollbackFinished) => S::RolledBack {
            version: version.clone(),
        },
        // Cancel: only before the application exits for installation.
        (
            S::Available { .. }
            | S::Confirmed { .. }
            | S::Downloading { .. }
            | S::Verifying { .. }
            | S::Preparing { .. },
            E::Cancel,
        ) => S::Idle,
        (
            S::WaitingForExit { .. }
            | S::Installing { .. }
            | S::Restarting { .. }
            | S::RollingBack { .. },
            E::Cancel,
        ) => return Err(TransitionError::CancelNotAllowed),
        (S::Failed { .. } | S::Done { .. } | S::RolledBack { .. }, E::Reset) => S::Idle,
        _ => return Err(invalid()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use UpdateEvent as E;
    use UpdateState as S;

    fn run(events: &[UpdateEvent]) -> UpdateState {
        events.iter().fold(S::Idle, |state, event| {
            transition(&state, event)
                .unwrap_or_else(|error| panic!("{state:?} + {event:?}: {error:?}"))
        })
    }

    fn found() -> Vec<UpdateEvent> {
        vec![
            E::CheckStarted,
            E::CheckFinished {
                newer_version: Some("0.5.1".into()),
            },
        ]
    }

    fn up_to_installing() -> Vec<UpdateEvent> {
        let mut events = found();
        events.extend([
            E::UserConfirmed,
            E::DownloadProgress {
                received: 0,
                total: 100,
            },
            E::DownloadProgress {
                received: 100,
                total: 100,
            },
            E::DownloadFinished,
            E::VerifyPassed,
            E::Prepared,
            E::AppExited,
        ]);
        events
    }

    fn v(name: &str) -> String {
        name.to_string()
    }

    #[test]
    fn full_successful_run_needs_exactly_one_confirmation() {
        let mut events = up_to_installing();
        events.extend([E::InstallFinished, E::RelaunchHealthy]);
        assert_eq!(
            run(&events),
            S::Done {
                version: v("0.5.1")
            }
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| **event == E::UserConfirmed)
                .count(),
            1
        );
    }

    #[test]
    fn up_to_date_check_returns_to_idle() {
        assert_eq!(
            run(&[
                E::CheckStarted,
                E::CheckFinished {
                    newer_version: None
                }
            ]),
            S::Idle
        );
    }

    #[test]
    fn nothing_downloads_without_confirmation() {
        let available = run(&found());
        for event in [
            E::DownloadProgress {
                received: 0,
                total: 10,
            },
            E::DownloadFinished,
            E::VerifyPassed,
            E::Prepared,
            E::AppExited,
            E::InstallFinished,
            E::RelaunchHealthy,
        ] {
            assert!(
                matches!(
                    transition(&available, &event),
                    Err(TransitionError::Invalid { .. })
                ),
                "{event:?}"
            );
        }
    }

    #[test]
    fn stages_cannot_be_skipped_or_repeated() {
        let s = |kind: fn(String) -> UpdateState| kind(v("1"));
        let cases: Vec<(UpdateState, UpdateEvent)> = vec![
            (S::Idle, E::UserConfirmed),
            (S::Idle, E::VerifyPassed),
            (s(|version| S::Confirmed { version }), E::VerifyPassed),
            (s(|version| S::Verifying { version }), E::AppExited),
            (s(|version| S::Preparing { version }), E::InstallFinished),
            (
                s(|version| S::WaitingForExit { version }),
                E::InstallFinished,
            ),
            (s(|version| S::Installing { version }), E::RelaunchHealthy),
            (s(|version| S::Restarting { version }), E::InstallFinished),
            (S::Checking, E::CheckStarted),
            (s(|version| S::Available { version }), E::CheckStarted),
            (s(|version| S::Done { version }), E::UserConfirmed),
        ];
        for (state, event) in cases {
            assert!(
                matches!(
                    transition(&state, &event),
                    Err(TransitionError::Invalid { .. })
                ),
                "{state:?} + {event:?}"
            );
        }
    }

    #[test]
    fn empty_version_is_rejected() {
        assert!(
            transition(
                &S::Checking,
                &E::CheckFinished {
                    newer_version: Some(String::new())
                }
            )
            .is_err()
        );
    }

    #[test]
    fn download_progress_is_monotonic_and_bounded() {
        let confirmed = S::Confirmed { version: v("1") };
        for (received, total) in [(0, 0), (11, 10)] {
            assert_eq!(
                transition(&confirmed, &E::DownloadProgress { received, total }),
                Err(TransitionError::BadProgress)
            );
        }
        let downloading = S::Downloading {
            version: v("1"),
            received: 50,
            total: 100,
        };
        for (received, total) in [(49, 100), (60, 99), (101, 100)] {
            assert_eq!(
                transition(&downloading, &E::DownloadProgress { received, total }),
                Err(TransitionError::BadProgress)
            );
        }
        assert!(
            transition(
                &downloading,
                &E::DownloadProgress {
                    received: 50,
                    total: 100
                }
            )
            .is_ok()
        );
        assert_eq!(
            transition(&downloading, &E::DownloadFinished),
            Err(TransitionError::IncompleteDownload)
        );
    }

    #[test]
    fn cancel_is_allowed_only_before_the_app_exits() {
        let events = up_to_installing();
        // Every prefix from Available up to (excluding) AppExited.
        for len in 1..events.len() - 1 {
            let state = run(&events[..=len]);
            if matches!(state, S::WaitingForExit { .. }) {
                assert_eq!(
                    transition(&state, &E::Cancel),
                    Err(TransitionError::CancelNotAllowed)
                );
            } else {
                assert_eq!(transition(&state, &E::Cancel), Ok(S::Idle), "{state:?}");
            }
        }
        for state in [
            S::Installing { version: v("1") },
            S::Restarting { version: v("1") },
            S::RollingBack {
                kind: FailureKind::Install,
                version: v("1"),
            },
        ] {
            assert_eq!(
                transition(&state, &E::Cancel),
                Err(TransitionError::CancelNotAllowed)
            );
        }
        assert!(matches!(
            transition(&S::Idle, &E::Cancel),
            Err(TransitionError::Invalid { .. })
        ));
    }

    fn every_kind() -> [FailureKind; 6] {
        [
            FailureKind::Check,
            FailureKind::Download,
            FailureKind::Verify,
            FailureKind::Prepare,
            FailureKind::Install,
            FailureKind::Relaunch,
        ]
    }

    fn every_state() -> Vec<UpdateState> {
        let version = v("1");
        vec![
            S::Idle,
            S::Checking,
            S::Available {
                version: version.clone(),
            },
            S::Confirmed {
                version: version.clone(),
            },
            S::Downloading {
                version: version.clone(),
                received: 1,
                total: 2,
            },
            S::Verifying {
                version: version.clone(),
            },
            S::Preparing {
                version: version.clone(),
            },
            S::WaitingForExit {
                version: version.clone(),
            },
            S::Installing {
                version: version.clone(),
            },
            S::Restarting {
                version: version.clone(),
            },
            S::Done {
                version: version.clone(),
            },
            S::Failed {
                kind: FailureKind::Verify,
                version: Some(version.clone()),
            },
            S::RollingBack {
                kind: FailureKind::Install,
                version: version.clone(),
            },
            S::RolledBack { version },
        ]
    }

    #[test]
    fn each_phase_accepts_exactly_one_failure_kind() {
        let expected = [
            ("checking", FailureKind::Check),
            ("confirmed", FailureKind::Download),
            ("downloading", FailureKind::Download),
            ("verifying", FailureKind::Verify),
            ("preparing", FailureKind::Prepare),
            ("waiting_for_exit", FailureKind::Prepare),
            ("installing", FailureKind::Install),
            ("restarting", FailureKind::Relaunch),
        ];
        for state in every_state() {
            let permitted = expected
                .iter()
                .find(|(name, _)| *name == state.name())
                .map(|(_, kind)| *kind);
            assert_eq!(state.permitted_failure(), permitted, "{state:?}");
            for kind in every_kind() {
                let result = transition(&state, &E::Failure(kind));
                match permitted {
                    Some(right) if right == kind => {
                        let next = result.unwrap_or_else(|e| panic!("{state:?} {kind:?}: {e:?}"));
                        assert_eq!(
                            matches!(next, S::RollingBack { .. }),
                            kind.requires_rollback(),
                            "{state:?}"
                        );
                        assert!(matches!(next, S::Failed { .. } | S::RollingBack { .. }));
                    }
                    Some(_) => assert_eq!(
                        result,
                        Err(TransitionError::WrongFailureKind {
                            state: state.name(),
                            kind
                        }),
                        "{state:?} {kind:?}"
                    ),
                    None => assert!(
                        matches!(result, Err(TransitionError::Invalid { .. })),
                        "{state:?} {kind:?}"
                    ),
                }
            }
        }
    }

    #[test]
    fn failure_before_installation_fails_and_after_it_rolls_back() {
        for (state, kind) in [
            (S::Confirmed { version: v("1") }, FailureKind::Download),
            (
                S::Downloading {
                    version: v("1"),
                    received: 1,
                    total: 2,
                },
                FailureKind::Download,
            ),
            (S::Verifying { version: v("1") }, FailureKind::Verify),
            (S::Preparing { version: v("1") }, FailureKind::Prepare),
            (S::WaitingForExit { version: v("1") }, FailureKind::Prepare),
        ] {
            assert_eq!(
                transition(&state, &E::Failure(kind)),
                Ok(S::Failed {
                    kind,
                    version: Some(v("1"))
                }),
                "{state:?}"
            );
        }
        for (state, kind) in [
            (S::Installing { version: v("1") }, FailureKind::Install),
            (S::Restarting { version: v("1") }, FailureKind::Relaunch),
        ] {
            let rolling = transition(&state, &E::Failure(kind)).unwrap();
            assert!(matches!(rolling, S::RollingBack { .. }));
            assert_eq!(
                transition(&rolling, &E::RollbackFinished),
                Ok(S::RolledBack { version: v("1") })
            );
        }
        assert_eq!(
            transition(&S::Checking, &E::Failure(FailureKind::Check)),
            Ok(S::Failed {
                kind: FailureKind::Check,
                version: None
            })
        );
    }

    #[test]
    fn failure_kinds_have_a_retry_policy() {
        let blocking: Vec<_> = every_kind()
            .into_iter()
            .filter(|kind| kind.blocks_version())
            .collect();
        assert_eq!(
            blocking,
            [
                FailureKind::Verify,
                FailureKind::Prepare,
                FailureKind::Install,
                FailureKind::Relaunch
            ]
        );
        for kind in every_kind() {
            if kind.requires_rollback() {
                assert!(kind.blocks_version());
            }
        }
    }

    #[test]
    fn terminal_states_leave_only_by_reset_or_a_new_check() {
        for state in [
            S::Done { version: v("1") },
            S::Failed {
                kind: FailureKind::Verify,
                version: Some(v("1")),
            },
            S::RolledBack { version: v("1") },
        ] {
            assert!(state.is_terminal());
            assert_eq!(transition(&state, &E::Reset), Ok(S::Idle));
            assert_eq!(transition(&state, &E::CheckStarted), Ok(S::Checking));
            assert!(transition(&state, &E::UserConfirmed).is_err());
        }
        for state in [S::Idle, S::Checking, S::Installing { version: v("1") }] {
            assert!(transition(&state, &E::Reset).is_err(), "{state:?}");
        }
    }

    #[test]
    fn committed_states_are_exactly_those_after_the_point_of_no_return() {
        assert!(S::WaitingForExit { version: v("1") }.is_committed());
        assert!(!S::Preparing { version: v("1") }.is_committed());
        assert!(!S::Idle.is_committed());
    }
}
