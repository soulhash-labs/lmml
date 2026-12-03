//! Non-serving qualification transaction orchestration.
//!
//! This module coordinates authorization, snapshot, loader, secret, and CMIO
//! evidence without starting a process or probing hardware. It records the
//! state machine and makes rollback idempotent before a launch adapter exists.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

use crate::{
    loader_closure_hash, validate_approval_trust_root, validate_qualification_activation_time,
    validate_qualification_result_header, validate_qualification_snapshot,
    validate_qualification_transition, validate_secret_scan,
    verify_runtime_qualification_authorization, ApprovalTrustRoot, Hash256, LoaderLibraryEvidence,
    QualificationAuthorizationAnchor, QualificationPolicyReference, QualificationReceiptAnchor,
    QualificationResultReceiptHeader, QualificationSecretScan, QualificationSnapshotIdentity,
    QualificationTransactionState, QualificationTrustedTimePolicy,
    RuntimeQualificationAuthorization, SubstrateError,
};

const JOURNAL_SCHEMA_VERSION: u32 = 1;

/// Durable operation phase in the cross-store qualification journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualificationOperationPhase {
    Started,
    Completed,
}

/// One hash-chained operation record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationOperationRecord {
    /// Journal schema version.
    pub schema_version: u32,
    /// Monotonic journal generation.
    pub generation: u64,
    /// Unique operation identity.
    pub operation_id: String,
    /// Retry-safe idempotency key.
    pub idempotency_key: String,
    /// Hash of the operation payload.
    pub payload_hash: Hash256,
    /// Started or completed phase.
    pub phase: QualificationOperationPhase,
    /// Stable result, present before completion is acknowledged.
    pub result: Option<String>,
    /// Previous record hash.
    pub previous_hash: Hash256,
    /// Record hash.
    pub record_hash: Hash256,
}

/// External anti-rollback anchor for the operation journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationJournalAnchor {
    /// Anchor schema version.
    pub schema_version: u32,
    /// Highest journal generation accepted.
    pub generation: u64,
    /// Hash of the complete journal state.
    pub state_hash: Hash256,
    /// Authorization sequence covered by the journal.
    pub authorization_sequence: u64,
    /// Revocation epoch covered by the journal.
    pub revocation_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct QualificationJournalDocument {
    schema_version: u32,
    entries: Vec<QualificationOperationRecord>,
    state_hash: Hash256,
}

/// Durable hash-chained journal for cross-store operation intent and results.
pub struct QualificationJournalStore {
    path: PathBuf,
    anchor_path: PathBuf,
    document: QualificationJournalDocument,
    anchor: QualificationJournalAnchor,
}

impl QualificationJournalStore {
    /// Open and validate a journal and its external anti-rollback anchor.
    pub fn open(
        path: impl Into<PathBuf>,
        anchor_path: impl Into<PathBuf>,
        authorization_sequence: u64,
        revocation_epoch: u64,
    ) -> Result<Self, SubstrateError> {
        let path = path.into();
        let anchor_path = anchor_path.into();
        let document = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                QualificationJournalDocument {
                    schema_version: JOURNAL_SCHEMA_VERSION,
                    entries: Vec::new(),
                    state_hash: journal_state_hash(&[])?,
                }
            }
            Err(source) => return Err(SubstrateError::Io { path, source }),
        };
        validate_journal(&document)?;
        let anchor = match fs::read(&anchor_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                QualificationJournalAnchor {
                    schema_version: JOURNAL_SCHEMA_VERSION,
                    generation: 0,
                    state_hash: journal_state_hash(&[])?,
                    authorization_sequence,
                    revocation_epoch,
                }
            }
            Err(source) => {
                return Err(SubstrateError::Io {
                    path: anchor_path,
                    source,
                })
            }
        };
        if anchor.schema_version != JOURNAL_SCHEMA_VERSION
            || anchor.generation != document.entries.len() as u64
            || anchor.state_hash != document.state_hash
            || anchor.authorization_sequence > authorization_sequence
            || anchor.revocation_epoch > revocation_epoch
        {
            return Err(SubstrateError::ApprovalRollback(
                "qualification journal anchor is stale or inconsistent".into(),
            ));
        }
        Ok(Self {
            path,
            anchor_path,
            document,
            anchor,
        })
    }

    /// Append an operation intent, returning the prior result for a replay.
    pub fn start(
        &mut self,
        operation_id: &str,
        idempotency_key: &str,
        payload_hash: Hash256,
    ) -> Result<Option<String>, SubstrateError> {
        if let Some(existing) = self
            .document
            .entries
            .iter()
            .rfind(|entry| entry.idempotency_key == idempotency_key)
        {
            if existing.payload_hash != payload_hash {
                return Err(SubstrateError::ApprovalRollback(
                    "operation idempotency key was reused with different payload".into(),
                ));
            }
            return Ok(existing.result.clone());
        }
        let entry = self.new_entry(
            operation_id,
            idempotency_key,
            payload_hash,
            QualificationOperationPhase::Started,
            None,
        )?;
        self.append(entry, 0, 0)?;
        Ok(None)
    }

    /// Append a durable operation result before the caller acknowledges completion.
    pub fn complete(
        &mut self,
        operation_id: &str,
        idempotency_key: &str,
        payload_hash: Hash256,
        result: &str,
        authorization_sequence: u64,
        revocation_epoch: u64,
    ) -> Result<String, SubstrateError> {
        if let Some(existing) = self
            .document
            .entries
            .iter()
            .rfind(|entry| entry.idempotency_key == idempotency_key)
        {
            if existing.payload_hash != payload_hash {
                return Err(SubstrateError::ApprovalRollback(
                    "operation completion payload does not match intent".into(),
                ));
            }
            if let Some(existing_result) = &existing.result {
                return Ok(existing_result.clone());
            }
        } else {
            return Err(SubstrateError::InvalidApprovalContract(
                "operation result has no durable intent".into(),
            ));
        }
        let entry = self.new_entry(
            operation_id,
            idempotency_key,
            payload_hash,
            QualificationOperationPhase::Completed,
            Some(result.to_string()),
        )?;
        self.append(entry, authorization_sequence, revocation_epoch)?;
        Ok(result.to_string())
    }

    /// Return the last durable result for an idempotency key.
    pub fn result(&self, idempotency_key: &str) -> Option<&str> {
        self.document
            .entries
            .iter()
            .rfind(|entry| entry.idempotency_key == idempotency_key)
            .and_then(|entry| entry.result.as_deref())
    }

    /// Return the validated journal entries for inspection and recovery diagnostics.
    pub fn entries(&self) -> &[QualificationOperationRecord] {
        &self.document.entries
    }

    /// Return the external anti-rollback anchor currently bound to the journal.
    pub fn anchor(&self) -> &QualificationJournalAnchor {
        &self.anchor
    }

    fn new_entry(
        &self,
        operation_id: &str,
        idempotency_key: &str,
        payload_hash: Hash256,
        phase: QualificationOperationPhase,
        result: Option<String>,
    ) -> Result<QualificationOperationRecord, SubstrateError> {
        if operation_id.trim().is_empty() || idempotency_key.trim().is_empty() {
            return Err(SubstrateError::InvalidApprovalContract(
                "journal operation identity is empty".into(),
            ));
        }
        let generation = self.document.entries.len() as u64 + 1;
        let previous_hash = self
            .document
            .entries
            .last()
            .map_or_else(zero_hash, |entry| entry.record_hash.clone());
        let mut entry = QualificationOperationRecord {
            schema_version: JOURNAL_SCHEMA_VERSION,
            generation,
            operation_id: operation_id.into(),
            idempotency_key: idempotency_key.into(),
            payload_hash,
            phase,
            result,
            previous_hash,
            record_hash: zero_hash(),
        };
        entry.record_hash = record_hash(&entry)?;
        Ok(entry)
    }

    fn append(
        &mut self,
        entry: QualificationOperationRecord,
        authorization_sequence: u64,
        revocation_epoch: u64,
    ) -> Result<(), SubstrateError> {
        self.document.entries.push(entry);
        self.document.state_hash = journal_state_hash(&self.document.entries)?;
        self.persist(authorization_sequence, revocation_epoch)
    }

    fn persist(
        &mut self,
        authorization_sequence: u64,
        revocation_epoch: u64,
    ) -> Result<(), SubstrateError> {
        let parent = self.path.parent().ok_or_else(|| {
            SubstrateError::InvalidApprovalContract("journal path has no parent".into())
        })?;
        fs::create_dir_all(parent).map_err(|source| SubstrateError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        let payload = serde_json::to_vec_pretty(&self.document)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
        let temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|source| SubstrateError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        let temporary_path = temporary.path().to_path_buf();
        let mut file = temporary.as_file();
        file.write_all(&payload)
            .map_err(|source| SubstrateError::Io {
                path: temporary_path.clone(),
                source,
            })?;
        file.sync_all().map_err(|source| SubstrateError::Io {
            path: temporary_path.clone(),
            source,
        })?;
        temporary
            .persist(&self.path)
            .map_err(|error| SubstrateError::Io {
                path: self.path.clone(),
                source: error.error,
            })?;
        sync_directory(parent)?;
        self.anchor = QualificationJournalAnchor {
            schema_version: JOURNAL_SCHEMA_VERSION,
            generation: self.document.entries.len() as u64,
            state_hash: self.document.state_hash.clone(),
            authorization_sequence: authorization_sequence.max(self.anchor.authorization_sequence),
            revocation_epoch: revocation_epoch.max(self.anchor.revocation_epoch),
        };
        let anchor_payload = serde_json::to_vec_pretty(&self.anchor)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
        let anchor_tmp =
            tempfile::NamedTempFile::new_in(parent).map_err(|source| SubstrateError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        anchor_tmp
            .as_file()
            .write_all(&anchor_payload)
            .map_err(|source| SubstrateError::Io {
                path: anchor_tmp.path().to_path_buf(),
                source,
            })?;
        anchor_tmp
            .as_file()
            .sync_all()
            .map_err(|source| SubstrateError::Io {
                path: anchor_tmp.path().to_path_buf(),
                source,
            })?;
        anchor_tmp
            .persist(&self.anchor_path)
            .map_err(|error| SubstrateError::Io {
                path: self.anchor_path.clone(),
                source: error.error,
            })?;
        sync_directory(parent)
    }
}

/// Persisted transaction document guarded by a compare-and-swap generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct QualificationTransactionDocument {
    schema_version: u32,
    generation: u64,
    transaction: QualificationTransaction,
    transaction_hash: Hash256,
}

/// Persist a transaction atomically and reject stale writers.
pub fn persist_qualification_transaction(
    path: impl AsRef<Path>,
    transaction: &QualificationTransaction,
    expected_generation: u64,
) -> Result<u64, SubstrateError> {
    let path = path.as_ref();
    let current = load_qualification_transaction(path)?;
    let current_generation = current.as_ref().map_or(0, |(generation, _)| *generation);
    if current_generation != expected_generation {
        return Err(SubstrateError::ApprovalRollback(format!(
            "qualification transaction generation conflict: expected {expected_generation}, current {current_generation}"
        )));
    }
    let generation = expected_generation + 1;
    let transaction_hash = crate::sha256_data(
        &serde_json::to_vec(transaction)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
    );
    let document = QualificationTransactionDocument {
        schema_version: JOURNAL_SCHEMA_VERSION,
        generation,
        transaction: transaction.clone(),
        transaction_hash,
    };
    let parent = path.parent().ok_or_else(|| {
        SubstrateError::InvalidApprovalContract("transaction path has no parent".into())
    })?;
    fs::create_dir_all(parent).map_err(|source| SubstrateError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let payload = serde_json::to_vec_pretty(&document)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    let temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|source| SubstrateError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    temporary
        .as_file()
        .write_all(&payload)
        .map_err(|source| SubstrateError::Io {
            path: temporary.path().to_path_buf(),
            source,
        })?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|source| SubstrateError::Io {
            path: temporary.path().to_path_buf(),
            source,
        })?;
    temporary
        .persist(path)
        .map_err(|error| SubstrateError::Io {
            path: path.to_path_buf(),
            source: error.error,
        })?;
    sync_directory(parent)?;
    Ok(generation)
}

/// Load and validate a transaction document for restart recovery.
pub fn load_qualification_transaction(
    path: impl AsRef<Path>,
) -> Result<Option<(u64, QualificationTransaction)>, SubstrateError> {
    let path = path.as_ref();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(SubstrateError::Io {
                path: path.to_path_buf(),
                source,
            })
        }
    };
    let document: QualificationTransactionDocument = serde_json::from_slice(&bytes)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    let expected_hash = crate::sha256_data(
        &serde_json::to_vec(&document.transaction)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
    );
    if document.schema_version != JOURNAL_SCHEMA_VERSION
        || document.generation == 0
        || expected_hash != document.transaction_hash
    {
        return Err(SubstrateError::ApprovalRollback(
            "qualification transaction document is corrupt".into(),
        ));
    }
    Ok(Some((document.generation, document.transaction)))
}

/// Execute the complete simulated lifecycle and persist each transition.
pub fn execute_simulated_qualification(
    transaction_id: impl Into<String>,
    input: QualificationTransactionInput,
    journal: &mut QualificationJournalStore,
    transaction_path: impl AsRef<Path>,
    revocation_epoch: u64,
) -> Result<QualificationTransaction, SubstrateError> {
    let transaction_id = transaction_id.into();
    let authorization_sequence = input.authorization.sequence;
    let mut transaction = QualificationTransaction::reserve(transaction_id.clone(), input)?;
    let mut generation = 0;
    let reserve_operation = format!("{transaction_id}-reserve");
    let reserve_payload = crate::sha256_data(reserve_operation.as_bytes());
    journal.start(
        &reserve_operation,
        &reserve_operation,
        reserve_payload.clone(),
    )?;
    journal.complete(
        &reserve_operation,
        &reserve_operation,
        reserve_payload,
        "reserved",
        authorization_sequence,
        revocation_epoch,
    )?;
    generation =
        persist_qualification_transaction(transaction_path.as_ref(), &transaction, generation)?;
    for next in [
        QualificationTransactionState::AuthorizationBound,
        QualificationTransactionState::LaunchPending,
        QualificationTransactionState::SimulationVerified,
        QualificationTransactionState::SimulationLeaseBound,
    ] {
        let operation_id = format!(
            "{transaction_id}-{}",
            serde_json::to_string(&next).unwrap_or_default()
        );
        let idempotency_key = operation_id.clone();
        let payload_hash = crate::sha256_data(operation_id.as_bytes());
        journal.start(&operation_id, &idempotency_key, payload_hash.clone())?;
        transaction.advance(next)?;
        journal.complete(
            &operation_id,
            &idempotency_key,
            payload_hash,
            "applied",
            authorization_sequence,
            revocation_epoch,
        )?;
        generation =
            persist_qualification_transaction(transaction_path.as_ref(), &transaction, generation)?;
    }
    Ok(transaction)
}

fn validate_journal(document: &QualificationJournalDocument) -> Result<(), SubstrateError> {
    if document.schema_version != JOURNAL_SCHEMA_VERSION
        || document.state_hash != journal_state_hash(&document.entries)?
    {
        return Err(SubstrateError::ApprovalRollback(
            "qualification journal state hash is invalid".into(),
        ));
    }
    let mut previous = zero_hash();
    for (index, entry) in document.entries.iter().enumerate() {
        if entry.schema_version != JOURNAL_SCHEMA_VERSION
            || entry.generation != index as u64 + 1
            || entry.previous_hash != previous
            || record_hash(entry)? != entry.record_hash
        {
            return Err(SubstrateError::ApprovalRollback(
                "qualification journal hash chain is invalid".into(),
            ));
        }
        previous = entry.record_hash.clone();
    }
    Ok(())
}

fn record_hash(entry: &QualificationOperationRecord) -> Result<Hash256, SubstrateError> {
    let mut value = entry.clone();
    value.record_hash = zero_hash();
    let bytes = serde_json::to_vec(&value)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    Ok(crate::sha256_data(&bytes))
}

fn journal_state_hash(entries: &[QualificationOperationRecord]) -> Result<Hash256, SubstrateError> {
    let bytes = serde_json::to_vec(entries)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    Ok(crate::sha256_data(&bytes))
}

fn zero_hash() -> Hash256 {
    Hash256("0".repeat(64))
}

fn sync_directory(path: &Path) -> Result<(), SubstrateError> {
    let directory =
        OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|source| SubstrateError::Io {
                path: path.to_path_buf(),
                source,
            })?;
    directory.sync_all().map_err(|source| SubstrateError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Inputs validated before a qualification transaction can reserve resources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Explicit operator authorization to cross from preflight into serving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationOperatorActivation {
    /// Unique activation record identity.
    pub activation_id: String,
    /// Human or service identity that approved the run.
    pub operator_id: String,
    /// RFC3339 activation timestamp.
    pub activated_at: String,
    /// Trusted time source used to generate the timestamp.
    pub time_source: String,
    /// Package hash approved by the operator.
    pub package_hash: Hash256,
    /// Authorization identity approved by the operator.
    pub authorization_id: String,
    /// Authorization sequence approved by the operator.
    pub authorization_sequence: u64,
    /// Monotonic operator activation sequence.
    pub activation_sequence: u64,
    /// Trust-root key used to sign the activation.
    pub signing_key_id: String,
    /// Scope authorized for the activation signer.
    pub signing_scope: String,
    /// Fingerprint of the public key used to sign the activation.
    pub public_key_fingerprint: Hash256,
    /// Trust-root epoch accepted for the activation.
    pub trust_root_epoch: u64,
    /// Revocation state accepted for the activation.
    pub revocation_state_hash: Hash256,
    /// Signing algorithm used by the protected operator workflow.
    pub signing_algorithm: String,
    /// Detached activation signature.
    pub signature_hex: String,
}

/// Complete static qualification package assembled before launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationPackage {
    /// Package schema version.
    pub schema_version: u32,
    /// Stable package identity.
    pub package_id: String,
    /// Hash of the canonical package payload excluding this field.
    pub package_hash: Hash256,
    /// Trust-root identity used by the authorization.
    pub trust_root_id: String,
    /// Fingerprint computed from the loaded public trust root.
    pub trust_root_fingerprint: Hash256,
    /// Independent public root authorized for operator activation.
    pub operator_trust_root: ApprovalTrustRoot,
    /// CMIO signer root, present when the package carries a CMIO binding.
    pub cmio_trust_root: Option<ApprovalTrustRoot>,
    /// CMIO policy identity included in the package hash.
    pub cmio_policy: QualificationPolicyReference,
    /// Trusted-time policy included in the package hash.
    pub trusted_time_policy: QualificationTrustedTimePolicy,
    /// External authorization-anchor hash.
    pub authorization_anchor_hash: Hash256,
    /// External revocation-anchor hash.
    pub revocation_anchor_hash: Hash256,
    /// External activation-anchor hash.
    pub activation_anchor_hash: Hash256,
    /// All authorization, snapshot, loader, secret, and CMIO inputs.
    pub input: QualificationTransactionInput,
    /// Optional explicit activation. Preflight can inspect an assembled package
    /// without it; serving admission requires it.
    pub activation: Option<QualificationOperatorActivation>,
}

/// Durable anti-replay state for operator activations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationActivationAnchor {
    /// Contract schema version.
    pub schema_version: u32,
    /// Highest activation sequence accepted by this store.
    pub highest_sequence: u64,
    /// Package bound to the highest accepted activation.
    pub package_hash: Hash256,
    /// Authorization sequence bound to the activation.
    pub authorization_sequence: u64,
    /// Trust-root epoch bound to the activation.
    pub trust_root_epoch: u64,
    /// Revocation state bound to the activation.
    pub revocation_state_hash: Hash256,
    /// Operator root that owns this sequencing anchor.
    pub signer_key_id: String,
    /// Fingerprint of the anchor signer root.
    pub signer_fingerprint: Hash256,
    /// Scope authorized for anchor sequencing.
    pub signer_scope: String,
    /// Hash of the anchor payload excluding this field.
    pub state_hash: Hash256,
}

/// Signed, one-time initialization ceremony for an activation anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationActivationAnchorInitialization {
    /// Anchor schema version.
    pub schema_version: u32,
    /// Signer key identity.
    pub signing_key_id: String,
    /// Signer public-key fingerprint.
    pub public_key_fingerprint: Hash256,
    /// Scope authorized for anchor initialization.
    pub signing_scope: String,
    /// Trust-root epoch accepted by the ceremony.
    pub trust_root_epoch: u64,
    /// Revocation state accepted by the ceremony.
    pub revocation_state_hash: Hash256,
    /// Detached initialization signature.
    pub signature_hex: String,
}

/// Sign an activation-anchor initialization ceremony before exclusive storage.
pub fn sign_qualification_activation_anchor_initialization(
    initialization: &mut QualificationActivationAnchorInitialization,
    trust_root: &ApprovalTrustRoot,
    pkcs8_private_key: &[u8],
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(trust_root)?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8_private_key).map_err(|_| {
        SubstrateError::InvalidApprovalContract("invalid anchor signing key".into())
    })?;
    let fingerprint = crate::sha256_data(hex_encode(pair.public_key().as_ref()).as_bytes());
    if fingerprint != crate::sha256_data(trust_root.public_key_hex.as_bytes()) {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    initialization.signing_key_id = trust_root.key_id.clone();
    initialization.public_key_fingerprint = fingerprint;
    initialization.signing_scope = "operator-activation-anchor".into();
    initialization.trust_root_epoch = trust_root.key_epoch;
    initialization.signature_hex.clear();
    initialization.signature_hex = hex_encode(
        pair.sign(&anchor_initialization_payload(initialization)?)
            .as_ref(),
    );
    Ok(())
}

/// Initialize an activation anchor exactly once using a signed ceremony.
pub fn initialize_qualification_activation_anchor(
    path: impl AsRef<Path>,
    initialization: &QualificationActivationAnchorInitialization,
    trust_root: &ApprovalTrustRoot,
    pkcs8_private_key: &[u8],
) -> Result<QualificationActivationAnchor, SubstrateError> {
    validate_approval_trust_root(trust_root)?;
    if path.as_ref().exists() {
        return Err(SubstrateError::ApprovalConflict(
            "activation anchor is already initialized".into(),
        ));
    }
    if initialization.schema_version != crate::SCHEMA_VERSION
        || initialization.signing_key_id != trust_root.key_id
        || initialization.public_key_fingerprint
            != crate::sha256_data(trust_root.public_key_hex.as_bytes())
        || initialization.signing_scope != "operator-activation-anchor"
        || initialization.trust_root_epoch != trust_root.key_epoch
        || initialization.revocation_state_hash == zero_hash()
        || initialization.signature_hex.trim().is_empty()
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "activation anchor initialization is invalid".into(),
        ));
    }
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8_private_key).map_err(|_| {
        SubstrateError::InvalidApprovalContract("invalid anchor signing key".into())
    })?;
    if crate::sha256_data(hex_encode(pair.public_key().as_ref()).as_bytes())
        != initialization.public_key_fingerprint
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let signature = hex_decode(&initialization.signature_hex)?;
    UnparsedPublicKey::new(&ED25519, hex_decode(&trust_root.public_key_hex)?)
        .verify(&anchor_initialization_payload(initialization)?, &signature)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)?;
    let anchor = QualificationActivationAnchor {
        schema_version: crate::SCHEMA_VERSION,
        highest_sequence: 0,
        package_hash: zero_hash(),
        authorization_sequence: 0,
        trust_root_epoch: initialization.trust_root_epoch,
        revocation_state_hash: initialization.revocation_state_hash.clone(),
        signer_key_id: initialization.signing_key_id.clone(),
        signer_fingerprint: initialization.public_key_fingerprint.clone(),
        signer_scope: initialization.signing_scope.clone(),
        state_hash: zero_hash(),
    };
    let mut anchor = anchor;
    anchor.state_hash = anchor.content_hash()?;
    let payload = serde_json::to_vec_pretty(&anchor)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    let parent = path.as_ref().parent().ok_or_else(|| {
        SubstrateError::InvalidApprovalContract("activation anchor has no parent".into())
    })?;
    fs::create_dir_all(parent).map_err(|source| SubstrateError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path.as_ref())
        .map_err(|source| SubstrateError::Io {
            path: path.as_ref().to_path_buf(),
            source,
        })?;
    file.write_all(&payload)
        .map_err(|source| SubstrateError::Io {
            path: path.as_ref().to_path_buf(),
            source,
        })?;
    file.sync_all().map_err(|source| SubstrateError::Io {
        path: path.as_ref().to_path_buf(),
        source,
    })?;
    Ok(anchor)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    bytes.iter().fold(
        String::with_capacity(bytes.len() * 2),
        |mut output, byte| {
            output.push(HEX[(byte >> 4) as usize] as char);
            output.push(HEX[(byte & 0x0f) as usize] as char);
            output
        },
    )
}

fn hex_decode(value: &str) -> Result<Vec<u8>, SubstrateError> {
    if !value.len().is_multiple_of(2) {
        return Err(SubstrateError::InvalidApprovalContract(
            "invalid hexadecimal signature".into(),
        ));
    }
    (0..value.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&value[index..index + 2], 16).map_err(|_| {
                SubstrateError::InvalidApprovalContract("invalid hexadecimal signature".into())
            })
        })
        .collect()
}

fn anchor_initialization_payload(
    initialization: &QualificationActivationAnchorInitialization,
) -> Result<Vec<u8>, SubstrateError> {
    let mut unsigned = initialization.clone();
    unsigned.signature_hex.clear();
    let mut payload = b"LMML/QUALIFICATION-ANCHOR-INIT/v1".to_vec();
    payload.extend(
        serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
    );
    Ok(payload)
}

impl QualificationActivationAnchor {
    /// Compute the canonical anchor hash.
    pub fn content_hash(&self) -> Result<Hash256, SubstrateError> {
        let mut unsigned = self.clone();
        unsigned.state_hash = zero_hash();
        let payload = serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
        Ok(crate::sha256_data(&payload))
    }
}

/// Validate the current external activation anchor against a package.
pub fn validate_qualification_activation_anchor(
    anchor: &QualificationActivationAnchor,
    package: &QualificationPackage,
) -> Result<(), SubstrateError> {
    let Some(activation) = &package.activation else {
        return Err(SubstrateError::InvalidApprovalContract(
            "operator activation is missing".into(),
        ));
    };
    if anchor.schema_version != crate::SCHEMA_VERSION
        || anchor.state_hash == zero_hash()
        || anchor.state_hash != anchor.content_hash()?
        || anchor.highest_sequence < activation.activation_sequence
        || anchor.package_hash != package.package_hash
        || anchor.signer_key_id != package.operator_trust_root.key_id
        || anchor.signer_fingerprint
            != crate::sha256_data(package.operator_trust_root.public_key_hex.as_bytes())
        || anchor.signer_scope != "operator-activation-anchor"
        || anchor.authorization_sequence != activation.authorization_sequence
        || anchor.trust_root_epoch != activation.trust_root_epoch
        || anchor.revocation_state_hash != activation.revocation_state_hash
    {
        return Err(SubstrateError::ApprovalRollback(
            "activation anchor does not authorize this package".into(),
        ));
    }
    Ok(())
}

/// Load an activation anchor from disk.
pub fn load_qualification_activation_anchor(
    path: impl AsRef<Path>,
) -> Result<QualificationActivationAnchor, SubstrateError> {
    let path = path.as_ref();
    let bytes = fs::read(path).map_err(|source| SubstrateError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|source| SubstrateError::InvalidJson {
        path: path.to_path_buf(),
        source,
    })
}

/// Advance the external activation anchor without permitting replay.
pub fn store_qualification_activation_anchor(
    path: impl AsRef<Path>,
    activation: &QualificationOperatorActivation,
) -> Result<QualificationActivationAnchor, SubstrateError> {
    let path = path.as_ref();
    let current = match load_qualification_activation_anchor(path) {
        Ok(anchor) => anchor,
        Err(SubstrateError::Io { ref source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "activation anchor must be initialized by a signed ceremony".into(),
            ));
        }
        Err(error) => return Err(error),
    };
    if current.state_hash != zero_hash() && current.state_hash != current.content_hash()? {
        return Err(SubstrateError::ApprovalRollback(
            "activation anchor is corrupt".into(),
        ));
    }
    if activation.activation_sequence == current.highest_sequence
        && activation.package_hash == current.package_hash
        && activation.authorization_sequence == current.authorization_sequence
    {
        return Ok(current);
    }
    if activation.activation_sequence < current.highest_sequence {
        return Err(SubstrateError::ApprovalRollback(
            "activation sequence is not monotonic".into(),
        ));
    }
    let mut next = QualificationActivationAnchor {
        schema_version: crate::SCHEMA_VERSION,
        highest_sequence: activation.activation_sequence,
        package_hash: activation.package_hash.clone(),
        authorization_sequence: activation.authorization_sequence,
        trust_root_epoch: activation.trust_root_epoch,
        revocation_state_hash: activation.revocation_state_hash.clone(),
        signer_key_id: current.signer_key_id.clone(),
        signer_fingerprint: current.signer_fingerprint.clone(),
        signer_scope: current.signer_scope.clone(),
        state_hash: zero_hash(),
    };
    next.state_hash = next.content_hash()?;
    let payload = serde_json::to_vec_pretty(&next)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    let parent = path.parent().ok_or_else(|| {
        SubstrateError::InvalidApprovalContract("activation anchor has no parent".into())
    })?;
    fs::create_dir_all(parent).map_err(|source| SubstrateError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, &payload).map_err(|source| SubstrateError::Io {
        path: temporary.clone(),
        source,
    })?;
    let file = fs::OpenOptions::new()
        .read(true)
        .open(&temporary)
        .map_err(|source| SubstrateError::Io {
            path: temporary.clone(),
            source,
        })?;
    file.sync_all().map_err(|source| SubstrateError::Io {
        path: temporary.clone(),
        source,
    })?;
    fs::rename(&temporary, path).map_err(|source| SubstrateError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(next)
}

/// Allocate the next activation sequence through the durable anchor store.
pub fn allocate_qualification_activation_sequence(
    path: impl AsRef<Path>,
    package_hash: &Hash256,
    authorization_sequence: u64,
    trust_root_epoch: u64,
    revocation_state_hash: &Hash256,
) -> Result<u64, SubstrateError> {
    let _lock = ActivationAnchorLock::acquire(path.as_ref())?;
    let current = match load_qualification_activation_anchor(path.as_ref()) {
        Ok(anchor) => anchor,
        Err(SubstrateError::Io { ref source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "activation anchor must be initialized by a signed ceremony".into(),
            ));
        }
        Err(error) => return Err(error),
    };
    if current.state_hash != zero_hash() && current.state_hash != current.content_hash()? {
        return Err(SubstrateError::ApprovalRollback(
            "activation anchor is corrupt".into(),
        ));
    }
    let activation = QualificationOperatorActivation {
        activation_id: "allocation".into(),
        operator_id: "allocation".into(),
        activated_at: "allocation".into(),
        time_source: "lmml/system-clock/v1".into(),
        package_hash: package_hash.clone(),
        authorization_id: "allocation".into(),
        authorization_sequence,
        activation_sequence: current.highest_sequence.saturating_add(1),
        signing_key_id: "allocation".into(),
        signing_scope: "operator-activation".into(),
        public_key_fingerprint: zero_hash(),
        trust_root_epoch,
        revocation_state_hash: revocation_state_hash.clone(),
        signing_algorithm: "allocation".into(),
        signature_hex: String::new(),
    };
    let next = store_qualification_activation_anchor(path, &activation)?;
    Ok(next.highest_sequence)
}

struct ActivationAnchorLock(PathBuf);

impl ActivationAnchorLock {
    fn acquire(anchor: &Path) -> Result<Self, SubstrateError> {
        let lock = anchor.with_extension("lock");
        fs::create_dir(&lock).map_err(|source| SubstrateError::Io {
            path: lock.clone(),
            source,
        })?;
        Ok(Self(lock))
    }
}

impl Drop for ActivationAnchorLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

impl QualificationPackage {
    /// Compute the canonical content hash for this package.
    pub fn content_hash(&self) -> Result<Hash256, SubstrateError> {
        let mut unsigned = self.clone();
        unsigned.package_hash = zero_hash();
        unsigned.input.authorization.signature_hex.clear();
        unsigned.input.authorization.canonical_payload_hash = zero_hash();
        // Activation is signed after package assembly and is therefore an
        // external envelope decision, not part of the package identity.
        unsigned.activation = None;
        let payload = serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
        Ok(crate::sha256_data(&payload))
    }

    /// Validate the package without probing hardware or launching a process.
    pub fn validate_preflight(&self, require_activation: bool) -> Result<(), SubstrateError> {
        self.validate_preflight_with_anchor(require_activation, None)
    }

    /// Validate the package and, when required, its external activation anchor.
    pub fn validate_preflight_with_anchor(
        &self,
        require_activation: bool,
        activation_anchor: Option<&QualificationActivationAnchor>,
    ) -> Result<(), SubstrateError> {
        if self.schema_version != crate::SCHEMA_VERSION
            || self.package_id.trim().is_empty()
            || self.package_hash == zero_hash()
            || self.trust_root_id.trim().is_empty()
            || self.trust_root_fingerprint == zero_hash()
            || self.authorization_anchor_hash == zero_hash()
            || self.revocation_anchor_hash == zero_hash()
            || self.activation_anchor_hash == zero_hash()
            || self.trust_root_fingerprint
                != crate::sha256_data(self.input.trust_root.public_key_hex.as_bytes())
            || self.trust_root_id != self.input.trust_root.key_id
            || self.package_hash != self.content_hash()?
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "qualification package identity is invalid".into(),
            ));
        }
        validate_approval_trust_root(&self.operator_trust_root)?;
        if self.operator_trust_root.key_id == self.input.trust_root.key_id {
            return Err(SubstrateError::InvalidApprovalContract(
                "operator and runtime trust roots must be distinct".into(),
            ));
        }
        if self.cmio_policy.policy_id.trim().is_empty()
            || self.cmio_policy.policy_hash == zero_hash()
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "CMIO policy identity is incomplete".into(),
            ));
        }
        crate::validate_qualification_time_policy(&self.trusted_time_policy)?;
        if let Some(binding) = &self.input.authorization.cmio {
            let Some(cmio_root) = &self.cmio_trust_root else {
                return Err(SubstrateError::InvalidApprovalContract(
                    "CMIO trust root is required for a CMIO binding".into(),
                ));
            };
            crate::verify_qualification_cmio_binding(binding, cmio_root)?;
        }
        validate_qualification_inputs(&self.input)?;
        match (&self.activation, require_activation) {
            (None, true) => Err(SubstrateError::InvalidApprovalContract(
                "operator activation is required".into(),
            )),
            (Some(activation), _) => {
                if activation.activation_id.trim().is_empty()
                    || activation.operator_id.trim().is_empty()
                    || activation.activated_at.trim().is_empty()
                    || activation.time_source != self.trusted_time_policy.time_source
                    || activation.package_hash != self.package_hash
                    || activation.authorization_id != self.input.authorization.authorization_id
                    || activation.authorization_sequence != self.input.authorization.sequence
                    || activation.activation_sequence == 0
                    || activation.signing_key_id != self.operator_trust_root.key_id
                    || activation.signing_scope != "operator-activation"
                    || activation.public_key_fingerprint
                        != crate::sha256_data(self.operator_trust_root.public_key_hex.as_bytes())
                    || activation.trust_root_epoch != self.input.authorization.trust_root_epoch
                    || activation.revocation_state_hash
                        != self.input.authorization.revocation_state_hash
                    || activation.signing_algorithm != "ed25519"
                    || activation.signature_hex.trim().is_empty()
                {
                    return Err(SubstrateError::InvalidApprovalContract(
                        "operator activation does not match qualification package".into(),
                    ));
                }
                verify_qualification_operator_activation(
                    activation,
                    self,
                    &self.operator_trust_root,
                )?;
                validate_qualification_activation_time(
                    &self.trusted_time_policy,
                    &self.input.authorization.issued_at,
                    &activation.activated_at,
                    time::OffsetDateTime::now_utc(),
                )?;
                if require_activation {
                    let Some(anchor) = activation_anchor else {
                        return Err(SubstrateError::ApprovalRollback(
                            "activation anchor is required".into(),
                        ));
                    };
                    validate_qualification_activation_anchor(anchor, self)?;
                }
                Ok(())
            }
            (None, false) => Ok(()),
        }
    }
}

/// Sign the operator activation using the protected Ed25519 key reference.
pub fn sign_qualification_operator_activation(
    activation: &mut QualificationOperatorActivation,
    trust_root: &ApprovalTrustRoot,
    pkcs8_private_key: &[u8],
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(trust_root)?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8_private_key)
        .map_err(|_| SubstrateError::InvalidApprovalContract("invalid signing key".into()))?;
    let public_key = pair.public_key().as_ref();
    let fingerprint = crate::sha256_data(activation_hex_encode(public_key).as_bytes());
    let expected = crate::sha256_data(trust_root.public_key_hex.as_bytes());
    if fingerprint != expected {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    activation.signing_key_id = trust_root.key_id.clone();
    activation.signing_scope = "operator-activation".into();
    activation.public_key_fingerprint = expected;
    activation.trust_root_epoch = trust_root.key_epoch;
    activation.signing_algorithm = "ed25519".into();
    activation.signature_hex.clear();
    activation.signature_hex = activation_hex_encode(
        pair.sign(&operator_activation_payload(activation)?)
            .as_ref(),
    );
    Ok(())
}

/// Verify an operator activation against the package trust root.
pub fn verify_qualification_operator_activation(
    activation: &QualificationOperatorActivation,
    package: &QualificationPackage,
    trust_root: &ApprovalTrustRoot,
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(trust_root)?;
    if activation.signing_key_id != trust_root.key_id
        || activation.signing_scope != "operator-activation"
        || activation.public_key_fingerprint
            != crate::sha256_data(trust_root.public_key_hex.as_bytes())
        || activation.trust_root_epoch != trust_root.key_epoch
        || activation.package_hash != package.package_hash
        || activation.authorization_id != package.input.authorization.authorization_id
        || activation.authorization_sequence != package.input.authorization.sequence
        || activation.revocation_state_hash != package.input.authorization.revocation_state_hash
        || activation.signature_hex.is_empty()
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let public_key = activation_hex_decode(&trust_root.public_key_hex)?;
    let signature = activation_hex_decode(&activation.signature_hex)?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&operator_activation_payload(activation)?, &signature)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)
}

fn activation_hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn activation_hex_decode(value: &str) -> Result<Vec<u8>, SubstrateError> {
    if !value.len().is_multiple_of(2) {
        return Err(SubstrateError::InvalidApprovalContract(
            "activation signature is not valid hexadecimal".into(),
        ));
    }
    (0..value.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&value[index..index + 2], 16).map_err(|_| {
                SubstrateError::InvalidApprovalContract(
                    "activation signature is not valid hexadecimal".into(),
                )
            })
        })
        .collect()
}

fn operator_activation_payload(
    activation: &QualificationOperatorActivation,
) -> Result<Vec<u8>, SubstrateError> {
    let mut unsigned = activation.clone();
    unsigned.signature_hex.clear();
    let mut payload = b"LMML/QUALIFICATION-ACTIVATION/v1".to_vec();
    payload.extend(
        serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
    );
    Ok(payload)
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
        let loader_hash = validate_qualification_inputs(&input)?;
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
        if self.state != QualificationTransactionState::SimulationVerified
            && self.state != QualificationTransactionState::SimulationLeaseBound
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
        if matches!(
            self.state,
            QualificationTransactionState::Released
                | QualificationTransactionState::Revoked
                | QualificationTransactionState::Expired
                | QualificationTransactionState::QuarantineFailed
        ) {
            return Ok(false);
        }
        validate_qualification_transition(
            Some(self.state),
            QualificationTransactionState::Revoked,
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
        self.state = QualificationTransactionState::Revoked;
        self.failure = Some(QualificationFailureRecord {
            transaction_id: self.transaction_id.clone(),
            prior_state,
            reason: reason.into(),
            quarantined_paths,
        });
        Ok(true)
    }
}

/// Validate and cross-bind all launch-free qualification inputs.
///
/// This performs contract validation only. It does not probe hardware, inspect
/// a live process, activate a gateway, or issue a runtime lease.
pub fn validate_qualification_inputs(
    input: &QualificationTransactionInput,
) -> Result<Hash256, SubstrateError> {
    verify_runtime_qualification_authorization(&input.authorization, &input.trust_root)?;
    crate::validate_qualification_replay(&input.authorization, &input.replay_anchor)?;
    validate_qualification_snapshot(&input.snapshot)?;
    let loader_hash = loader_closure_hash(&input.loader_closure)?;
    let authorized_loader_hash = loader_closure_hash(&input.authorization.loader_closure)?;
    if loader_hash != authorized_loader_hash {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification loader closure does not match authorization".into(),
        ));
    }
    validate_secret_scan(&input.secret_scan)?;
    if input.secret_scan.policy != input.authorization.secret_policy.policy {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification secret scan policy does not match authorization".into(),
        ));
    }
    if let Some(cmio) = &input.authorization.cmio {
        if cmio.placement_plan_id.trim().is_empty()
            || cmio.resource_admission_receipt_id.trim().is_empty()
            || cmio.reservation_id != input.reservation_id
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "qualification CMIO binding does not match reservation".into(),
            ));
        }
    }
    if input
        .receipt_paths
        .iter()
        .any(|path| path.as_os_str().is_empty())
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification receipt path is empty".into(),
        ));
    }
    Ok(loader_hash)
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
            | QualificationTransactionState::LaunchPending
            | QualificationTransactionState::SimulationVerified
            | QualificationTransactionState::SimulationLeaseBound
            | QualificationTransactionState::OperatorActivated
            | QualificationTransactionState::ProcessStarted
            | QualificationTransactionState::RuntimeVerified
            | QualificationTransactionState::GatewayActivationIntent
            | QualificationTransactionState::GatewayActivated
            | QualificationTransactionState::LeaseBound
            | QualificationTransactionState::ActivationCommitted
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
    fn operator_activation_signing_binds_trust_root_and_epoch() {
        let (trust_root, private_key) =
            crate::generate_approval_trust_root("operator-1").expect("trust root");
        let hash = Hash256::parse("a".repeat(64)).expect("hash");
        let mut activation = QualificationOperatorActivation {
            activation_id: "activation-1".into(),
            operator_id: "reviewer-1".into(),
            activated_at: "2026-12-03T00:00:00Z".into(),
            time_source: "lmml/system-clock/v1".into(),
            package_hash: hash.clone(),
            authorization_id: "authorization-1".into(),
            authorization_sequence: 1,
            activation_sequence: 1,
            signing_key_id: String::new(),
            signing_scope: "operator-activation".into(),
            public_key_fingerprint: hash.clone(),
            trust_root_epoch: 0,
            revocation_state_hash: hash,
            signing_algorithm: String::new(),
            signature_hex: String::new(),
        };
        sign_qualification_operator_activation(&mut activation, &trust_root, &private_key)
            .expect("activation signing");
        assert_eq!(activation.signing_key_id, trust_root.key_id);
        assert_eq!(activation.trust_root_epoch, trust_root.key_epoch);
        assert!(!activation.signature_hex.is_empty());
    }

    #[test]
    fn activation_anchor_rejects_replay_and_corruption() {
        let directory = tempfile::tempdir().expect("tempdir");
        let anchor_path = directory.path().join("activation.anchor.json");
        let hash = Hash256::parse("b".repeat(64)).expect("hash");
        let mut initial = QualificationActivationAnchor {
            schema_version: crate::SCHEMA_VERSION,
            highest_sequence: 0,
            package_hash: zero_hash(),
            authorization_sequence: 0,
            trust_root_epoch: 1,
            revocation_state_hash: hash.clone(),
            signer_key_id: "operator-1".into(),
            signer_fingerprint: hash.clone(),
            signer_scope: "operator-activation-anchor".into(),
            state_hash: zero_hash(),
        };
        initial.state_hash = initial.content_hash().expect("initial anchor hash");
        fs::write(
            &anchor_path,
            serde_json::to_vec(&initial).expect("serialize initial"),
        )
        .expect("initialize anchor fixture");
        let activation = QualificationOperatorActivation {
            activation_id: "activation-1".into(),
            operator_id: "reviewer-1".into(),
            activated_at: "2026-12-03T00:00:00Z".into(),
            time_source: "lmml/system-clock/v1".into(),
            package_hash: hash.clone(),
            authorization_id: "authorization-1".into(),
            authorization_sequence: 2,
            activation_sequence: 4,
            signing_key_id: "operator-1".into(),
            signing_scope: "operator-activation".into(),
            public_key_fingerprint: hash.clone(),
            trust_root_epoch: 1,
            revocation_state_hash: hash,
            signing_algorithm: "ed25519".into(),
            signature_hex: "signature".into(),
        };
        store_qualification_activation_anchor(&anchor_path, &activation).expect("store anchor");
        assert!(store_qualification_activation_anchor(&anchor_path, &activation).is_ok());
        let mut replay = activation.clone();
        replay.activation_sequence = 3;
        assert!(store_qualification_activation_anchor(&anchor_path, &replay).is_err());
        let mut corrupted: QualificationActivationAnchor =
            load_qualification_activation_anchor(&anchor_path).expect("load anchor");
        corrupted.highest_sequence = 1;
        fs::write(
            &anchor_path,
            serde_json::to_vec(&corrupted).expect("serialize"),
        )
        .expect("corrupt anchor");
        assert!(store_qualification_activation_anchor(&anchor_path, &activation).is_err());
    }

    #[test]
    fn activation_sequence_is_allocated_by_the_anchor() {
        let directory = tempfile::tempdir().expect("tempdir");
        let anchor_path = directory.path().join("activation.anchor.json");
        let package_hash = Hash256::parse("c".repeat(64)).expect("hash");
        let revocation_hash = Hash256::parse("d".repeat(64)).expect("hash");
        let mut initial = QualificationActivationAnchor {
            schema_version: crate::SCHEMA_VERSION,
            highest_sequence: 0,
            package_hash: zero_hash(),
            authorization_sequence: 0,
            trust_root_epoch: 1,
            revocation_state_hash: revocation_hash.clone(),
            signer_key_id: "operator-1".into(),
            signer_fingerprint: revocation_hash.clone(),
            signer_scope: "operator-activation-anchor".into(),
            state_hash: zero_hash(),
        };
        initial.state_hash = initial.content_hash().expect("initial anchor hash");
        fs::write(
            &anchor_path,
            serde_json::to_vec(&initial).expect("serialize initial"),
        )
        .expect("initialize anchor fixture");

        assert_eq!(
            allocate_qualification_activation_sequence(
                &anchor_path,
                &package_hash,
                1,
                1,
                &revocation_hash,
            )
            .expect("first allocation"),
            1
        );
        assert_eq!(
            allocate_qualification_activation_sequence(
                &anchor_path,
                &package_hash,
                1,
                1,
                &revocation_hash,
            )
            .expect("second allocation"),
            2
        );
    }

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
            state: QualificationTransactionState::LaunchPending,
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
            state: QualificationTransactionState::SimulationVerified,
            failure: None,
            receipt_paths: Vec::new(),
        };
        let transaction_path = directory.path().join("transaction.json");
        let generation = persist_qualification_transaction(&transaction_path, &transaction, 0)
            .expect("persist transaction");
        let recovered = load_qualification_transaction(&transaction_path)
            .expect("load transaction")
            .expect("transaction document");
        assert_eq!(recovered, (generation, transaction.clone()));
        assert!(
            recover_qualification_transaction(&mut transaction, directory.path()).expect("recover")
        );
        assert_eq!(transaction.state, QualificationTransactionState::Revoked);
    }

    #[test]
    fn journal_replays_completed_operations_and_rejects_corruption_or_rollback() {
        let directory = tempfile::tempdir().expect("tempdir");
        let journal_path = directory.path().join("journal.json");
        let anchor_path = directory.path().join("journal.anchor.json");
        let payload_hash = Hash256("a".repeat(64));
        let mut journal =
            QualificationJournalStore::open(&journal_path, &anchor_path, 7, 3).expect("open");
        assert_eq!(
            journal
                .start("op-1", "key-1", payload_hash.clone())
                .expect("start"),
            None
        );
        assert_eq!(
            journal
                .complete("op-1", "key-1", payload_hash.clone(), "released", 7, 3)
                .expect("complete"),
            "released"
        );
        drop(journal);
        let mut recovered =
            QualificationJournalStore::open(&journal_path, &anchor_path, 7, 3).expect("recover");
        assert_eq!(
            recovered
                .start("op-1", "key-1", payload_hash.clone())
                .expect("replay"),
            Some("released".into())
        );
        assert!(QualificationJournalStore::open(&journal_path, &anchor_path, 6, 3).is_err());
        fs::write(&journal_path, b"corrupt").expect("corrupt");
        assert!(QualificationJournalStore::open(&journal_path, &anchor_path, 7, 3).is_err());
    }
}
