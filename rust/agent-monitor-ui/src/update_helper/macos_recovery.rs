//! Ephemeral identity binding for a macOS helper resuming one journal.
//!
//! This is deliberately not serialized: the context is reconstructed from the
//! validated shared journal and fresh filesystem/process probes. It is not a
//! second journal, an authorization token, or authority to install new bytes.

#[cfg(target_os = "macos")]
use crate::macos_update_runtime::VerifiedHelperFacts;
use agent_usage_monitor_core::update::{
    Channel, Journal, JournalPhase, MacInstallIdentity, TxId, TxName,
};

/// Identity of the fixed updater executable embedded in the verified AUM app.
/// Native capture fills the file identity and digest only after strict bundle
/// validation and descriptor-relative, no-follow executable inspection.
/// Immutable identity facts for one executable. Intentionally non-serializable
/// and constructible only by the macOS verification module; persisted records
/// use `PersistedHelperIdentity` in that module instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct VerifiedHelperIdentity {
    bundle_id: String,
    team_id: String,
    designated_requirement: String,
    version: String,
    architecture: String,
    device: u64,
    inode: u64,
    sha256: [u8; 32],
    cdhash: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PersistedHelperIdentity {
    pub(super) bundle_id: String,
    pub(super) team_id: String,
    pub(super) designated_requirement: String,
    pub(super) version: String,
    pub(super) architecture: String,
    pub(super) device: u64,
    pub(super) inode: u64,
    pub(super) sha256: [u8; 32],
    pub(super) cdhash: Vec<u8>,
}

impl VerifiedHelperIdentity {
    #[cfg(target_os = "macos")]
    pub(super) const RELATIVE_PATH: &'static str = "Contents/MacOS/agent-usage-monitor";

    #[cfg(target_os = "macos")]
    pub(super) fn verified(facts: VerifiedHelperFacts) -> Self {
        Self {
            bundle_id: facts.bundle_id().to_owned(),
            team_id: facts.team_id().to_owned(),
            designated_requirement: facts.designated_requirement().to_owned(),
            version: facts.version().to_owned(),
            architecture: facts.architecture().to_owned(),
            device: facts.device(),
            inode: facts.inode(),
            sha256: *facts.sha256(),
            cdhash: facts.cdhash().to_vec(),
        }
    }

    pub(super) fn to_persisted(&self) -> PersistedHelperIdentity {
        PersistedHelperIdentity {
            bundle_id: self.bundle_id.clone(),
            team_id: self.team_id.clone(),
            designated_requirement: self.designated_requirement.clone(),
            version: self.version.clone(),
            architecture: self.architecture.clone(),
            device: self.device,
            inode: self.inode,
            sha256: self.sha256,
            cdhash: self.cdhash.clone(),
        }
    }

    /// Compare stable content/code identity. Bundle path is a mutable location
    /// and is validated separately against the journal-derived authorized slot.
    pub(super) fn same_executable(&self, record: &PersistedHelperIdentity) -> bool {
        self.bundle_id == record.bundle_id
            && self.team_id == record.team_id
            && self.designated_requirement == record.designated_requirement
            && self.version == record.version
            && self.architecture == record.architecture
            && self.device == record.device
            && self.inode == record.inode
            && self.sha256 == record.sha256
            && self.cdhash == record.cdhash
    }

    /// Stable code identity for the authorized backup copy used by reverse
    /// recovery. Its inode is expected to differ because Engine restores a
    /// verified copy; callers still bind location through swap state/digest.
    pub(super) fn same_code_identity(&self, record: &PersistedHelperIdentity) -> bool {
        self.bundle_id == record.bundle_id
            && self.team_id == record.team_id
            && self.designated_requirement == record.designated_requirement
            && self.version == record.version
            && self.architecture == record.architecture
            && self.sha256 == record.sha256
            && self.cdhash == record.cdhash
    }

    pub(super) fn validate_for(
        &self,
        journal: &Journal,
        install: &MacInstallIdentity,
        bundle_identity: FileIdentity,
    ) -> Result<(), ContextError> {
        let expected_arch = match journal.channel {
            Channel::MacDmgIntel => "x86_64",
            Channel::MacDmgArm64 => "arm64",
            _ => return Err(ContextError::WrongChannel),
        };
        if bundle_identity.inode == 0
            || self.bundle_id != install.bundle_id()
            || self.team_id != install.team_id()
            || self.designated_requirement != install.designated_requirement()
            || (self.version != journal.from_version && self.version != journal.to_version)
            || self.architecture != expected_arch
            || self.device == 0
            || self.inode == 0
            || self.sha256 == [0; 32]
            || self.cdhash.is_empty()
            || self.cdhash.len() > 64
        {
            return Err(ContextError::HelperMismatch);
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn version(&self) -> &str {
        &self.version
    }
    #[cfg(target_os = "macos")]
    pub(super) fn device(&self) -> u64 {
        self.device
    }
    #[cfg(target_os = "macos")]
    pub(super) fn inode(&self) -> u64 {
        self.inode
    }
}

fn validate_helper_record(record: &PersistedHelperIdentity) -> Result<(), ContextError> {
    if record.bundle_id.is_empty()
        || record.team_id.is_empty()
        || record.designated_requirement.is_empty()
        || record.version.is_empty()
        || !matches!(record.architecture.as_str(), "x86_64" | "arm64")
        || record.device == 0
        || record.inode == 0
        || record.sha256 == [0; 32]
        || record.cdhash.is_empty()
        || record.cdhash.len() > 64
    {
        return Err(ContextError::InvalidHelperRecord);
    }
    Ok(())
}

impl PersistedHelperIdentity {
    #[cfg(target_os = "macos")]
    pub(super) fn validate(&self) -> Result<(), ContextError> {
        validate_helper_record(self)
    }
}

/// Transaction-scoped, process-local recovery authority, rebuilt from facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecoveryContext {
    tx_id: TxId,
    channel: Channel,
    from_version: String,
    to_version: String,
    journal_fingerprint: [u8; 32],
    swap_fingerprint: [u8; 32],
    backup: Option<agent_usage_monitor_core::update::BackupRecord>,
    transaction_device: u64,
    transaction_inode: u64,
    installation: MacInstallIdentity,
    helper: VerifiedHelperIdentity,
    old_helper: PersistedHelperIdentity,
    new_helper: PersistedHelperIdentity,
    caller_version: String,
    caller_bundle_identity: FileIdentity,
}

#[derive(serde::Serialize)]
struct JournalBinding<'a> {
    schema_version: u32,
    channel: Channel,
    tx_id: &'a TxId,
    from_version: &'a str,
    to_version: &'a str,
    attempt: u32,
    started_unix: i64,
    staged: &'a Option<TxName>,
}

fn journal_binding_fingerprint(journal: &Journal) -> Result<[u8; 32], ContextError> {
    let binding = JournalBinding {
        schema_version: journal.schema_version,
        channel: journal.channel,
        tx_id: &journal.tx_id,
        from_version: &journal.from_version,
        to_version: &journal.to_version,
        attempt: journal.attempt,
        started_unix: journal.started_unix,
        staged: &journal.staged,
    };
    let bytes = serde_json::to_vec(&binding).map_err(|_| ContextError::InvalidJournal)?;
    use sha2::Digest;
    Ok(sha2::Sha256::digest(bytes).into())
}

impl RecoveryContext {
    #[cfg(target_os = "macos")]
    pub(super) fn swap_fingerprint(&self) -> [u8; 32] {
        self.swap_fingerprint
    }

    #[cfg(test)]
    pub(super) fn reconstruct(
        journal: &Journal,
        transaction_device: u64,
        transaction_inode: u64,
        installation: MacInstallIdentity,
        helper: VerifiedHelperIdentity,
    ) -> Result<Self, ContextError> {
        let caller_version = helper.version.clone();
        let caller_bundle_identity = FileIdentity {
            device: helper.device,
            inode: helper.inode,
        };
        Self::reconstruct_for_transaction(
            journal,
            transaction_device,
            transaction_inode,
            installation,
            helper.clone(),
            helper.to_persisted(),
            helper.to_persisted(),
            [9; 32],
            caller_version,
            caller_bundle_identity,
        )
    }

    #[allow(clippy::too_many_arguments)] // Each input is an independently re-probed identity fact.
    pub(super) fn reconstruct_for_transaction(
        journal: &Journal,
        transaction_device: u64,
        transaction_inode: u64,
        installation: MacInstallIdentity,
        helper: VerifiedHelperIdentity,
        old_helper: PersistedHelperIdentity,
        new_helper: PersistedHelperIdentity,
        swap_fingerprint: [u8; 32],
        caller_version: String,
        caller_bundle_identity: FileIdentity,
    ) -> Result<Self, ContextError> {
        journal
            .validate()
            .map_err(|_| ContextError::InvalidJournal)?;
        if transaction_device == 0 || transaction_inode == 0 {
            return Err(ContextError::InvalidTransactionIdentity);
        }
        helper.validate_for(journal, &installation, caller_bundle_identity)?;
        validate_helper_record(&old_helper)?;
        validate_helper_record(&new_helper)?;
        let journal_fingerprint = journal_binding_fingerprint(journal)?;
        Ok(Self {
            tx_id: journal.tx_id.clone(),
            channel: journal.channel,
            from_version: journal.from_version.clone(),
            to_version: journal.to_version.clone(),
            journal_fingerprint,
            swap_fingerprint,
            backup: journal.backup.clone(),
            transaction_device,
            transaction_inode,
            installation,
            helper,
            old_helper,
            new_helper,
            caller_version,
            caller_bundle_identity,
        })
    }

    /// Recheck every authority-bearing input immediately before helper work.
    pub(super) fn authorize_resume(
        &self,
        journal: &Journal,
        transaction_device: u64,
        transaction_inode: u64,
        installation: &MacInstallIdentity,
        helper: &VerifiedHelperIdentity,
        swap_fingerprint: [u8; 32],
    ) -> Result<(), ContextError> {
        journal
            .validate()
            .map_err(|_| ContextError::InvalidJournal)?;
        let fingerprint = journal_binding_fingerprint(journal)?;
        if journal.tx_id != self.tx_id
            || journal.channel != self.channel
            || journal.from_version != self.from_version
            || journal.to_version != self.to_version
            || fingerprint != self.journal_fingerprint
            || swap_fingerprint != self.swap_fingerprint
            || (journal.backup != self.backup
                && !(journal.phase == JournalPhase::Healthy && journal.backup.is_none()))
        {
            return Err(ContextError::JournalChanged);
        }
        if (transaction_device, transaction_inode)
            != (self.transaction_device, self.transaction_inode)
        {
            return Err(ContextError::TransactionReplaced);
        }
        if installation != &self.installation {
            return Err(ContextError::InstallationChanged);
        }
        helper.validate_for(journal, installation, self.caller_bundle_identity)?;
        let caller_is_old = self.caller_version == self.from_version;
        let caller_is_new = self.caller_version == self.to_version;
        let operation_allowed = match journal.phase {
            JournalPhase::Prepared | JournalPhase::WaitingForExit | JournalPhase::Installing => {
                caller_is_old || caller_is_new
            }
            JournalPhase::Installed => caller_is_new,
            JournalPhase::RollingBack => caller_is_old || caller_is_new,
            JournalPhase::Healthy | JournalPhase::RolledBack | JournalPhase::Failed => {
                caller_is_old || caller_is_new
            }
            // Engine handles these phases without invoking ChannelOps; a
            // scoped recovery record is not expected to exist yet.
            JournalPhase::Downloading | JournalPhase::Verified => false,
        };
        if !operation_allowed || !helper.same_executable(&self.helper.to_persisted()) {
            return Err(ContextError::HelperMismatch);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)] // Keep all transaction and caller proofs explicit at the boundary.
    pub(super) fn authorize_operation(
        &self,
        journal: &Journal,
        transaction_device: u64,
        transaction_inode: u64,
        installation: &MacInstallIdentity,
        helper: &VerifiedHelperIdentity,
        caller_version: &str,
        operation: RecoveryOperation,
        swap_fingerprint: [u8; 32],
    ) -> Result<(), ContextError> {
        journal
            .validate()
            .map_err(|_| ContextError::InvalidJournal)?;
        let terminal_cleanup =
            operation == RecoveryOperation::Cleanup && journal.phase.is_terminal();
        if journal.tx_id != self.tx_id
            || journal.channel != self.channel
            || journal.from_version != self.from_version
            || journal.to_version != self.to_version
            || journal_binding_fingerprint(journal)? != self.journal_fingerprint
            || (swap_fingerprint != self.swap_fingerprint && !terminal_cleanup)
            || (journal.backup != self.backup
                && !(journal.phase == JournalPhase::Healthy && journal.backup.is_none()))
        {
            return Err(ContextError::JournalChanged);
        }
        if (transaction_device, transaction_inode)
            != (self.transaction_device, self.transaction_inode)
        {
            return Err(ContextError::TransactionReplaced);
        }
        if installation != &self.installation {
            return Err(ContextError::InstallationChanged);
        }
        helper.validate_for(journal, installation, self.caller_bundle_identity)?;
        let caller_old = caller_version == self.from_version;
        let caller_new = caller_version == self.to_version;
        let allowed = match operation {
            RecoveryOperation::Inspect => {
                matches!(
                    journal.phase,
                    JournalPhase::WaitingForExit
                        | JournalPhase::Prepared
                        | JournalPhase::Installing
                        | JournalPhase::Installed
                        | JournalPhase::RollingBack
                        | JournalPhase::Healthy
                ) && (caller_old || caller_new)
            }
            RecoveryOperation::Restore => match journal.phase {
                JournalPhase::Installing | JournalPhase::RollingBack => caller_old || caller_new,
                JournalPhase::Installed => caller_new,
                _ => false,
            },
            // Shared Engine removes a backup only on Healthy completion or
            // Healthy recovery cleanup. RolledBack/Failed return without it.
            RecoveryOperation::RemoveBackup => journal.phase == JournalPhase::Healthy,
            RecoveryOperation::Cleanup => journal.phase.is_terminal(),
        };
        let caller_is_recorded = helper.same_code_identity(&self.old_helper)
            || helper.same_code_identity(&self.new_helper);
        if allowed && caller_is_recorded {
            Ok(())
        } else {
            Err(ContextError::OperationDenied)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecoveryOperation {
    Inspect,
    Restore,
    RemoveBackup,
    Cleanup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileIdentity {
    pub(super) device: u64,
    pub(super) inode: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContextError {
    InvalidJournal,
    InvalidTransactionIdentity,
    WrongChannel,
    JournalChanged,
    TransactionReplaced,
    InstallationChanged,
    HelperMismatch,
    OperationDenied,
    InvalidHelperRecord,
}

#[cfg(test)]
mod tests {
    use super::{
        ContextError, FileIdentity, PersistedHelperIdentity, RecoveryContext, RecoveryOperation,
        VerifiedHelperIdentity, validate_helper_record,
    };
    use agent_usage_monitor_core::update::{Channel, Journal, MacInstallIdentity, TxId};

    const BUNDLE_ID: &str = "com.valenticus.agent-usage-monitor";
    const TEAM: &str = "TESTTEAM42";
    const REQUIREMENT: &str = "anchor apple generic and identifier \"com.valenticus.agent-usage-monitor\" and certificate leaf[subject.OU] = \"TESTTEAM42\"";

    fn install() -> MacInstallIdentity {
        MacInstallIdentity::new(
            "123e4567-e89b-42d3-a456-426614174000".into(),
            BUNDLE_ID.into(),
            "/Applications/Agent Usage Monitor.app".into(),
            REQUIREMENT.into(),
            TEAM.into(),
        )
        .unwrap()
    }

    fn journal() -> Journal {
        use agent_usage_monitor_core::update::JournalPhase;
        let mut journal = Journal::new(
            Channel::MacDmgArm64,
            "0.4.1",
            "0.4.2",
            TxId::new("123e4567e89b42d3a456426614174000").unwrap(),
            1_800_000_000,
        )
        .unwrap();
        journal.record_staged().unwrap();
        journal
            .advance(JournalPhase::Verified, journal.updated_unix)
            .unwrap();
        journal.record_backup(true).unwrap();
        journal
            .advance(JournalPhase::Prepared, journal.updated_unix)
            .unwrap();
        journal
            .advance(JournalPhase::WaitingForExit, journal.updated_unix)
            .unwrap();
        journal
    }

    fn helper(version: &str) -> VerifiedHelperIdentity {
        VerifiedHelperIdentity {
            bundle_id: BUNDLE_ID.into(),
            team_id: TEAM.into(),
            designated_requirement: REQUIREMENT.into(),
            version: version.into(),
            architecture: "arm64".into(),
            device: 1,
            inode: 2,
            sha256: [7; 32],
            cdhash: vec![7; 20],
        }
    }

    fn swap_fingerprint() -> [u8; 32] {
        [9; 32]
    }

    #[test]
    fn persisted_identity_schema_rejects_unknown_fields_and_invalid_cdhash() {
        let valid = helper("0.4.2").to_persisted();
        let mut value = serde_json::to_value(&valid).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert("unreviewed_authority".into(), serde_json::Value::Bool(true));
        assert!(serde_json::from_value::<PersistedHelperIdentity>(value).is_err());

        let mut invalid = valid;
        invalid.cdhash.clear();
        assert_eq!(
            validate_helper_record(&invalid),
            Err(ContextError::InvalidHelperRecord)
        );
    }

    fn context() -> (
        Journal,
        MacInstallIdentity,
        VerifiedHelperIdentity,
        RecoveryContext,
    ) {
        let journal = journal();
        let install = install();
        let helper = helper("0.4.2");
        let context =
            RecoveryContext::reconstruct(&journal, 4, 9, install.clone(), helper.clone()).unwrap();
        (journal, install, helper, context)
    }

    #[test]
    fn caller_and_operation_authorization_matrix_is_phase_bound() {
        use agent_usage_monitor_core::update::JournalPhase;
        let mut journal = journal();
        let install = install();
        let mut old = helper("0.4.1");
        old.inode = 3;
        old.sha256 = [8; 32];
        let new = helper("0.4.2");
        let context = RecoveryContext::reconstruct_for_transaction(
            &journal,
            4,
            9,
            install.clone(),
            new.clone(),
            old.to_persisted(),
            new.to_persisted(),
            swap_fingerprint(),
            "0.4.2".into(),
            FileIdentity {
                device: 1,
                inode: 2,
            },
        )
        .unwrap();
        let authorize =
            |journal: &Journal, caller: &VerifiedHelperIdentity, version: &str, operation| {
                context.authorize_operation(
                    journal,
                    4,
                    9,
                    &install,
                    caller,
                    version,
                    operation,
                    swap_fingerprint(),
                )
            };

        // Prepared and WaitingForExit allow Engine inspection; neither may restore.
        let prepared = Journal {
            phase: JournalPhase::Prepared,
            ..journal.clone()
        };
        assert!(authorize(&prepared, &old, "0.4.1", RecoveryOperation::Inspect).is_ok());
        assert!(authorize(&journal, &old, "0.4.1", RecoveryOperation::Inspect).is_ok());
        assert!(authorize(&journal, &new, "0.4.2", RecoveryOperation::Inspect).is_ok());
        assert_eq!(
            authorize(&journal, &old, "0.4.1", RecoveryOperation::Restore),
            Err(ContextError::OperationDenied)
        );
        assert_eq!(
            authorize(&journal, &new, "0.4.2", RecoveryOperation::RemoveBackup),
            Err(ContextError::OperationDenied)
        );

        journal
            .advance(JournalPhase::Installing, journal.updated_unix + 1)
            .unwrap();
        assert!(authorize(&journal, &old, "0.4.1", RecoveryOperation::Restore).is_ok());
        assert!(authorize(&journal, &new, "0.4.2", RecoveryOperation::Restore).is_ok());
        journal
            .advance(JournalPhase::Installed, journal.updated_unix + 1)
            .unwrap();
        assert!(authorize(&journal, &old, "0.4.1", RecoveryOperation::Restore).is_err());
        assert!(authorize(&journal, &new, "0.4.2", RecoveryOperation::Restore).is_ok());
        journal
            .fail(
                agent_usage_monitor_core::update::FailureKind::Relaunch,
                journal.updated_unix + 1,
            )
            .unwrap();
        assert_eq!(journal.phase, JournalPhase::RollingBack);
        assert!(authorize(&journal, &old, "0.4.1", RecoveryOperation::Restore).is_ok());
        assert!(authorize(&journal, &new, "0.4.2", RecoveryOperation::Restore).is_ok());
        journal
            .advance(JournalPhase::RolledBack, journal.updated_unix + 1)
            .unwrap();
        assert!(authorize(&journal, &old, "0.4.1", RecoveryOperation::Cleanup).is_ok());
        assert!(authorize(&journal, &new, "0.4.2", RecoveryOperation::Cleanup).is_ok());
        assert_eq!(
            authorize(&journal, &new, "0.4.2", RecoveryOperation::RemoveBackup),
            Err(ContextError::OperationDenied)
        );
    }

    #[test]
    fn terminal_cleanup_accepts_the_post_restore_swap_fingerprint_only() {
        use agent_usage_monitor_core::update::{FailureKind, JournalPhase};
        let (mut journal, install, helper, context) = context();
        journal
            .advance(JournalPhase::Installing, journal.updated_unix + 1)
            .unwrap();
        journal
            .fail(FailureKind::Install, journal.updated_unix + 1)
            .unwrap();
        journal
            .advance(JournalPhase::RolledBack, journal.updated_unix + 1)
            .unwrap();

        assert!(
            context
                .authorize_operation(
                    &journal,
                    4,
                    9,
                    &install,
                    &helper,
                    "0.4.2",
                    RecoveryOperation::Cleanup,
                    [10; 32],
                )
                .is_ok()
        );
        assert_eq!(
            context.authorize_operation(
                &journal,
                4,
                9,
                &install,
                &helper,
                "0.4.2",
                RecoveryOperation::Restore,
                [10; 32],
            ),
            Err(ContextError::JournalChanged)
        );
    }

    /// M3: the authorization decision for EVERY journal phase x caller
    /// (old/new helper) x operation, against an independently written table.
    /// A phase that cannot be authorized at all (no recovery operations, or an
    /// unusable journal) is refused for every caller and operation.
    #[test]
    fn authorization_is_exhaustive_over_phase_caller_and_operation() {
        use agent_usage_monitor_core::update::{FailureKind, JournalPhase as P};
        let base = journal(); // WaitingForExit
        let install = install();
        let mut old = helper("0.4.1");
        old.inode = 3;
        old.sha256 = [8; 32];
        old.cdhash = vec![8; 20];
        let new = helper("0.4.2");
        let context = RecoveryContext::reconstruct_for_transaction(
            &base,
            4,
            9,
            install.clone(),
            new.clone(),
            old.to_persisted(),
            new.to_persisted(),
            swap_fingerprint(),
            "0.4.2".into(),
            FileIdentity {
                device: 1,
                inode: 2,
            },
        )
        .unwrap();
        let advance = |journal: &Journal, phase| {
            let mut next = journal.clone();
            next.advance(phase, next.updated_unix + 1).unwrap();
            next
        };
        let installing = advance(&base, P::Installing);
        let installed = advance(&installing, P::Installed);
        let healthy = advance(&installed, P::Healthy);
        let mut rolling_back = installing.clone();
        rolling_back
            .fail(FailureKind::Install, rolling_back.updated_unix + 1)
            .unwrap();
        let rolled_back = advance(&rolling_back, P::RolledBack);
        let mut failed = base.clone();
        failed
            .fail(FailureKind::Prepare, failed.updated_unix + 1)
            .unwrap();
        let phases = [
            (
                P::Downloading,
                Journal {
                    phase: P::Downloading,
                    ..base.clone()
                },
            ),
            (
                P::Verified,
                Journal {
                    phase: P::Verified,
                    ..base.clone()
                },
            ),
            (
                P::Prepared,
                Journal {
                    phase: P::Prepared,
                    ..base.clone()
                },
            ),
            (P::WaitingForExit, base.clone()),
            (P::Installing, installing),
            (P::Installed, installed),
            (P::Healthy, healthy),
            (P::RollingBack, rolling_back),
            (P::RolledBack, rolled_back),
            (P::Failed, failed),
        ];
        // (phase, operation, old caller allowed, new caller allowed)
        let allowed = |phase: P, operation: RecoveryOperation, new_caller: bool| match operation {
            RecoveryOperation::Inspect => matches!(
                phase,
                P::WaitingForExit
                    | P::Prepared
                    | P::Installing
                    | P::Installed
                    | P::RollingBack
                    | P::Healthy
            ),
            RecoveryOperation::Restore => match phase {
                P::Installing | P::RollingBack => true,
                P::Installed => new_caller,
                _ => false,
            },
            RecoveryOperation::RemoveBackup => phase == P::Healthy,
            RecoveryOperation::Cleanup => matches!(phase, P::Healthy | P::RolledBack | P::Failed),
        };
        let mut checked = 0;
        for (phase, journal) in &phases {
            for (caller, version, is_new) in [(&old, "0.4.1", false), (&new, "0.4.2", true)] {
                for operation in [
                    RecoveryOperation::Inspect,
                    RecoveryOperation::Restore,
                    RecoveryOperation::RemoveBackup,
                    RecoveryOperation::Cleanup,
                ] {
                    let result = context.authorize_operation(
                        journal,
                        4,
                        9,
                        &install,
                        caller,
                        version,
                        operation,
                        swap_fingerprint(),
                    );
                    let expected = allowed(*phase, operation, is_new);
                    // Downloading and Verified never reach recovery: the
                    // journal does not match the bound backup.
                    if matches!(phase, P::Downloading | P::Verified) {
                        assert!(result.is_err(), "{phase:?} {version} {operation:?}");
                    } else if expected {
                        assert_eq!(result, Ok(()), "{phase:?} {version} {operation:?}");
                    } else {
                        assert_eq!(
                            result,
                            Err(ContextError::OperationDenied),
                            "{phase:?} {version} {operation:?}"
                        );
                    }
                    checked += 1;
                }
            }
            // A caller that is neither the recorded old nor new version is
            // never authorized for any operation.
            let stranger = helper("0.9.9");
            for operation in [
                RecoveryOperation::Inspect,
                RecoveryOperation::Restore,
                RecoveryOperation::RemoveBackup,
                RecoveryOperation::Cleanup,
            ] {
                assert!(
                    context
                        .authorize_operation(
                            journal,
                            4,
                            9,
                            &install,
                            &stranger,
                            "0.9.9",
                            operation,
                            swap_fingerprint(),
                        )
                        .is_err(),
                    "{phase:?} stranger {operation:?}"
                );
            }
        }
        assert_eq!(checked, 10 * 2 * 4);
    }

    #[test]
    fn terminal_resume_allows_cleanup_construction_but_never_restore() {
        use agent_usage_monitor_core::update::{FailureKind, JournalPhase};
        for terminal in [
            JournalPhase::Healthy,
            JournalPhase::RolledBack,
            JournalPhase::Failed,
        ] {
            let mut journal = journal();
            if terminal == JournalPhase::Healthy {
                journal
                    .advance(JournalPhase::Installing, journal.updated_unix + 1)
                    .unwrap();
                journal
                    .advance(JournalPhase::Installed, journal.updated_unix + 1)
                    .unwrap();
                journal
                    .advance(JournalPhase::Healthy, journal.updated_unix + 1)
                    .unwrap();
            } else if terminal == JournalPhase::Failed {
                journal
                    .fail(FailureKind::Prepare, journal.updated_unix + 1)
                    .unwrap();
            } else {
                journal
                    .advance(JournalPhase::Installing, journal.updated_unix + 1)
                    .unwrap();
                journal
                    .advance(JournalPhase::Installed, journal.updated_unix + 1)
                    .unwrap();
                journal
                    .fail(FailureKind::Relaunch, journal.updated_unix + 1)
                    .unwrap();
                journal
                    .advance(JournalPhase::RolledBack, journal.updated_unix + 1)
                    .unwrap();
            }
            journal.validate().unwrap();
            let install = install();
            let mut old = helper("0.4.1");
            old.inode = 3;
            old.sha256 = [8; 32];
            let new = helper("0.4.2");
            let current = if terminal == JournalPhase::RolledBack {
                old.clone()
            } else {
                new.clone()
            };
            let context = RecoveryContext::reconstruct_for_transaction(
                &journal,
                4,
                9,
                install.clone(),
                current.clone(),
                old.to_persisted(),
                new.to_persisted(),
                swap_fingerprint(),
                current.version.clone(),
                FileIdentity {
                    device: 1,
                    inode: current.inode,
                },
            )
            .unwrap();
            assert_eq!(
                context.authorize_resume(&journal, 4, 9, &install, &current, swap_fingerprint()),
                Ok(())
            );
            assert_eq!(
                authorize_terminal(
                    &context,
                    &journal,
                    &install,
                    &current,
                    RecoveryOperation::Cleanup
                ),
                Ok(())
            );
            assert_eq!(
                authorize_terminal(
                    &context,
                    &journal,
                    &install,
                    &current,
                    RecoveryOperation::Restore
                ),
                Err(ContextError::OperationDenied)
            );
        }
    }

    fn authorize_terminal(
        context: &RecoveryContext,
        journal: &Journal,
        install: &MacInstallIdentity,
        helper: &VerifiedHelperIdentity,
        operation: RecoveryOperation,
    ) -> Result<(), ContextError> {
        context.authorize_operation(
            journal,
            4,
            9,
            install,
            helper,
            &helper.version,
            operation,
            swap_fingerprint(),
        )
    }

    #[test]
    fn healthy_cleanup_may_clear_backup_without_invalidating_transaction_binding() {
        use agent_usage_monitor_core::update::JournalPhase;
        let (mut journal, install, helper, context) = context();
        journal
            .advance(JournalPhase::Installing, journal.updated_unix + 1)
            .unwrap();
        journal
            .advance(JournalPhase::Installed, journal.updated_unix + 1)
            .unwrap();
        journal
            .advance(JournalPhase::Healthy, journal.updated_unix + 1)
            .unwrap();
        assert!(
            context
                .authorize_operation(
                    &journal,
                    4,
                    9,
                    &install,
                    &helper,
                    "0.4.2",
                    RecoveryOperation::Inspect,
                    swap_fingerprint()
                )
                .is_ok()
        );
        journal.backup = None;
        assert!(
            context
                .authorize_operation(
                    &journal,
                    4,
                    9,
                    &install,
                    &helper,
                    "0.4.2",
                    RecoveryOperation::Cleanup,
                    swap_fingerprint()
                )
                .is_ok()
        );
    }

    #[test]
    fn matching_helper_journal_install_and_transaction_resume() {
        let (journal, install, helper, context) = context();
        assert_eq!(
            context.authorize_resume(&journal, 4, 9, &install, &helper, swap_fingerprint(),),
            Ok(())
        );
    }

    #[test]
    fn mutable_journal_timestamp_does_not_change_transaction_binding() {
        let (mut journal, install, helper, context) = context();
        journal.updated_unix += 1;
        assert_eq!(
            context.authorize_resume(&journal, 4, 9, &install, &helper, swap_fingerprint(),),
            Ok(())
        );
    }

    #[test]
    fn engine_rollback_transition_keeps_the_same_transaction_binding() {
        use agent_usage_monitor_core::update::{FailureKind, JournalPhase};

        let mut journal = journal();
        // `journal()` already represents the legitimate WaitingForExit state.
        journal
            .advance(JournalPhase::Installing, journal.updated_unix)
            .unwrap();
        journal
            .advance(JournalPhase::Installed, journal.updated_unix)
            .unwrap();
        let install = install();
        let helper = helper("0.4.2");
        let context =
            RecoveryContext::reconstruct(&journal, 4, 9, install.clone(), helper.clone()).unwrap();

        journal
            .fail(FailureKind::Relaunch, journal.updated_unix + 1)
            .unwrap();
        assert_eq!(journal.phase, JournalPhase::RollingBack);
        assert_eq!(
            context.authorize_resume(&journal, 4, 9, &install, &helper, swap_fingerprint(),),
            Ok(())
        );
    }

    #[test]
    fn changed_transaction_identity_cannot_resume() {
        let (mut journal, install, helper, context) = context();
        journal.from_version = "0.4.0".into();
        assert_eq!(
            context.authorize_resume(&journal, 4, 9, &install, &helper, swap_fingerprint(),),
            Err(ContextError::InvalidJournal)
        );
    }

    #[test]
    fn replaced_transaction_directory_cannot_resume() {
        let (journal, install, helper, context) = context();
        assert_eq!(
            context.authorize_resume(&journal, 4, 10, &install, &helper, swap_fingerprint(),),
            Err(ContextError::TransactionReplaced)
        );
    }

    #[test]
    fn substituted_or_unrelated_helper_cannot_resume() {
        let (journal, install, mut helper, context) = context();
        helper.inode += 1;
        assert_eq!(
            context.authorize_resume(&journal, 4, 9, &install, &helper, swap_fingerprint(),),
            Err(ContextError::HelperMismatch)
        );
    }

    #[test]
    fn another_installation_cannot_reuse_the_recovery_context() {
        let (journal, _, helper, context) = context();
        let moved = MacInstallIdentity::new(
            "123e4567-e89b-42d3-a456-426614174000".into(),
            BUNDLE_ID.into(),
            "/Applications/Copied.app".into(),
            REQUIREMENT.into(),
            TEAM.into(),
        )
        .unwrap();
        assert_eq!(
            context.authorize_resume(&journal, 4, 9, &moved, &helper, swap_fingerprint(),),
            Err(ContextError::InstallationChanged)
        );
    }

    #[test]
    fn location_is_not_part_of_stable_helper_identity() {
        let (journal, install, helper, context) = context();
        assert_eq!(
            context.authorize_resume(&journal, 4, 9, &install, &helper, [9; 32]),
            Ok(())
        );
    }

    #[test]
    fn wrong_bundle_path_identity_and_architecture_are_rejected() {
        let journal = journal();
        let install = install();
        for mutate in 0..5 {
            let mut helper = helper("0.4.2");
            match mutate {
                0 => helper.sha256 = [0; 32],
                1 => helper.bundle_id = "org.example.unrelated".into(),
                2 => helper.architecture = "x86_64".into(),
                3 => helper.version = "0.4.3".into(),
                _ => helper.designated_requirement = "identifier \"forged\"".into(),
            }
            assert_eq!(
                RecoveryContext::reconstruct(&journal, 4, 9, install.clone(), helper),
                Err(ContextError::HelperMismatch)
            );
        }
    }
}
