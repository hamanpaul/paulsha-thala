//! 將舊 Thala 退役接入 Cortex 交接。
use super::retire::{RetireStepKind, RetireStepRecord};
use super::retire_exec::{
    retire_before_irreversible, retire_irreversible, retire_restore, step_name, RetireHostPort,
    RetireJournalPort,
};
use super::{InstallerError, LegacyAdapterPort};
use std::cell::RefCell;
use thala_domain::replacement_fence::LegacyScanRecord;

pub(crate) struct RetiringLegacy<L, P, J> {
    pub inner: L,
    pub port: RefCell<P>,
    pub journal: RefCell<J>,
    pub plan: Vec<RetireStepRecord>,
    pub fixed_volumes: Vec<String>,
    pub seed: String,
    pub sample_count: usize,
}
impl<L: LegacyAdapterPort, P: RetireHostPort, J: RetireJournalPort> LegacyAdapterPort
    for RetiringLegacy<L, P, J>
{
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        self.inner.disable_entrypoints()
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        self.inner.probe_surfaces()
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        self.inner.stop_and_disable()?;
        retire_before_irreversible(
            &mut *self.port.borrow_mut(),
            &mut *self.journal.borrow_mut(),
            &self.plan,
            &self.seed,
            self.sample_count,
        )
        .map_err(InstallerError::Adapter)
    }
    fn shutdown_acknowledged(&self, timeout: u64) -> Result<bool, InstallerError> {
        self.inner.shutdown_acknowledged(timeout)
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        self.inner.authority_scan()
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        self.inner.writers_can_restart()
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        self.inner.remove_all()?;
        retire_irreversible(
            &mut *self.port.borrow_mut(),
            &mut *self.journal.borrow_mut(),
            &self.plan,
            &self.fixed_volumes,
            true,
        )
        .map(|_| ())
        .map_err(InstallerError::Adapter)
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        if !self.inner.verify_absent()? {
            return Ok(false);
        }
        let journal = self.journal.borrow();
        for step in [
            RetireStepKind::RemoveContainer,
            RetireStepKind::RemoveVolumes,
        ] {
            if !journal
                .completed(step_name(step))
                .map_err(InstallerError::Adapter)?
            {
                return Ok(false);
            }
        }
        let existing = self
            .port
            .borrow_mut()
            .existing_volumes()
            .map_err(InstallerError::Adapter)?;
        Ok(!existing.iter().any(|v| self.fixed_volumes.contains(v)))
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
        let mut journal = self.journal.borrow_mut();
        let mut started = false;
        for step in &self.plan {
            started |= journal
                .intent(step_name(step.kind))
                .map_err(InstallerError::Adapter)?;
        }
        if started {
            retire_restore(&mut *self.port.borrow_mut(), &mut *journal, &self.plan)
                .map_err(InstallerError::Adapter)?;
        }
        self.inner.reenable_entrypoints()
    }
    fn restart_period_secs(&self) -> u64 {
        self.inner.restart_period_secs()
    }
}
