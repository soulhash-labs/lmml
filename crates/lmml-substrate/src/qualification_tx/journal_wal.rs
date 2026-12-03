//! One-append write-ahead recovery for the journal and its separate anchor.
//! All callers hold the journal's exclusive OS lock throughout reconciliation.

use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingAppend {
    schema_version: u32,
    before: QualificationJournalAnchor,
    after: QualificationJournalAnchor,
    document: QualificationJournalDocument,
    hash: Hash256,
}

fn invalid() -> SubstrateError {
    SubstrateError::ApprovalRollback(
        "journal pending append is corrupt, stale or inconsistent".into(),
    )
}

impl PendingAppend {
    fn hash(&self) -> Result<Hash256, SubstrateError> {
        let bytes = serde_json::to_vec(&(
            self.schema_version,
            &self.before,
            &self.after,
            &self.document,
        ))
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
        Ok(crate::sha256_data(&bytes))
    }

    fn validate(&self) -> Result<(), SubstrateError> {
        validate_journal(&self.document)?;
        let entries = &self.document.entries;
        if self.schema_version != JOURNAL_SCHEMA_VERSION
            || self.before.schema_version != JOURNAL_SCHEMA_VERSION
            || self.after.schema_version != JOURNAL_SCHEMA_VERSION
            || self.before.generation.checked_add(1) != Some(self.after.generation)
            || self.after.generation != entries.len() as u64
            || self.after.state_hash != self.document.state_hash
            || self.after.authorization_sequence < self.before.authorization_sequence
            || self.after.revocation_epoch < self.before.revocation_epoch
            || entries.is_empty()
            || self.before.state_hash != journal_state_hash(&entries[..entries.len() - 1])?
            || self.hash == zero_hash()
            || self.hash != self.hash()?
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn publish(path: &Path, value: &impl Serialize, exclusive: bool) -> Result<(), SubstrateError> {
    let parent = path.parent().ok_or_else(invalid)?;
    fs::create_dir_all(parent).map_err(|source| SubstrateError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|source| SubstrateError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    temporary
        .write_all(&bytes)
        .map_err(|source| SubstrateError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|source| SubstrateError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if exclusive {
        temporary.persist_noclobber(path)
    } else {
        temporary.persist(path)
    }
    .map_err(|error| SubstrateError::Io {
        path: path.to_path_buf(),
        source: error.error,
    })?;
    sync_directory(parent)
}

fn remove_intent(path: &Path) -> Result<(), SubstrateError> {
    fs::remove_file(path).map_err(|source| SubstrateError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    sync_directory(path.parent().ok_or_else(invalid)?)
}

pub(super) fn append(
    path: &Path,
    anchor_path: &Path,
    before: &QualificationJournalAnchor,
    after: &QualificationJournalAnchor,
    document: &QualificationJournalDocument,
) -> Result<(), SubstrateError> {
    append_at(path, anchor_path, before, after, document, false)
}

fn append_at(
    path: &Path,
    anchor_path: &Path,
    before: &QualificationJournalAnchor,
    after: &QualificationJournalAnchor,
    document: &QualificationJournalDocument,
    fail_after_journal: bool,
) -> Result<(), SubstrateError> {
    let wal_path = path.with_extension("append-wal");
    let mut pending = PendingAppend {
        schema_version: JOURNAL_SCHEMA_VERSION,
        before: before.clone(),
        after: after.clone(),
        document: document.clone(),
        hash: zero_hash(),
    };
    pending.hash = pending.hash()?;
    pending.validate()?;
    // Persist genesis before any first append, so recovery never invents an
    // old authorization epoch from the arguments of a later open call.
    if !anchor_path
        .try_exists()
        .map_err(|source| SubstrateError::Io {
            path: anchor_path.to_path_buf(),
            source,
        })?
    {
        if before.generation != 0 {
            return Err(invalid());
        }
        publish(anchor_path, before, true)?;
    }
    let current: QualificationJournalAnchor =
        serde_json::from_slice(&fs::read(anchor_path).map_err(|source| SubstrateError::Io {
            path: anchor_path.to_path_buf(),
            source,
        })?)
        .map_err(|_| invalid())?;
    if &current != before {
        return Err(invalid());
    }
    publish(&wal_path, &pending, true)?;
    publish(path, document, false)?;
    if fail_after_journal {
        return Err(invalid());
    }
    publish(anchor_path, after, false)?;
    remove_intent(&wal_path)
}

pub(super) fn recover(
    path: &Path,
    anchor_path: &Path,
    document: QualificationJournalDocument,
    anchor: QualificationJournalAnchor,
    authorization_sequence: u64,
    revocation_epoch: u64,
) -> Result<(QualificationJournalDocument, QualificationJournalAnchor), SubstrateError> {
    let wal_path = path.with_extension("append-wal");
    let bytes = match fs::read(&wal_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((document, anchor))
        }
        Err(source) => {
            return Err(SubstrateError::Io {
                path: wal_path,
                source,
            })
        }
    };
    let pending: PendingAppend = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    pending.validate()?;
    if pending.after.authorization_sequence > authorization_sequence
        || pending.after.revocation_epoch > revocation_epoch
        || (anchor != pending.before && anchor != pending.after)
    {
        return Err(invalid());
    }
    let is_after = document == pending.document;
    let is_before = document.schema_version == JOURNAL_SCHEMA_VERSION
        && document.entries == pending.document.entries[..pending.document.entries.len() - 1]
        && document.state_hash == pending.before.state_hash;
    // The anchor is published last. A newer anchor with the older document
    // cannot be a legitimate interrupted append: reject rather than downgrade.
    if (anchor == pending.after || !is_before) && !is_after {
        return Err(invalid());
    }
    if !is_after {
        publish(path, &pending.document, false)?;
    }
    if anchor != pending.after {
        publish(anchor_path, &pending.after, false)?;
    }
    remove_intent(&wal_path)?;
    Ok((pending.document, pending.after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_append_reconciles_exactly_once_and_rejects_rollback() {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("journal.json");
        let anchor_path = directory.path().join("anchor.json");
        let mut journal = QualificationJournalStore::open(&path, &anchor_path, 7, 3).expect("open");
        let hash = crate::sha256_data(b"payload");
        journal.start("op", "key", hash.clone()).expect("intent");
        let old_document = fs::read(&path).expect("old document");
        let entry = journal
            .new_entry(
                "op",
                "key",
                hash,
                QualificationOperationPhase::Completed,
                Some("released".into()),
            )
            .expect("entry");
        let mut next = journal.document.clone();
        next.entries.push(entry);
        next.state_hash = journal_state_hash(&next.entries).expect("hash");
        let after = QualificationJournalAnchor {
            generation: 2,
            state_hash: next.state_hash.clone(),
            ..journal.anchor.clone()
        };
        assert!(append_at(&path, &anchor_path, &journal.anchor, &after, &next, true).is_err());
        let wal = fs::read(path.with_extension("append-wal")).expect("durable intent");
        drop(journal);
        assert!(QualificationJournalStore::open(&path, &anchor_path, 6, 3).is_err());
        fs::write(path.with_extension("append-wal"), b"corrupt").expect("corrupt WAL");
        assert!(QualificationJournalStore::open(&path, &anchor_path, 7, 3).is_err());
        fs::write(path.with_extension("append-wal"), &wal).expect("restore intact WAL");
        let recovered = QualificationJournalStore::open(&path, &anchor_path, 7, 3)
            .expect("recover between publications");
        assert_eq!(recovered.result("key"), Some("released"));
        assert_eq!(recovered.anchor(), &after);
        drop(recovered);
        let reopened = QualificationJournalStore::open(&path, &anchor_path, 7, 3).expect("reopen");
        assert_eq!(reopened.entries().len(), 2);
        drop(reopened);
        fs::write(path.with_extension("append-wal"), &wal)
            .expect("simulate crash before WAL cleanup");
        let cleanup =
            QualificationJournalStore::open(&path, &anchor_path, 7, 3).expect("idempotent cleanup");
        assert_eq!(cleanup.entries().len(), 2);
        drop(cleanup);
        fs::write(&path, old_document).expect("restore older journal");
        fs::write(path.with_extension("append-wal"), wal).expect("restore WAL");
        assert!(QualificationJournalStore::open(&path, &anchor_path, 7, 3).is_err());
    }
}
