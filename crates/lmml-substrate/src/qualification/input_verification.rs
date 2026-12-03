//! Filesystem and externally supplied current-state checks for static preflight.
//!
//! These checks never discover hardware or launch a process. Current CMIO and
//! signer evidence must be loaded by the caller from authoritative stores, not
//! copied from the package that is asking for admission.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

use super::{
    loader_closure_hash, validate_qualification_snapshot, verify_qualification_cmio_binding,
    QualificationSnapshotIdentity, RuntimeQualificationAuthorization,
};
use crate::{
    ApprovalTrustRoot, DeploymentManifest, Hash256, LoaderLibraryEvidence, SubstrateError,
    SCHEMA_VERSION,
};

/// Independently supplied files and current admission state for static preflight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationStaticEvidence {
    /// Published immutable deployment to reopen and hash.
    pub snapshot: QualificationSnapshotEvidence,
    /// Current CMIO state; required exactly when the authorization uses CMIO.
    pub cmio: Option<QualificationCmioCurrentEvidence>,
}

/// Local locator and authoritative inventory of the approved deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationSnapshotEvidence {
    /// Absolute content-addressed snapshot directory; a locator, not identity.
    pub root: PathBuf,
    /// Existing immutable deployment contract, including its snapshot hash.
    pub deployment: DeploymentManifest,
    /// Relative path of the approved GGUF in the inventory.
    pub artifact_path: PathBuf,
    /// Relative path of the attested executable in the inventory.
    pub executable_path: PathBuf,
}

/// Current CMIO state obtained independently from trusted stores.
///
/// The current root and scope are operator policy inputs. This is not a second
/// admission receipt and must not be accepted from the untrusted package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationCmioCurrentEvidence {
    /// Evidence contract version.
    pub schema_version: u32,
    /// Currently authorized CMIO root, including its key epoch.
    pub trust_root: ApprovalTrustRoot,
    /// Scope authorized by the external signer policy; must be `cmio_admission`.
    pub signer_scope: String,
    /// Current epoch from the external trust policy, not the receipt.
    pub signer_epoch: u64,
    /// Current revocation-state digest from the authority policy.
    pub revocation_state_hash: Hash256,
    /// Whether the current authority has revoked this signer.
    pub signer_revoked: bool,
    /// Authorization owning the current reservation.
    pub authorization_id: String,
    /// Owner identity checked by CMIO against its durable reservation store.
    pub owner_id: String,
    /// Current placement identity.
    pub placement_plan_id: String,
    /// Current immutable placement digest.
    pub placement_plan_hash: Hash256,
    /// Current reservation identity.
    pub reservation_id: String,
    /// Current durable reservation digest.
    pub reservation_state_hash: Hash256,
    /// Whether the reservation is still held and eligible for this authorization.
    pub reservation_active: bool,
    /// Current resource snapshot digest.
    pub resource_snapshot_hash: Hash256,
    /// RFC3339 timestamp of the resource observation.
    pub resource_observed_at: String,
    /// Maximum permitted age of the resource snapshot.
    pub resource_max_age_seconds: u64,
    /// Expected artifact identity from the current placement.
    pub artifact_hash: Hash256,
    /// Expected executable identity from the current placement.
    pub runtime_hash: Hash256,
    /// Expected hardware target from the current placement, not live probing.
    pub hardware_target_hash: Hash256,
    /// Current reservation expiry, which must equal the signed receipt expiry.
    pub expires_at: String,
}

/// Reopen immutable files and validate CMIO against externally supplied state.
///
/// This is an additional operational check, not a replacement for signature,
/// replay-anchor, secret-policy, and operator-activation validation.
pub fn verify_qualification_static_evidence(
    authorization: &RuntimeQualificationAuthorization,
    identity: &QualificationSnapshotIdentity,
    closure: &[LoaderLibraryEvidence],
    evidence: &QualificationStaticEvidence,
    now: OffsetDateTime,
) -> Result<(), SubstrateError> {
    verify_qualification_snapshot_bytes(authorization, identity, closure, &evidence.snapshot)?;
    match (&authorization.cmio, &evidence.cmio) {
        (Some(_), Some(current)) => verify_qualification_cmio_context(authorization, current, now),
        (None, None) => Ok(()),
        (Some(_), None) | (None, Some(_)) => Err(invalid("CMIO current-state evidence mismatch")),
    }
}

/// Verify admission signature, expiry, ownership, and exact current bindings.
pub fn verify_qualification_cmio_context(
    authorization: &RuntimeQualificationAuthorization,
    current: &QualificationCmioCurrentEvidence,
    now: OffsetDateTime,
) -> Result<(), SubstrateError> {
    let binding = authorization
        .cmio
        .as_ref()
        .ok_or_else(|| invalid("CMIO admission binding is absent"))?;
    verify_qualification_cmio_binding(binding, &current.trust_root)?;
    if current.schema_version != SCHEMA_VERSION
        || current.signer_scope != "cmio_admission"
        || current.signer_epoch != current.trust_root.key_epoch
        || current.signer_epoch != binding.signer_epoch
        || current.signer_scope != binding.signing_scope
        || current.signer_revoked
        || current.revocation_state_hash == super::zero_hash()
        || current.revocation_state_hash != binding.revocation_state_hash
        || current.authorization_id != authorization.authorization_id
        || current.owner_id != authorization.reviewer_id
        || current.owner_id.trim().is_empty()
        || !current.reservation_active
        || current.placement_plan_id != binding.placement_plan_id
        || current.placement_plan_hash != binding.placement_plan_hash
        || current.reservation_id != binding.reservation_id
        || current.reservation_state_hash != binding.reservation_state_hash
        || current.resource_snapshot_hash != binding.resource_snapshot_hash
        || current.artifact_hash != binding.artifact_hash
        || current.artifact_hash != authorization.artifact_hash
        || current.runtime_hash != binding.runtime_hash
        || current.runtime_hash != authorization.runtime_executable_hash
        || current.hardware_target_hash != binding.hardware_target_hash
        || current.hardware_target_hash != authorization.hardware.fingerprint_hash
        || current.expires_at != binding.expires_at
        || current.resource_max_age_seconds == 0
    {
        return Err(invalid(
            "CMIO admission does not match current authority or reservation",
        ));
    }
    let expiry = OffsetDateTime::parse(&binding.expires_at, &Rfc3339)
        .map_err(|_| invalid("CMIO reservation expiry is invalid"))?;
    let observed = OffsetDateTime::parse(&current.resource_observed_at, &Rfc3339)
        .map_err(|_| invalid("CMIO resource snapshot timestamp is invalid"))?;
    if expiry <= now
        || observed > now
        || (now - observed).whole_nanoseconds()
            > i128::from(current.resource_max_age_seconds) * 1_000_000_000
    {
        return Err(invalid(
            "CMIO reservation expired or resource snapshot is stale",
        ));
    }
    Ok(())
}

/// Verify snapshot inventory, approved model/executable, and declared libraries.
///
/// This verifies every declared dependency against the immutable inventory. It
/// does not infer dependencies or certify runtime `dlopen` behavior.
pub fn verify_qualification_snapshot_bytes(
    authorization: &RuntimeQualificationAuthorization,
    identity: &QualificationSnapshotIdentity,
    closure: &[LoaderLibraryEvidence],
    evidence: &QualificationSnapshotEvidence,
) -> Result<(), SubstrateError> {
    validate_qualification_snapshot(identity)?;
    let root = &evidence.root;
    let manifest = &evidence.deployment;
    if !root.is_absolute()
        || root.file_name().and_then(|name| name.to_str()) != Some(identity.published_hash.as_str())
        || manifest.snapshot_hash != identity.published_hash
        || manifest.artifact_hash != authorization.artifact_hash
        || manifest.model_lineage_id != authorization.model_lineage_id
        || loader_closure_hash(closure)? != loader_closure_hash(&authorization.loader_closure)?
    {
        return Err(invalid(
            "snapshot or loader identity does not match authorization",
        ));
    }
    let canonical = fs::canonicalize(root).map_err(|source| SubstrateError::Io {
        path: root.clone(),
        source,
    })?;
    if canonical != *root {
        return Err(invalid(
            "snapshot root must use its canonical non-symlink path",
        ));
    }
    let mut expected_paths = BTreeSet::new();
    for entry in &manifest.files {
        if !expected_paths.insert(entry.path.clone()) {
            return Err(invalid("duplicate snapshot inventory path"));
        }
        verify_regular_path(root, &entry.path)?;
    }
    let mut actual_paths = BTreeSet::new();
    collect_snapshot_paths(root, root, &mut actual_paths)?;
    if expected_paths != actual_paths {
        return Err(invalid("snapshot contains missing or unlisted files"));
    }
    crate::verify_deployment_snapshot(root, manifest)?;
    let mut expected_hashes = manifest
        .files
        .iter()
        .map(|entry| entry.sha256.clone())
        .collect::<Vec<_>>();
    let mut source_hashes = identity.source_hashes.clone();
    expected_hashes.sort();
    source_hashes.sort();
    if expected_hashes != source_hashes {
        return Err(invalid(
            "snapshot source inventory does not match published files",
        ));
    }
    for (path, hash) in [
        (&evidence.artifact_path, &authorization.artifact_hash),
        (
            &evidence.executable_path,
            &authorization.runtime_executable_hash,
        ),
    ] {
        if !manifest
            .files
            .iter()
            .any(|entry| &entry.path == path && &entry.sha256 == hash && entry.required)
        {
            return Err(invalid(
                "approved artifact or executable absent from required snapshot inventory",
            ));
        }
    }
    let mut libraries = BTreeSet::new();
    for entry in closure {
        let relative = entry
            .path
            .strip_prefix(root)
            .map_err(|_| invalid("loader dependency escapes snapshot namespace"))?;
        if !libraries.insert(entry.path.clone())
            || !manifest
                .files
                .iter()
                .any(|file| file.path == relative && file.sha256 == entry.sha256 && file.required)
        {
            return Err(invalid(
                "loader dependency absent or duplicated in snapshot inventory",
            ));
        }
        verify_regular_path(root, relative)?;
        if crate::sha256_file(&entry.path)? != entry.sha256 {
            return Err(invalid("loader dependency bytes changed"));
        }
    }
    Ok(())
}

fn verify_regular_path(root: &Path, relative: &Path) -> Result<(), SubstrateError> {
    if relative.as_os_str().is_empty() {
        return Err(invalid("empty snapshot path"));
    }
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(invalid("snapshot path is not a normalized relative path"));
        };
        path.push(name);
        let metadata = fs::symlink_metadata(&path).map_err(|source| SubstrateError::Io {
            path: path.clone(),
            source,
        })?;
        if metadata.file_type().is_symlink() {
            return Err(invalid("snapshot contains a symlink"));
        }
    }
    if !path.is_file() {
        return Err(invalid("snapshot entry is not a regular file"));
    }
    Ok(())
}

fn collect_snapshot_paths(
    root: &Path,
    directory: &Path,
    paths: &mut BTreeSet<PathBuf>,
) -> Result<(), SubstrateError> {
    for entry in fs::read_dir(directory).map_err(|source| SubstrateError::Io {
        path: directory.into(),
        source,
    })? {
        let entry = entry.map_err(|source| SubstrateError::Io {
            path: directory.into(),
            source,
        })?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|source| SubstrateError::Io {
            path: path.clone(),
            source,
        })?;
        if kind.is_dir() {
            collect_snapshot_paths(root, &path, paths)?;
        } else if kind.is_file() {
            paths.insert(
                path.strip_prefix(root)
                    .map_err(|_| invalid("snapshot path escaped root"))?
                    .to_path_buf(),
            );
        } else {
            return Err(invalid("snapshot contains symlink or special file"));
        }
    }
    Ok(())
}

fn invalid(message: &str) -> SubstrateError {
    SubstrateError::InvalidApprovalContract(message.into())
}

#[cfg(test)]
mod tests;
