//! Windows Installer channel operations (Inno layout, registry and Setup).
//! Kept behind `ChannelOps`; transaction ordering and recovery stay in Engine.

use agent_usage_monitor_core::update::{Fact, Journal, TxName};

use super::backup::{self, BackupError, Faults, Layout};
use super::engine::{ChannelOps, Engine, SetupRequest, SetupRunner, TxError};
use super::fsx::PinnedDir;
use super::registry::{RegError, Registry};

// Translate Windows registry failures at the adapter edge. The shared Engine
// sees a stable channel failure category, not Win32 error types.
impl From<RegError> for TxError {
    fn from(error: RegError) -> Self {
        TxError::Registry(error.to_string())
    }
}

pub struct InnoOps<'a> {
    pub layout: &'a Layout,
    pub registry: &'a mut dyn Registry,
    pub setup: &'a mut dyn SetupRunner,
}

impl InnoOps<'_> {
    fn name(journal: &Journal) -> Result<TxName, TxError> {
        Engine::names(journal)
    }
}

impl ChannelOps for InnoOps<'_> {
    fn app_present(&self) -> bool {
        PinnedDir::open(&self.layout.app_dir)
            .and_then(|dir| dir.exists(&self.layout.app_exe))
            .unwrap_or(false)
    }

    fn installed_version(&self) -> Result<Option<String>, TxError> {
        Ok(self
            .registry
            .read_value(&self.layout.uninstall_key, "DisplayVersion")?
            .and_then(|value| value.as_text()))
    }

    fn create_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
        let name = Self::name(journal)?;
        let snapshot = backup::create(self.layout, self.registry, &name, &journal.tx_id, faults)?;
        backup::verify(self.layout, &name, &snapshot)?;
        Ok(())
    }

    fn remove_backup(&self, journal: &Journal) {
        let Ok(name) = Self::name(journal) else {
            return;
        };
        if let Ok(parent) = PinnedDir::open(&self.layout.update_dir) {
            let _ = parent.remove_subdir(name.as_str());
        }
    }

    fn backup_loadable(&self, journal: &Journal) -> Result<bool, TxError> {
        let name = Self::name(journal)?;
        match backup::load(self.layout, &name, &journal.tx_id) {
            Ok(_) => Ok(true),
            Err(BackupError::Crashed) => Err(TxError::Crashed),
            Err(_) => Ok(false),
        }
    }

    fn restore_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
        let name = Self::name(journal)?;
        let snapshot = backup::load(self.layout, &name, &journal.tx_id)?;
        backup::restore(self.layout, self.registry, &name, &snapshot, faults)?;
        Ok(())
    }

    fn matches_backup(&self, journal: &Journal) -> Result<bool, TxError> {
        let name = Self::name(journal)?;
        let snapshot = backup::load(self.layout, &name, &journal.tx_id)?;
        Ok(backup::differences(self.layout, self.registry, &snapshot)?.is_empty())
    }

    fn installed_matches_old(&self, journal: &Journal) -> Fact {
        let snapshot = Self::name(journal)
            .ok()
            .and_then(|name| backup::load(self.layout, &name, &journal.tx_id).ok());
        match snapshot {
            Some(snapshot) => match backup::differences(self.layout, self.registry, &snapshot) {
                Ok(diffs) if diffs.is_empty() => Fact::Yes,
                Ok(_) => Fact::No,
                Err(_) => Fact::Unknown,
            },
            None => Fact::Unknown,
        }
    }

    fn run_install(
        &mut self,
        request: &SetupRequest,
        _faults: &mut Faults,
    ) -> Result<i32, TxError> {
        self.setup.run(request)
    }
}
