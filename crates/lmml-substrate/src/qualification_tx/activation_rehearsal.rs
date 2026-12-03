//! Durable activation rehearsal. This module cannot issue a lease or open a gateway.
//! The existing journal owns locking, anchored writes, and crash reconciliation.

use super::*;

use crate::{validate_qualification_activation_binding, QualificationActivationBinding};

/// Rehearsal stages; deliberately distinct from production transaction states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationRehearsalStage {
    Intent,
    GatewayPrepared,
    LeaseBound,
    Committed,
    Blocked,
}

/// Journal-backed, non-serving activation ordering fixture.
/// Opening an existing operation always records a blocked recovery outcome.
pub struct ActivationRehearsal {
    journal: QualificationJournalStore,
    binding: QualificationActivationBinding,
    payload_hash: Hash256,
    operation_id: String,
    stage: Option<ActivationRehearsalStage>,
    revocation_epoch: u64,
}

impl ActivationRehearsal {
    /// Open an exclusively owned rehearsal journal with an exact binding.
    pub fn open(
        journal_path: &Path,
        anchor_path: &Path,
        operation_id: &str,
        binding: QualificationActivationBinding,
        revocation_epoch: u64,
    ) -> Result<Self, SubstrateError> {
        validate_qualification_activation_binding(&binding)?;
        if operation_id != binding.operation_id {
            return Err(error("operation identity mismatch"));
        }
        let payload_hash =
            crate::sha256_data(&serde_json::to_vec(&binding).map_err(|e| error(&e.to_string()))?);
        let journal = QualificationJournalStore::open(
            journal_path,
            anchor_path,
            binding.authorization_sequence,
            revocation_epoch,
        )?;
        if journal
            .entries()
            .iter()
            .any(|entry| entry.operation_id != operation_id || entry.payload_hash != payload_hash)
        {
            return Err(error(
                "activation journal belongs to another binding or operation",
            ));
        }
        let recovering = !journal.entries().is_empty();
        let mut result = Self {
            journal,
            binding,
            payload_hash,
            operation_id: operation_id.into(),
            stage: None,
            revocation_epoch,
        };
        if recovering {
            result.record(ActivationRehearsalStage::Blocked)?;
        }
        Ok(result)
    }

    /// Persist one ordered transition. No external process or gateway is touched.
    pub fn advance(
        &mut self,
        next: ActivationRehearsalStage,
        observed: &QualificationActivationBinding,
    ) -> Result<(), SubstrateError> {
        if observed != &self.binding {
            self.record(ActivationRehearsalStage::Blocked)?;
            return Err(error("activation participant identity mismatch"));
        }
        if self.stage == Some(next) {
            return Ok(());
        }
        let valid = matches!(
            (self.stage, next),
            (None, ActivationRehearsalStage::Intent)
                | (
                    Some(ActivationRehearsalStage::Intent),
                    ActivationRehearsalStage::GatewayPrepared
                )
                | (
                    Some(ActivationRehearsalStage::GatewayPrepared),
                    ActivationRehearsalStage::LeaseBound
                )
                | (
                    Some(ActivationRehearsalStage::LeaseBound),
                    ActivationRehearsalStage::Committed
                )
        );
        if !valid {
            return Err(error("invalid activation rehearsal transition"));
        }
        self.record(next)
    }

    /// Current durable rehearsal outcome. It never authorizes runtime routing.
    pub fn stage(&self) -> Option<ActivationRehearsalStage> {
        self.stage
    }

    fn record(&mut self, stage: ActivationRehearsalStage) -> Result<(), SubstrateError> {
        let result = serde_json::to_string(&stage).map_err(|e| error(&e.to_string()))?;
        let key = format!("{}:{result}", self.operation_id);
        self.journal
            .start(&self.operation_id, &key, self.payload_hash.clone())?;
        self.journal.complete(
            &self.operation_id,
            &key,
            self.payload_hash.clone(),
            &result,
            self.binding.authorization_sequence,
            self.revocation_epoch,
        )?;
        self.stage = Some(stage);
        Ok(())
    }
}

fn error(message: &str) -> SubstrateError {
    SubstrateError::InvalidApprovalContract(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding() -> QualificationActivationBinding {
        QualificationActivationBinding {
            operation_id: "op".into(),
            package_hash: crate::sha256_data(b"fixture"),
            gateway_id: "gateway".into(),
            lease_id: "lease".into(),
            reservation_id: "reservation".into(),
            authorization_id: "authorization".into(),
            authorization_sequence: 1,
            epoch: 1,
        }
    }

    const STAGES: [ActivationRehearsalStage; 4] = [
        ActivationRehearsalStage::Intent,
        ActivationRehearsalStage::GatewayPrepared,
        ActivationRehearsalStage::LeaseBound,
        ActivationRehearsalStage::Committed,
    ];

    #[test]
    fn every_restart_is_blocked_including_completed_rehearsal() {
        for count in 1..=4 {
            let dir = tempfile::tempdir().expect("dir");
            let journal = dir.path().join("journal");
            let anchor = dir.path().join("anchor");
            let mut rehearsal =
                ActivationRehearsal::open(&journal, &anchor, "op", binding(), 1).expect("open");
            for stage in &STAGES[..count] {
                rehearsal.advance(*stage, &binding()).expect("advance");
            }
            drop(rehearsal);
            let mut recovered =
                ActivationRehearsal::open(&journal, &anchor, "op", binding(), 1).expect("recover");
            assert_eq!(recovered.stage(), Some(ActivationRehearsalStage::Blocked));
            assert!(recovered
                .advance(ActivationRehearsalStage::Committed, &binding())
                .is_err());
        }
    }

    #[test]
    fn interrupted_intent_and_concurrent_owner_fail_closed() {
        let dir = tempfile::tempdir().expect("dir");
        let journal = dir.path().join("journal");
        let anchor = dir.path().join("anchor");
        for stage in STAGES {
            let mut rehearsal =
                ActivationRehearsal::open(&journal, &anchor, "op", binding(), 1).expect("open");
            assert!(ActivationRehearsal::open(&journal, &anchor, "op", binding(), 1).is_err());
            let key = format!("op:{}", serde_json::to_string(&stage).expect("stage"));
            rehearsal
                .journal
                .start("op", &key, rehearsal.payload_hash.clone())
                .expect("intent");
            drop(rehearsal);
            let recovered =
                ActivationRehearsal::open(&journal, &anchor, "op", binding(), 1).expect("recover");
            assert_eq!(recovered.stage(), Some(ActivationRehearsalStage::Blocked));
        }
    }

    #[test]
    fn ordering_and_identity_mismatch_are_rejected() {
        let dir = tempfile::tempdir().expect("dir");
        let mut rehearsal = ActivationRehearsal::open(
            &dir.path().join("journal"),
            &dir.path().join("anchor"),
            "op",
            binding(),
            1,
        )
        .expect("open");
        assert!(rehearsal
            .advance(ActivationRehearsalStage::Committed, &binding())
            .is_err());
        rehearsal
            .advance(ActivationRehearsalStage::Intent, &binding())
            .expect("intent");
        let mut wrong = binding();
        wrong.lease_id = "other".into();
        assert!(rehearsal
            .advance(ActivationRehearsalStage::GatewayPrepared, &wrong)
            .is_err());
        assert_eq!(rehearsal.stage(), Some(ActivationRehearsalStage::Blocked));
    }
}
