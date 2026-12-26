//! In-memory [`EffectJournal`] backend for deterministic tests and ephemeral runs.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use harness_protocol::{EffectId, ProtocolError};

use crate::{EffectJournal, EffectRecord, EffectState, PrepareDecision, PrepareParams};

/// In-memory [`EffectJournal`] implementation for deterministic unit tests.
#[derive(Debug, Default, Clone)]
pub struct InMemoryEffectJournal {
    records: Arc<Mutex<BTreeMap<String, EffectRecord>>>,
}

impl InMemoryEffectJournal {
    /// Creates an empty in-memory effect journal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl EffectJournal for InMemoryEffectJournal {
    fn prepare_or_lookup(&self, req: &PrepareParams<'_>) -> Result<PrepareDecision, ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = map.get_mut(req.idempotency_key) {
            return Ok(existing.evaluate_existing(req.owner, req.lease_ms, req.now_ms));
        }
        let rec = EffectRecord::new_prepared(req);
        map.insert(req.idempotency_key.to_owned(), rec.clone());
        Ok(PrepareDecision::Proceed(rec))
    }

    fn mark_dispatched(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let rec = map
            .values_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| ProtocolError::Storage {
                message: format!("effect `{id}` not found"),
            })?;
        rec.state = EffectState::Dispatched;
        rec.updated_at_ms = now_ms;
        Ok(())
    }

    fn mark_completed(
        &self,
        id: &EffectId,
        bounded_result: String,
        artifact_path: Option<PathBuf>,
        now_ms: i64,
    ) -> Result<(), ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let rec = map
            .values_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| ProtocolError::Storage {
                message: format!("effect `{id}` not found"),
            })?;
        rec.state = EffectState::Completed;
        rec.bounded_result = Some(bounded_result);
        rec.artifact_path = artifact_path;
        rec.updated_at_ms = now_ms;
        Ok(())
    }

    fn mark_failed(
        &self,
        id: &EffectId,
        bounded_summary: String,
        now_ms: i64,
    ) -> Result<(), ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let rec = map
            .values_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| ProtocolError::Storage {
                message: format!("effect `{id}` not found"),
            })?;
        rec.state = EffectState::Failed;
        rec.bounded_result = Some(bounded_summary);
        rec.updated_at_ms = now_ms;
        Ok(())
    }

    fn mark_unknown(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let rec = map
            .values_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| ProtocolError::Storage {
                message: format!("effect `{id}` not found"),
            })?;
        rec.state = EffectState::Unknown;
        rec.updated_at_ms = now_ms;
        Ok(())
    }

    fn recover_dispatched_as_unknown(&self, now_ms: i64) -> Result<usize, ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let mut count = 0usize;
        for rec in map.values_mut() {
            if rec.state == EffectState::Dispatched {
                rec.state = EffectState::Unknown;
                rec.updated_at_ms = now_ms;
                count += 1;
            }
        }
        Ok(count)
    }

    fn get_by_key(&self, idempotency_key: &str) -> Result<Option<EffectRecord>, ProtocolError> {
        let map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(map.get(idempotency_key).cloned())
    }
}
