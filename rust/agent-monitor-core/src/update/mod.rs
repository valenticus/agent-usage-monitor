//! Platform-independent core of the application updater (F-9 Phase 2).
//!
//! F9.2 foundation only: channel classification, the update state machine, the
//! automatic-check policy, the transaction journal and pure recovery logic. It
//! performs **no network access, no cryptography and no UI work**, and uses no
//! Windows or AppKit API; native probes and adapters live in the UI crate.
//! See `docs/f9-updater-architecture.md`.

pub mod channel;
pub mod consent;
pub mod journal;
pub mod paths;
pub mod policy;
pub mod recovery;
pub mod state;

pub use channel::{
    Channel, ChannelEvidence, Fact, MacArch, MacFacts, NATIVE_MACOS_SELF_UPDATE, PackageIdentity,
    Platform, WindowsFacts, classify, classify_with,
};
pub use consent::{UpdateConsent, update_consent};
pub use journal::{
    BackupRecord, Journal, JournalError, JournalPhase, MAX_JOURNAL_BYTES, can_begin_transaction,
};
pub use paths::{
    PathError, PathSnapshot, TransactionRoot, TxId, TxName, expected_backup_name,
    expected_staged_name, is_link_or_reparse,
};
pub use policy::{
    AUTOMATIC_CHECK_INTERVAL, CheckBlocked, MAX_ATTEMPTS, StorageHealth, automatic_check_due,
    automatic_check_gate, retry_blocked, run_automatic_check, version_retry_blocked,
};
pub use recovery::{LeftoverAction, RecoveryAction, RecoveryFacts, leftover_action, recover};
pub use state::{FailureKind, TransitionError, UpdateEvent, UpdateState, transition};
