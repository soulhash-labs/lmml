//! Non-serving qualification transaction orchestration.
//!
//! This module coordinates authorization, snapshot, loader, secret, and CMIO
//! evidence without starting a process or probing hardware. It records the
//! state machine and makes rollback idempotent before a launch adapter exists.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    loader_closure_hash, validate_qualification_result_header, validate_qualification_snapshot,
    validate_qualification_transition, validate_secret_scan,
    verify_runtime_qualification_authorization, ApprovalTrustRoot, Hash256, LoaderLibraryEvidence,
    QualificationAuthorizationAnchor, QualificationReceiptAnchor, QualificationResultReceiptHeader,
    QualificationSecretScan, QualificationSnapshotIdentity, QualificationTransactionState,
    RuntimeQualificationAuthorization, SubstrateError,
};

/// Inputs validated before a qualification transaction can reserve resources.
pub struct QualificationTransactionInput {
    /// Signed authorization for this exact run.
    pub authorization: RuntimeQualificationAuthorization,
    /// Public trust root used to verify the authorization.
    pub trust_root: ApprovalTrustRoot,
    /// External anti-replay anchor.
    pub replay_anchor: QualificationAuthorizationAnchor,
    /// Snapshot identity revalidated before launch.
    pub snapshot: QualificationSnapshotIdentity,
    /// Complete declared loader closure.
    pub loader_closure: Vec<LoaderLibraryEvidence>,
    /// Secret scan performed before persistence.
    pub secret_scan: QualificationSecretScan,
    /// CMIO reservation already acquired for this transaction.
    pub reservation_id: String,
    /// Receipt files to quarantine if the transaction fails.
    pub receipt_paths: Vec<PathBuf>,
}

/// Auditable failure record emitted when a transaction rolls back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationFailureRecord {
    /// Transaction identity.
    pub transaction_id: String,
    /// State from which rollback occurred.
    pub prior_state: QualificationTransactionState,
    /// Failure reason.
    pub reason: String,
    /// Receipt paths moved to quarantine.
    pub quarantined_paths: Vec<PathBuf>,
}

/// Pure qualification transaction state bound to one reservation and authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationTransaction {
    /// Stable transaction identity.
    pub transaction_id: String,
    /// Authorization identity and sequence.
    pub authorization_id: String,
    /// Authorization sequence.
    pub authorization_sequence: u64,
    /// CMIO reservation identity.
    pub reservation_id: String,
    /// Snapshot identity used by the transaction.
    pub snapshot: QualificationSnapshotIdentity,
    /// Loader closure identity.
    pub loader_closure_hash: Hash256,
    /// Current state.
    pub state: QualificationTransactionState,
    /// Exactly-once failure record, when rolled back.
    pub failure: Option<QualificationFailureRecord>,
    /// Receipt files awaiting quarantine on failure.
    pub receipt_paths: Vec<PathBuf>,
}

impl QualificationTransaction {
    /// Validate all non-serving evidence and create the reserved transaction.
    pub fn reserve(
        transaction_id: impl Into<String>,
        input: QualificationTransactionInput,
    ) -> Result<Self, SubstrateError> {
        let transaction_id = transaction_id.into();
        if transaction_id.trim().is_empty() || input.reservation_id.trim().is_empty() {
            return Err(SubstrateError::InvalidApprovalContract(
                "qualification transaction identity is empty".into(),
            ));
        }
        verify_runtime_qualification_authorization(&input.authorization, &input.trust_root)?;
        crate::validate_qualification_replay(&input.authorization, &input.replay_anchor)?;
        validate_qualification_snapshot(&input.snapshot)?;
        let loader_hash = loader_closure_hash(&input.loader_closure)?;
        validate_secret_scan(&input.secret_scan)?;
        if input
            .receipt_paths
            .iter()
            .any(|path| path.as_os_str().is_empty())
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "qualification receipt path is empty".into(),
            ));
        }
        Ok(Self {
            transaction_id,
            authorization_id: input.authorization.authorization_id,
            authorization_sequence: input.authorization.sequence,
            reservation_id: input.reservation_id,
            snapshot: input.snapshot,
            loader_closure_hash: loader_hash,
            state: QualificationTransactionState::Reserved,
            failure: None,
            receipt_paths: input.receipt_paths,
        })
    }

    /// Advance the transaction without launching a process.
    pub fn advance(&mut self, next: QualificationTransactionState) -> Result<(), SubstrateError> {
        validate_qualification_transition(Some(self.state), next)?;
        self.state = next;
        Ok(())
    }

    /// Validate a result receipt header against the transaction authorization.
    pub fn validate_result_header(
        &self,
        header: &QualificationResultReceiptHeader,
        authorization: &RuntimeQualificationAuthorization,
        anchor: &QualificationReceiptAnchor,
    ) -> Result<(), SubstrateError> {
        if self.state != QualificationTransactionState::Verified
            && self.state != QualificationTransactionState::LeaseBound
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "result receipt is not permitted in the current transaction state".into(),
            ));
        }
        validate_qualification_result_header(header, authorization, anchor)
    }

    /// Roll back exactly once and quarantine all existing receipt files.
    pub fn rollback(
        &mut self,
        quarantine_root: impl AsRef<Path>,
        reason: impl Into<String>,
    ) -> Result<bool, SubstrateError> {
        if self.state == QualificationTransactionState::RolledBack {
            return Ok(false);
        }
        validate_qualification_transition(
            Some(self.state),
            QualificationTransactionState::RolledBack,
        )?;
        let quarantine_root = quarantine_root.as_ref().join(&self.transaction_id);
        fs::create_dir_all(&quarantine_root).map_err(|source| SubstrateError::Io {
            path: quarantine_root.clone(),
            source,
        })?;
        let mut quarantined_paths = Vec::new();
        for path in &self.receipt_paths {
            if !path.exists() {
                continue;
            }
            let file_name = path.file_name().ok_or_else(|| {
                SubstrateError::InvalidApprovalContract("receipt path has no filename".into())
            })?;
            let destination = quarantine_root.join(file_name);
            fs::rename(path, &destination).map_err(|source| SubstrateError::Io {
                path: path.clone(),
                source,
            })?;
            quarantined_paths.push(destination);
        }
        let prior_state = self.state;
        self.state = QualificationTransactionState::RolledBack;
        self.failure = Some(QualificationFailureRecord {
            transaction_id: self.transaction_id.clone(),
            prior_state,
            reason: reason.into(),
            quarantined_paths,
        });
        Ok(true)
    }
}

/// Recover a persisted transaction without treating it as launchable.
pub fn recover_qualification_transaction(
    transaction: &mut QualificationTransaction,
    quarantine_root: impl AsRef<Path>,
) -> Result<bool, SubstrateError> {
    if matches!(
        transaction.state,
        QualificationTransactionState::Reserved
            | QualificationTransactionState::AuthorizationBound
            | QualificationTransactionState::Launching
            | QualificationTransactionState::Verified
    ) {
        return transaction.rollback(
            quarantine_root,
            "recovered incomplete qualification transaction",
        );
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_is_exactly_once_and_quarantines_receipts() {
        let directory = tempfile::tempdir().expect("tempdir");
        let receipt = directory.path().join("result.json");
        fs::write(&receipt, b"partial").expect("receipt");
        let mut transaction = QualificationTransaction {
            transaction_id: "tx-1".into(),
            authorization_id: "auth-1".into(),
            authorization_sequence: 1,
            reservation_id: "reservation-1".into(),
            snapshot: QualificationSnapshotIdentity {
                schema_version: crate::SCHEMA_VERSION,
                snapshot_id: "snapshot-1".into(),
                source_hashes: vec![Hash256("a".repeat(64))],
                published_hash: Hash256("b".repeat(64)),
                launch_hash: Hash256("b".repeat(64)),
            },
            loader_closure_hash: Hash256("c".repeat(64)),
            state: QualificationTransactionState::Launching,
            failure: None,
            receipt_paths: vec![receipt.clone()],
        };
        assert!(transaction
            .rollback(directory.path().join("quarantine"), "launch failed")
            .expect("rollback"));
        assert!(!transaction
            .rollback(directory.path().join("quarantine"), "replay")
            .expect("replay"));
        assert_eq!(
            transaction
                .failure
                .as_ref()
                .expect("failure")
                .quarantined_paths
                .len(),
            1
        );
        assert!(!receipt.exists());
    }

    #[test]
    fn recovery_rolls_back_incomplete_state_without_launching() {
        let directory = tempfile::tempdir().expect("tempdir");
        let mut transaction = QualificationTransaction {
            transaction_id: "tx-2".into(),
            authorization_id: "auth-1".into(),
            authorization_sequence: 1,
            reservation_id: "reservation-1".into(),
            snapshot: QualificationSnapshotIdentity {
                schema_version: crate::SCHEMA_VERSION,
                snapshot_id: "snapshot-1".into(),
                source_hashes: vec![Hash256("a".repeat(64))],
                published_hash: Hash256("b".repeat(64)),
                launch_hash: Hash256("b".repeat(64)),
            },
            loader_closure_hash: Hash256("c".repeat(64)),
            state: QualificationTransactionState::Verified,
            failure: None,
            receipt_paths: Vec::new(),
        };
        assert!(
            recover_qualification_transaction(&mut transaction, directory.path()).expect("recover")
        );
        assert_eq!(transaction.state, QualificationTransactionState::RolledBack);
    }
}
