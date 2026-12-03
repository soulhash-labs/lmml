//! Atomic no-clobber publication and bounded verified loading of result receipts.

use super::*;

/// Verify and atomically publish a read-only receipt at its signed policy path.
///
/// The policy directory must already exist, be canonical, and be controlled by
/// the authority (not writable by untrusted users). This prevents partial files
/// and replacement through this API, not privileged filesystem modification.
/// The caller owns transactional updates of external anti-rollback anchors.
/// A directory-sync failure after publication is reported, never rolled back.
/// Non-Unix persistence is unsupported and rejected before any filesystem writes.
pub fn store_qualification_result(
    envelope: &QualificationResultEnvelope,
    context: &QualificationResultVerification<'_>,
) -> Result<PathBuf, SubstrateError> {
    if !cfg!(unix) {
        return Err(invalid(
            "durable result persistence is supported only on Unix",
        ));
    }
    verify_qualification_result(envelope, context)?;
    let root = &context.authorization.receipt_policy.storage_root;
    if fs::canonicalize(root).map_err(|source| io(root, source))? != *root {
        return Err(invalid(
            "result storage root must be canonical and symlink-free",
        ));
    }
    let destination = &envelope.header.storage_path;
    let mut staged = tempfile::NamedTempFile::new_in(root).map_err(|source| io(root, source))?;
    staged
        .write_all(&qualification_result_json(envelope)?)
        .map_err(|source| io(destination, source))?;
    let mut permissions = staged
        .as_file()
        .metadata()
        .map_err(|source| io(destination, source))?
        .permissions();
    permissions.set_readonly(true);
    staged
        .as_file()
        .set_permissions(permissions)
        .map_err(|source| io(destination, source))?;
    staged
        .as_file()
        .sync_all()
        .map_err(|source| io(destination, source))?;
    staged
        .persist_noclobber(destination)
        .map_err(|error| io(destination, error.error))?;
    File::open(root)
        .and_then(|directory| directory.sync_all())
        .map_err(|source| io(root, source))?;
    Ok(destination.clone())
}

/// Read at most 64 KiB and require exact canonical bytes and current verification.
///
/// Use an independent pre-acceptance anchor; an already advanced anchor rejects
/// the receipt as replayed. Historical inspection needs separate review logic.
pub fn load_qualification_result(
    path: impl AsRef<Path>,
    context: &QualificationResultVerification<'_>,
) -> Result<QualificationResultEnvelope, SubstrateError> {
    let path = path.as_ref();
    if !fs::symlink_metadata(path)
        .map_err(|source| io(path, source))?
        .file_type()
        .is_file()
    {
        return Err(invalid(
            "result receipt must be a regular file, not a symlink",
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|source| io(path, source))?
        .take(QUALIFICATION_RESULT_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| io(path, source))?;
    if bytes.len() > QUALIFICATION_RESULT_MAX_BYTES {
        return Err(invalid("stored result exceeds 64 KiB"));
    }
    let envelope: QualificationResultEnvelope =
        serde_json::from_slice(&bytes).map_err(|error| invalid(&error.to_string()))?;
    if envelope.header.storage_path != path || qualification_result_json(&envelope)? != bytes {
        return Err(invalid("stored result path or canonical encoding mismatch"));
    }
    verify_qualification_result(&envelope, context)?;
    Ok(envelope)
}

fn io(path: &Path, source: std::io::Error) -> SubstrateError {
    SubstrateError::Io {
        path: path.to_path_buf(),
        source,
    }
}
