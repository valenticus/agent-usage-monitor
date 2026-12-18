//! Start-up recovery (F9.4c): what the application does about a transaction
//! that an earlier run left unfinished, and what it tells the interface about
//! the last update.
//!
//! The application never replaces files under itself:
//!
//! * a transaction that died **before** the hand-over (`Downloading`,
//!   `Verified`, `Prepared`) changed nothing, so it is closed here by the
//!   engine's own recovery and its leftovers are removed;
//! * a transaction whose helper died (`WaitingForExit`, `Installing`,
//!   `RollingBack`, or `Installed` for another version than the one now
//!   running) needs files restored, which cannot happen under a running
//!   executable: the application starts a new helper from a verified copy and
//!   **exits**; the helper waits for it to be gone, recovers, and starts the
//!   right version;
//! * a finished transaction only has its leftovers removed.
//!
//! Without a journal nothing is touched (and nothing is created).

use agent_usage_monitor_core::update::{Journal, JournalError, JournalPhase, TxId};

use super::adapter::{AdapterEnv, with_ops};
use super::backup::Faults;
use super::engine::{Engine, NotReady, mark_recovery_broken_for_journal, recovery_marked_broken};
use super::fsx::PinnedDir;
use super::lock::{GATE_WAIT, JOURNAL_FILE, UpdateArea};
use super::portable_adapter;
use crate::update_service::Failure;

/// What the caller (the application's start-up) must do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Startup {
    /// Go on starting.
    Continue,
    /// A helper has taken over: exit now so that it can work.
    HandedOver,
}

/// True when the update folder and a journal file exist (nothing is created).
pub fn journal_present(area: &UpdateArea) -> bool {
    PinnedDir::open(area.root())
        .and_then(|root| root.exists(JOURNAL_FILE))
        .unwrap_or(false)
}

/// Distinguishes a structurally corrupt journal from a missing journal or a
/// transient I/O/lock failure. The file is never modified here.
pub fn journal_corrupt(area: &UpdateArea) -> bool {
    if !journal_present(area) {
        return false;
    }
    let Ok(_lock) = area.lock_gate(GATE_WAIT) else {
        return false;
    };
    matches!(
        Journal::read(&area.journal_path()),
        Err(JournalError::TooLarge
            | JournalError::Malformed
            | JournalError::UnsupportedSchema(_)
            | JournalError::Invalid(_)
            | JournalError::BadPhaseOrder { .. }
            | JournalError::WrongFailureKind { .. }
            | JournalError::Path(_)
            | JournalError::ChannelMismatch)
    )
}

/// The journal, only when the update folder and the file exist (nothing is created).
fn read_journal(area: &UpdateArea) -> Option<Journal> {
    if !journal_present(area) {
        return None;
    }
    let _lock = area.lock_gate(GATE_WAIT).ok()?;
    Journal::read(&area.journal_path()).ok()?
}

/// The journal, when there is one (nothing is created).
pub fn journal(area: &UpdateArea) -> Option<Journal> {
    read_journal(area)
}

/// A Portable journal whose target sidecar cannot be authenticated is left untouched and
/// permanently exits automatic recovery. The auxiliary marker reports `Unconfirmed`; the
/// unfinished authoritative journal continues to block a new transaction.
pub fn refuse_unbound_portable_recovery(
    area: &UpdateArea,
    journal: &Journal,
    needs_recovery: bool,
) -> bool {
    if !needs_recovery
        || journal.channel != agent_usage_monitor_core::update::Channel::WindowsPortable
        || journal.phase.is_terminal()
    {
        return false;
    }
    mark_recovery_broken_for_journal(area, journal)
}

/// `needs_recovery` is the start gate's verdict (a transaction past the point
/// where the application may run, with no live helper and none starting).
/// `running_version` is this application's version.
pub fn recover_at_start(env: &AdapterEnv, needs_recovery: bool, running_version: &str) -> Startup {
    let area = &env.area;
    let Some(journal) = read_journal(area) else {
        return Startup::Continue;
    };
    match journal.phase {
        phase if phase.is_terminal() => {
            // Also the retry of a Portable folder whose removal was pending (DP-6: only
            // by the name of this finished transaction).
            portable_adapter::cleanup(env, &journal);
            Startup::Continue
        }
        JournalPhase::Downloading | JournalPhase::Verified | JournalPhase::Prepared => {
            close_before_hand_over(env);
            Startup::Continue
        }
        JournalPhase::WaitingForExit | JournalPhase::Installing | JournalPhase::RollingBack => {
            // A transaction declared broken has nothing left to recover: no helper (it would do
            // nothing and the application would exit, locking the user out); start and report it.
            if needs_recovery && !recovery_marked_broken(area, &journal.tx_id) {
                hand_over(env, &journal.tx_id)
            } else {
                Startup::Continue
            }
        }
        JournalPhase::Installed => {
            // The new version is installed. If this is it, its health report
            // (a few seconds from now) ends the transaction; if it is not, or
            // nobody can end the transaction, a helper must.
            let helper_gone = matches!(area.helper_alive(), Ok(false));
            if journal.to_version != running_version && helper_gone {
                hand_over(env, &journal.tx_id)
            } else {
                Startup::Continue
            }
        }
        _ => Startup::Continue,
    }
}

fn hand_over(env: &AdapterEnv, tx: &TxId) -> Startup {
    match (env.spawn_helper)(tx) {
        Ok(()) => Startup::HandedOver,
        // The helper could not be started: keep running and try again next time.
        Err(_) => Startup::Continue,
    }
}

/// Nothing was replaced yet: the engine's recovery closes the transaction and
/// the cleanup removes its backup and staged files.
fn close_before_hand_over(env: &AdapterEnv) {
    let host = (env.host)();
    // The held-installer gate is not needed to *close* a transaction.
    let (mut auth, mut launcher) = (NotReady, NotReady);
    let mut faults = Faults::none();
    with_ops(env, None, |ops| {
        let mut engine = Engine {
            area: &env.area,
            ops,
            auth: &mut auth,
            host: &*host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        let _ = engine.recover_on_start(false);
    });
    if let Some(after) = read_journal(&env.area) {
        portable_adapter::cleanup(env, &after);
    }
}

// ------------------------------------------------- what the interface is told

const REPORTED_FILE: &str = "update-reported.json";

/// The outcome of the last transaction, if it ended badly and the user has not
/// been told yet. `Reverted`: the previous version is confirmed in place;
/// `Unconfirmed`: the installed version could not be confirmed.
pub fn unreported_outcome(area: &UpdateArea) -> Option<(TxId, Failure)> {
    let journal = read_journal(area)?;
    let failure = match journal.phase {
        JournalPhase::RolledBack | JournalPhase::Failed => Failure::Reverted,
        _ if recovery_marked_broken(area, &journal.tx_id) => Failure::Unconfirmed,
        _ => return None,
    };
    // A failure before anything was staged was already shown when it happened.
    if journal.phase == JournalPhase::Failed && journal.staged.is_none() {
        return None;
    }
    let root = PinnedDir::open(area.root()).ok()?;
    if let Ok(mut file) = root.open_read(REPORTED_FILE) {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::Read::take(&mut file, 128), &mut text);
        if text.trim() == journal.tx_id.as_str() {
            return None;
        }
    }
    Some((journal.tx_id, failure))
}

/// Remembers that the user has been told about `tx`.
pub fn mark_reported(area: &UpdateArea, tx: &TxId) {
    if let Ok(root) = PinnedDir::open(area.root()) {
        let _ = root.write_atomic(REPORTED_FILE, tx.as_str().as_bytes());
    }
}
