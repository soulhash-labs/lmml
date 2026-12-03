//! Launch-free, journal-first recovery of qualification evidence.
//!
//! An immutable plan preserves source identities across a crash between copying,
//! removing the source, persisting terminal state, and completing the journal.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use lmml_substrate::{
    load_qualification_transaction, persist_qualification_transaction, sha256_data, sha256_file,
    Hash256, QualificationFailureRecord, QualificationJournalStore, QualificationTransaction,
    QualificationTransactionState as State,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
/// Failures retain the recovery plan and block reuse until reconciliation.
pub(super) enum RecoveryError {
    #[error("qualification recovery filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("qualification recovery metadata is invalid: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Substrate(#[from] lmml_substrate::SubstrateError),
    #[error("qualification recovery blocked: {0}")]
    Invalid(String),
    #[cfg(test)]
    #[error("injected crash")]
    InjectedCrash,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReceiptMove {
    source: PathBuf,
    destination: PathBuf,
    hash: Hash256,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecoveryPlan {
    schema_version: u32,
    transaction: QualificationTransaction,
    transaction_generation: u64,
    quarantine_root: PathBuf,
    receipts: Vec<ReceiptMove>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Checkpoint {
    Intent,
    Published,
    Removed,
    ItemCompleted,
    FailurePersisted,
    Persisted,
}

struct RecoveryLock(File);

impl Drop for RecoveryLock {
    fn drop(&mut self) {
        // Explicit unlock also releases a lock inherited across a concurrent fork.
        if let Err(error) = self.0.unlock() {
            tracing::error!(%error, "could not unlock qualification recovery store");
        }
    }
}

/// Reconcile receipt quarantine from durable intent without launching a runtime.
pub(super) fn recover(
    journal: &Path,
    anchor: &Path,
    transaction: &Path,
    quarantine: &Path,
    sequence: u64,
    epoch: u64,
) -> Result<(bool, QualificationTransaction), RecoveryError> {
    recover_with_hook(
        journal,
        anchor,
        transaction,
        quarantine,
        sequence,
        epoch,
        |_| Ok(()),
    )
}

fn recover_with_hook(
    journal_path: &Path,
    anchor_path: &Path,
    transaction_path: &Path,
    quarantine: &Path,
    sequence: u64,
    epoch: u64,
    mut checkpoint: impl FnMut(Checkpoint) -> Result<(), RecoveryError>,
) -> Result<(bool, QualificationTransaction), RecoveryError> {
    // OS locks release on process exit, unlike directory-based lock markers.
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(journal_path.with_extension("recovery.lock"))?;
    lock.try_lock()
        .map_err(|error| RecoveryError::Invalid(format!("recovery already owned: {error}")))?;
    let _lock = RecoveryLock(lock);
    let mut journal = QualificationJournalStore::open(journal_path, anchor_path, sequence, epoch)?;
    let (generation, mut transaction) = load_qualification_transaction(transaction_path)?
        .ok_or_else(|| RecoveryError::Invalid("transaction is missing".into()))?;
    if transaction.authorization_sequence != sequence {
        return Err(RecoveryError::Invalid(
            "authorization sequence changed".into(),
        ));
    }
    fs::create_dir_all(quarantine)?;
    let quarantine = quarantine.canonicalize()?;
    let plan_path = transaction_path.with_extension("recovery.json");
    let plan: RecoveryPlan = if plan_path.try_exists()? {
        serde_json::from_slice(&fs::read(&plan_path)?)?
    } else {
        if transaction.state == State::QuarantineFailed {
            return Err(RecoveryError::Invalid(
                "quarantine failure is missing its recovery plan".into(),
            ));
        }
        if matches!(
            transaction.state,
            State::Released | State::Revoked | State::Expired
        ) {
            return Ok((false, transaction));
        }
        let directory =
            quarantine.join(sha256_data(transaction.transaction_id.as_bytes()).as_str());
        let mut receipts = Vec::new();
        for (index, source) in transaction.receipt_paths.iter().enumerate() {
            if !source.try_exists()? {
                return Err(RecoveryError::Invalid(format!(
                    "receipt {index} is missing before recovery"
                )));
            }
            if !fs::symlink_metadata(source)?.file_type().is_file() {
                return Err(RecoveryError::Invalid(
                    "receipt is not a regular file".into(),
                ));
            }
            let source = source.canonicalize()?;
            let hash = sha256_file(&source)?;
            receipts.push(ReceiptMove {
                source,
                destination: directory.join(format!("{index}-{}.receipt", hash.as_str())),
                hash,
            });
        }
        let plan = RecoveryPlan {
            schema_version: 1,
            transaction: transaction.clone(),
            transaction_generation: generation,
            quarantine_root: quarantine.clone(),
            receipts,
        };
        publish(&plan_path, &serde_json::to_vec(&plan)?)?;
        plan
    };
    if plan.schema_version != 1
        || plan.quarantine_root != quarantine
        || plan.transaction.transaction_id != transaction.transaction_id
        || plan.transaction.authorization_sequence != sequence
    {
        return Err(RecoveryError::Invalid(
            "recovery plan identity changed".into(),
        ));
    }
    if plan.receipts.len() != plan.transaction.receipt_paths.len() {
        return Err(RecoveryError::Invalid(
            "recovery receipt inventory changed".into(),
        ));
    }
    let operation = format!("{}-recover-v2", transaction.transaction_id);
    let payload = sha256_data(&serde_json::to_vec(&plan)?);
    let has_durable_intent = journal
        .entries()
        .iter()
        .any(|entry| entry.idempotency_key == operation && entry.payload_hash == payload);
    let directory = quarantine.join(sha256_data(transaction.transaction_id.as_bytes()).as_str());
    for (index, receipt) in plan.receipts.iter().enumerate() {
        let original = &plan.transaction.receipt_paths[index];
        let parent = original
            .parent()
            .ok_or_else(|| RecoveryError::Invalid("receipt has no parent".into()))?;
        let name = original
            .file_name()
            .ok_or_else(|| RecoveryError::Invalid("receipt has no filename".into()))?;
        if (!has_durable_intent && receipt.source != parent.canonicalize()?.join(name))
            || receipt.destination
                != directory.join(format!("{index}-{}.receipt", receipt.hash.as_str()))
        {
            return Err(RecoveryError::Invalid(
                "recovery path binding changed".into(),
            ));
        }
    }
    let mut terminal = plan.transaction.clone();
    terminal.state = State::Revoked;
    terminal.failure = Some(QualificationFailureRecord {
        transaction_id: terminal.transaction_id.clone(),
        prior_state: plan.transaction.state,
        reason: "recovered incomplete qualification transaction".into(),
        quarantined_paths: plan
            .receipts
            .iter()
            .map(|receipt| receipt.destination.clone())
            .collect(),
    });
    let already_persisted = transaction == terminal;
    let failed = transaction.state == State::QuarantineFailed;
    if failed
        && (transaction.failure.is_none()
            || plan.transaction_generation.checked_add(1) != Some(generation))
    {
        return Err(RecoveryError::Invalid(
            "quarantine failure state changed".into(),
        ));
    }
    if !failed
        && !already_persisted
        && (transaction != plan.transaction || generation != plan.transaction_generation)
    {
        return Err(RecoveryError::Invalid(
            "transaction changed since recovery intent".into(),
        ));
    }
    if let Some(result) = journal.start(&operation, &operation, payload.clone())? {
        if result == "quarantine_failed" && failed {
            return Err(RecoveryError::Invalid(
                "quarantine previously failed; operator review required".into(),
            ));
        }
        if result != "recovered" || !already_persisted {
            return Err(RecoveryError::Invalid(
                "completed recovery disagrees with transaction".into(),
            ));
        }
        return Ok((false, transaction));
    }
    if failed {
        journal.complete(
            &operation,
            &operation,
            payload,
            "quarantine_failed",
            sequence,
            epoch,
        )?;
        return Err(RecoveryError::Invalid(
            "quarantine previously failed; operator review required".into(),
        ));
    }
    checkpoint(Checkpoint::Intent)?;
    for (index, receipt) in plan.receipts.iter().enumerate() {
        let item_operation = format!("{operation}-{index}");
        let item_hash = sha256_data(&serde_json::to_vec(receipt)?);
        if let Some(result) = journal.start(&item_operation, &item_operation, item_hash.clone())? {
            if result != "quarantined" {
                return Err(RecoveryError::Invalid(
                    "unexpected completed quarantine result".into(),
                ));
            }
            verify_quarantined_receipt(receipt)?;
            continue;
        }
        if let Err(error) = quarantine_receipt(receipt, &mut checkpoint) {
            #[cfg(test)]
            if matches!(&error, RecoveryError::InjectedCrash) {
                return Err(error);
            }
            transaction.state = State::QuarantineFailed;
            transaction.failure = Some(QualificationFailureRecord {
                transaction_id: transaction.transaction_id.clone(),
                prior_state: plan.transaction.state,
                reason: "quarantine failed; immutable recovery plan retained for operator review"
                    .into(),
                quarantined_paths: plan.receipts[..index]
                    .iter()
                    .map(|item| item.destination.clone())
                    .collect(),
            });
            persist_qualification_transaction(transaction_path, &transaction, generation)?;
            checkpoint(Checkpoint::FailurePersisted)?;
            journal.complete(
                &operation,
                &operation,
                payload,
                "quarantine_failed",
                sequence,
                epoch,
            )?;
            return Err(error);
        }
        journal.complete(
            &item_operation,
            &item_operation,
            item_hash,
            "quarantined",
            sequence,
            epoch,
        )?;
        checkpoint(Checkpoint::ItemCompleted)?;
    }
    if !already_persisted {
        persist_qualification_transaction(transaction_path, &terminal, generation)?;
    }
    checkpoint(Checkpoint::Persisted)?;
    journal.complete(
        &operation,
        &operation,
        payload,
        "recovered",
        sequence,
        epoch,
    )?;
    Ok((true, terminal))
}

fn quarantine_receipt(
    receipt: &ReceiptMove,
    checkpoint: &mut impl FnMut(Checkpoint) -> Result<(), RecoveryError>,
) -> Result<(), RecoveryError> {
    let parent = receipt
        .destination
        .parent()
        .ok_or_else(|| RecoveryError::Invalid("quarantine path has no parent".into()))?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(parent) {
        Ok(()) => sync_parent(parent)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    verify_quarantine_parent(parent)?;
    if receipt.destination.try_exists()? {
        verify_quarantined_receipt(receipt)?;
    } else {
        if sha256_file(&receipt.source)? != receipt.hash {
            return Err(RecoveryError::Invalid(
                "receipt changed after recovery intent".into(),
            ));
        }
        publish(&receipt.destination, &fs::read(&receipt.source)?)?;
        if sha256_file(&receipt.destination)? != receipt.hash {
            return Err(RecoveryError::Invalid(
                "quarantine copy hash mismatch".into(),
            ));
        }
    }
    checkpoint(Checkpoint::Published)?;
    if receipt.source.try_exists()? {
        if sha256_file(&receipt.source)? != receipt.hash {
            return Err(RecoveryError::Invalid(
                "source receipt changed before removal".into(),
            ));
        }
        fs::remove_file(&receipt.source)?;
        sync_parent(&receipt.source)?;
    }
    checkpoint(Checkpoint::Removed)?;
    Ok(())
}

fn verify_quarantine_parent(parent: &Path) -> Result<(), RecoveryError> {
    let metadata = fs::symlink_metadata(parent)?;
    if !metadata.file_type().is_dir() || parent.canonicalize()? != parent {
        return Err(RecoveryError::Invalid(
            "quarantine parent is a symlink or escapes its namespace".into(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // The per-transaction quarantine must not be writable or readable by
        // other principals, including when a directory was pre-created.
        if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(RecoveryError::Invalid(
                "quarantine directory is not private to the current operator".into(),
            ));
        }
    }
    Ok(())
}

fn verify_quarantined_receipt(receipt: &ReceiptMove) -> Result<(), RecoveryError> {
    let parent = receipt
        .destination
        .parent()
        .ok_or_else(|| RecoveryError::Invalid("quarantine path has no parent".into()))?;
    verify_quarantine_parent(parent)?;
    if !fs::symlink_metadata(&receipt.destination)?
        .file_type()
        .is_file()
        || sha256_file(&receipt.destination)? != receipt.hash
    {
        return Err(RecoveryError::Invalid(
            "quarantine destination conflict".into(),
        ));
    }
    Ok(())
}

fn publish(path: &Path, bytes: &[u8]) -> Result<(), RecoveryError> {
    let parent = path
        .parent()
        .ok_or_else(|| RecoveryError::Invalid("path has no parent".into()))?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    sync_parent(path)
}

fn sync_parent(path: &Path) -> Result<(), RecoveryError> {
    let parent = path
        .parent()
        .ok_or_else(|| RecoveryError::Invalid("path has no parent".into()))?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn fixture(root: &Path) -> QualificationTransaction {
        let hash = sha256_data(b"fixture");
        let receipt = root.join("receipt.json");
        fs::write(&receipt, b"redacted evidence").expect("receipt");
        QualificationTransaction {
            transaction_id: "tx".into(),
            authorization_id: "auth".into(),
            authorization_sequence: 1,
            reservation_id: "reservation".into(),
            loader_closure_hash: hash.clone(),
            snapshot: lmml_substrate::QualificationSnapshotIdentity {
                schema_version: lmml_substrate::SCHEMA_VERSION,
                snapshot_id: "snapshot".into(),
                source_hashes: vec![hash.clone()],
                published_hash: hash.clone(),
                launch_hash: hash,
            },
            state: State::LaunchPending,
            failure: None,
            receipt_paths: vec![receipt],
        }
    }

    #[test]
    fn recovery_reconciles_each_crash_window_and_replays_terminal_result() {
        for point in [
            Checkpoint::Intent,
            Checkpoint::Published,
            Checkpoint::Removed,
            Checkpoint::ItemCompleted,
            Checkpoint::Persisted,
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path();
            let transaction = fixture(root);
            let path = root.join("transaction.json");
            persist_qualification_transaction(&path, &transaction, 0).expect("transaction");
            let journal = root.join("journal.json");
            let anchor = root.join("anchor.json");
            let quarantine = root.join("quarantine");
            assert!(
                recover_with_hook(&journal, &anchor, &path, &quarantine, 1, 1, |at| {
                    if at == point {
                        Err(RecoveryError::InjectedCrash)
                    } else {
                        Ok(())
                    }
                })
                .is_err()
            );
            let (_, recovered) =
                recover(&journal, &anchor, &path, &quarantine, 1, 1).expect("restart");
            assert_eq!(recovered.state, State::Revoked);
            assert!(!transaction.receipt_paths[0].exists());
            let failure = recovered.failure.as_ref().expect("failure record");
            assert_eq!(
                fs::read(&failure.quarantined_paths[0]).expect("quarantine"),
                b"redacted evidence"
            );
            assert_eq!(
                recover(&journal, &anchor, &path, &quarantine, 1, 1).expect("replay"),
                (false, recovered)
            );
        }
    }

    #[test]
    fn changed_receipt_fails_closed_and_preserves_original() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let transaction = fixture(root);
        let path = root.join("transaction.json");
        persist_qualification_transaction(&path, &transaction, 0).expect("transaction");
        let journal = root.join("journal.json");
        let anchor = root.join("anchor.json");
        let quarantine = root.join("quarantine");
        assert!(
            recover_with_hook(&journal, &anchor, &path, &quarantine, 1, 1, |_| {
                Err(RecoveryError::InjectedCrash)
            })
            .is_err()
        );
        fs::write(&transaction.receipt_paths[0], b"changed").expect("mutate");
        assert!(recover(&journal, &anchor, &path, &quarantine, 1, 1).is_err());
        assert_eq!(
            load_qualification_transaction(&path)
                .expect("load")
                .expect("present")
                .1
                .state,
            State::QuarantineFailed
        );
        assert_eq!(
            fs::read(&transaction.receipt_paths[0]).expect("source retained"),
            b"changed"
        );
        assert!(recover(&journal, &anchor, &path, &quarantine, 1, 1).is_err());
    }

    #[test]
    fn completed_item_never_deletes_a_recreated_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let transaction = fixture(root);
        let path = root.join("transaction.json");
        persist_qualification_transaction(&path, &transaction, 0).expect("transaction");
        let journal = root.join("journal.json");
        let anchor = root.join("anchor.json");
        let quarantine = root.join("quarantine");
        assert!(
            recover_with_hook(&journal, &anchor, &path, &quarantine, 1, 1, |at| {
                if at == Checkpoint::ItemCompleted {
                    Err(RecoveryError::InjectedCrash)
                } else {
                    Ok(())
                }
            })
            .is_err()
        );
        fs::write(&transaction.receipt_paths[0], b"redacted evidence").expect("recreate");
        recover(&journal, &anchor, &path, &quarantine, 1, 1).expect("restart");
        assert_eq!(
            fs::read(&transaction.receipt_paths[0]).expect("new source retained"),
            b"redacted evidence"
        );
    }

    #[test]
    fn completed_quarantine_survives_removal_of_source_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let source = root.join("temporary-source");
        fs::create_dir(&source).expect("source directory");
        let transaction = fixture(&source);
        let path = root.join("transaction.json");
        persist_qualification_transaction(&path, &transaction, 0).expect("transaction");
        let journal = root.join("journal.json");
        let anchor = root.join("anchor.json");
        let quarantine = root.join("quarantine");
        assert!(
            recover_with_hook(&journal, &anchor, &path, &quarantine, 1, 1, |at| {
                if at == Checkpoint::ItemCompleted {
                    Err(RecoveryError::InjectedCrash)
                } else {
                    Ok(())
                }
            })
            .is_err()
        );
        fs::remove_dir(&source).expect("remove empty original directory");
        assert_eq!(
            recover(&journal, &anchor, &path, &quarantine, 1, 1)
                .expect("restart")
                .1
                .state,
            State::Revoked
        );
    }

    #[test]
    fn failure_result_is_completed_after_crash_without_reusing_transaction() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let transaction = fixture(root);
        let path = root.join("transaction.json");
        persist_qualification_transaction(&path, &transaction, 0).expect("transaction");
        let journal = root.join("journal.json");
        let anchor = root.join("anchor.json");
        let quarantine = root.join("quarantine");
        assert!(
            recover_with_hook(&journal, &anchor, &path, &quarantine, 1, 1, |at| {
                if at == Checkpoint::Intent {
                    Err(RecoveryError::InjectedCrash)
                } else {
                    Ok(())
                }
            })
            .is_err()
        );
        fs::write(&transaction.receipt_paths[0], b"changed").expect("change");
        assert!(
            recover_with_hook(&journal, &anchor, &path, &quarantine, 1, 1, |at| {
                if at == Checkpoint::FailurePersisted {
                    Err(RecoveryError::InjectedCrash)
                } else {
                    Ok(())
                }
            })
            .is_err()
        );
        assert!(recover(&journal, &anchor, &path, &quarantine, 1, 1).is_err());
        let store = QualificationJournalStore::open(&journal, &anchor, 1, 1).expect("journal");
        assert_eq!(store.result("tx-recover-v2"), Some("quarantine_failed"));
        assert!(transaction.receipt_paths[0].exists());
    }

    #[cfg(unix)]
    #[test]
    fn quarantine_parent_symlink_cannot_escape_or_delete_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let transaction = fixture(root);
        let path = root.join("transaction.json");
        persist_qualification_transaction(&path, &transaction, 0).expect("transaction");
        let quarantine = root.join("quarantine");
        let outside = root.join("outside");
        fs::create_dir(&quarantine).expect("quarantine");
        fs::create_dir(&outside).expect("outside");
        std::os::unix::fs::symlink(&outside, quarantine.join(sha256_data(b"tx").as_str()))
            .expect("symlink");
        assert!(recover(
            &root.join("journal.json"),
            &root.join("anchor.json"),
            &path,
            &quarantine,
            1,
            1
        )
        .is_err());
        assert!(transaction.receipt_paths[0].exists());
        assert_eq!(fs::read_dir(&outside).expect("outside").count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn insecure_existing_quarantine_is_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let transaction = fixture(root);
        let path = root.join("transaction.json");
        persist_qualification_transaction(&path, &transaction, 0).expect("transaction");
        let quarantine = root.join("quarantine");
        let destination = quarantine.join(sha256_data(b"tx").as_str());
        fs::create_dir_all(&destination).expect("destination");
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o777))
            .expect("unsafe permissions");
        assert!(recover(
            &root.join("journal.json"),
            &root.join("anchor.json"),
            &path,
            &quarantine,
            1,
            1
        )
        .is_err());
        assert!(transaction.receipt_paths[0].exists());
        assert_eq!(fs::read_dir(destination).expect("destination").count(), 0);
    }
}
