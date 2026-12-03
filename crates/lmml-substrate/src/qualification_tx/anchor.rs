//! Signed activation-anchor initialization and serialized, durable updates.
//!
//! A caller must retain the returned state hash in an independent protected
//! authority store. Local checksums cannot detect restoration of an entire store.

use super::package::operator_activation_payload;
use super::*;

/// Durable anti-replay state for operator activations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationActivationAnchor {
    /// Contract schema version.
    pub schema_version: u32,
    /// Highest allocated sequence, including abandoned allocations.
    pub highest_sequence: u64,
    /// Package bound to the allocation.
    pub package_hash: Hash256,
    /// Authorization sequence bound to the allocation.
    pub authorization_sequence: u64,
    /// Independent operator-root epoch.
    pub trust_root_epoch: u64,
    /// Independent operator revocation state.
    pub revocation_state_hash: Hash256,
    /// Operator key identity.
    pub signer_key_id: String,
    /// Operator key fingerprint.
    pub signer_fingerprint: Hash256,
    /// Authorized sequencing scope.
    pub signer_scope: String,
    /// Exact signed activation hash; zero means allocated but not activated.
    pub activation_hash: Hash256,
    /// Hash of the anchor excluding this field.
    pub state_hash: Hash256,
}

/// Signed, one-time initialization ceremony for an activation anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationActivationAnchorInitialization {
    /// Contract schema version.
    pub schema_version: u32,
    /// Signer identity.
    pub signing_key_id: String,
    /// Public-key fingerprint.
    pub public_key_fingerprint: Hash256,
    /// Authorized initialization scope.
    pub signing_scope: String,
    /// Operator-root epoch.
    pub trust_root_epoch: u64,
    /// Operator revocation state.
    pub revocation_state_hash: Hash256,
    /// Detached initialization signature.
    pub signature_hex: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnchorDocument {
    initialization: QualificationActivationAnchorInitialization,
    root: ApprovalTrustRoot,
    anchor: QualificationActivationAnchor,
    activation: Option<QualificationOperatorActivation>,
}

impl QualificationActivationAnchor {
    /// Compute the complete canonical state identity.
    pub fn content_hash(&self) -> Result<Hash256, SubstrateError> {
        let mut unsigned = self.clone();
        unsigned.state_hash = zero_hash();
        hash_json(&unsigned)
    }

    /// Immutable initialization identity bound by a package before activation.
    pub fn initialization_hash(&self) -> Result<Hash256, SubstrateError> {
        let mut initial = self.clone();
        initial.highest_sequence = 0;
        initial.package_hash = zero_hash();
        initial.authorization_sequence = 0;
        initial.activation_hash = zero_hash();
        initial.content_hash()
    }
}

fn invalid(message: &str) -> SubstrateError {
    SubstrateError::ApprovalRollback(message.into())
}

pub(super) fn hash_json(value: &impl Serialize) -> Result<Hash256, SubstrateError> {
    Ok(crate::sha256_data(&serde_json::to_vec(value).map_err(
        |error| SubstrateError::InvalidApprovalContract(error.to_string()),
    )?))
}

fn initialization_payload(
    value: &QualificationActivationAnchorInitialization,
) -> Result<Vec<u8>, SubstrateError> {
    let mut unsigned = value.clone();
    unsigned.signature_hex.clear();
    let mut bytes = b"LMML/QUALIFICATION-ANCHOR-INIT/v1".to_vec();
    bytes.extend(
        serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
    );
    Ok(bytes)
}

pub(super) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn hex_decode(value: &str) -> Result<Vec<u8>, SubstrateError> {
    if !value.is_ascii() || !value.len().is_multiple_of(2) {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let text =
                std::str::from_utf8(pair).map_err(|_| SubstrateError::ApprovalSignatureInvalid)?;
            u8::from_str_radix(text, 16).map_err(|_| SubstrateError::ApprovalSignatureInvalid)
        })
        .collect()
}

fn verify_initialization(document: &AnchorDocument) -> Result<(), SubstrateError> {
    let init = &document.initialization;
    let root = &document.root;
    validate_approval_trust_root(root)?;
    if init.schema_version != crate::SCHEMA_VERSION
        || init.signing_key_id != root.key_id
        || init.public_key_fingerprint != crate::sha256_data(root.public_key_hex.as_bytes())
        || init.signing_scope != "operator-activation-anchor"
        || init.trust_root_epoch != root.key_epoch
        || init.revocation_state_hash == zero_hash()
    {
        return Err(invalid("invalid signed activation-anchor initialization"));
    }
    UnparsedPublicKey::new(&ED25519, hex_decode(&root.public_key_hex)?)
        .verify(
            &initialization_payload(init)?,
            &hex_decode(&init.signature_hex)?,
        )
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)?;
    let anchor = &document.anchor;
    if anchor.schema_version != crate::SCHEMA_VERSION
        || anchor.state_hash == zero_hash()
        || anchor.state_hash != anchor.content_hash()?
        || anchor.signer_key_id != init.signing_key_id
        || anchor.signer_fingerprint != init.public_key_fingerprint
        || anchor.signer_scope != init.signing_scope
        || anchor.trust_root_epoch != init.trust_root_epoch
        || anchor.revocation_state_hash != init.revocation_state_hash
    {
        return Err(invalid(
            "activation anchor integrity or initialization binding failed",
        ));
    }
    match &document.activation {
        Some(activation) => {
            verify_signed_activation(activation, root, &init.revocation_state_hash)?;
            check_activation(anchor, activation)?;
        }
        None if anchor.activation_hash != zero_hash() => {
            return Err(invalid("anchor is missing its signed activation"));
        }
        None => {}
    }
    Ok(())
}

fn check_activation(
    anchor: &QualificationActivationAnchor,
    activation: &QualificationOperatorActivation,
) -> Result<(), SubstrateError> {
    if anchor.state_hash == zero_hash()
        || anchor.state_hash != anchor.content_hash()?
        || anchor.highest_sequence != activation.activation_sequence
        || anchor.package_hash != activation.package_hash
        || anchor.authorization_sequence != activation.authorization_sequence
        || anchor.trust_root_epoch != activation.trust_root_epoch
        || anchor.revocation_state_hash != activation.revocation_state_hash
        || anchor.signer_key_id != activation.signing_key_id
        || anchor.signer_fingerprint != activation.public_key_fingerprint
        || anchor.activation_hash != hash_json(activation)?
    {
        return Err(invalid("anchor does not authorize this exact activation"));
    }
    Ok(())
}

fn verify_signed_activation(
    activation: &QualificationOperatorActivation,
    root: &ApprovalTrustRoot,
    revocation: &Hash256,
) -> Result<(), SubstrateError> {
    if activation.signing_key_id != root.key_id
        || activation.public_key_fingerprint != crate::sha256_data(root.public_key_hex.as_bytes())
        || activation.trust_root_epoch != root.key_epoch
        || &activation.revocation_state_hash != revocation
        || activation.signing_scope != "operator-activation"
        || activation.signing_algorithm != "ed25519"
        || activation.activation_sequence == 0
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    UnparsedPublicKey::new(&ED25519, hex_decode(&root.public_key_hex)?)
        .verify(
            &operator_activation_payload(activation)?,
            &hex_decode(&activation.signature_hex)?,
        )
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)
}

/// Sign the one-time initialization using the independent operator root.
pub fn sign_qualification_activation_anchor_initialization(
    initialization: &mut QualificationActivationAnchorInitialization,
    root: &ApprovalTrustRoot,
    private_key: &[u8],
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(root)?;
    let pair = Ed25519KeyPair::from_pkcs8(private_key)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)?;
    if hex_encode(pair.public_key().as_ref()) != root.public_key_hex {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    initialization.signing_key_id = root.key_id.clone();
    initialization.public_key_fingerprint = crate::sha256_data(root.public_key_hex.as_bytes());
    initialization.signing_scope = "operator-activation-anchor".into();
    initialization.trust_root_epoch = root.key_epoch;
    initialization.signature_hex =
        hex_encode(pair.sign(&initialization_payload(initialization)?).as_ref());
    Ok(())
}

/// Exclusively publish and sync a signed initialization; never reinitialize.
pub fn initialize_qualification_activation_anchor(
    path: impl AsRef<Path>,
    initialization: &QualificationActivationAnchorInitialization,
    root: &ApprovalTrustRoot,
    private_key: &[u8],
) -> Result<QualificationActivationAnchor, SubstrateError> {
    let pair = Ed25519KeyPair::from_pkcs8(private_key)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)?;
    if hex_encode(pair.public_key().as_ref()) != root.public_key_hex {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let path = path.as_ref();
    let _lock = store_lock(path)?;
    let mut anchor = QualificationActivationAnchor {
        schema_version: crate::SCHEMA_VERSION,
        highest_sequence: 0,
        package_hash: zero_hash(),
        authorization_sequence: 0,
        trust_root_epoch: initialization.trust_root_epoch,
        revocation_state_hash: initialization.revocation_state_hash.clone(),
        signer_key_id: initialization.signing_key_id.clone(),
        signer_fingerprint: initialization.public_key_fingerprint.clone(),
        signer_scope: initialization.signing_scope.clone(),
        activation_hash: zero_hash(),
        state_hash: zero_hash(),
    };
    anchor.state_hash = anchor.content_hash()?;
    let document = AnchorDocument {
        initialization: initialization.clone(),
        root: root.clone(),
        anchor,
        activation: None,
    };
    verify_initialization(&document)?;
    publish(path, &document, true)?;
    Ok(document.anchor)
}

pub(super) struct StoreLock(pub(super) fs::File);

impl Drop for StoreLock {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            tracing::error!(%error, "failed to unlock qualification store");
        }
    }
}

pub(super) fn store_lock(path: &Path) -> Result<StoreLock, SubstrateError> {
    let lock_path = path.with_extension("qualification-lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|source| SubstrateError::Io {
            path: lock_path.clone(),
            source,
        })?;
    file.lock().map_err(|source| SubstrateError::Io {
        path: lock_path,
        source,
    })?;
    Ok(StoreLock(file))
}

fn read_document(path: &Path) -> Result<AnchorDocument, SubstrateError> {
    let bytes = fs::read(path).map_err(|source| SubstrateError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let document =
        serde_json::from_slice(&bytes).map_err(|source| SubstrateError::InvalidJson {
            path: path.to_path_buf(),
            source,
        })?;
    verify_initialization(&document)?;
    Ok(document)
}

fn publish(path: &Path, document: &AnchorDocument, exclusive: bool) -> Result<(), SubstrateError> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("anchor requires a parent directory"))?;
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|source| SubstrateError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    let bytes = serde_json::to_vec_pretty(document)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    temp.write_all(&bytes)
        .map_err(|source| SubstrateError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    temp.as_file()
        .sync_all()
        .map_err(|source| SubstrateError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if exclusive {
        temp.persist_noclobber(path)
    } else {
        temp.persist(path)
    }
    .map_err(|error| SubstrateError::Io {
        path: path.to_path_buf(),
        source: error.error,
    })?;
    fs::File::open(parent)
        .and_then(|file| file.sync_all())
        .map_err(|source| SubstrateError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    Ok(())
}

/// Load the anchor only after verifying its persisted initialization and activation.
pub fn load_qualification_activation_anchor(
    path: impl AsRef<Path>,
) -> Result<QualificationActivationAnchor, SubstrateError> {
    Ok(read_document(path.as_ref())?.anchor)
}

/// Validate exact activation identity, never a less-than sequence comparison.
pub fn validate_qualification_activation_anchor(
    anchor: &QualificationActivationAnchor,
    package: &QualificationPackage,
) -> Result<(), SubstrateError> {
    let activation = package
        .activation
        .as_ref()
        .ok_or_else(|| invalid("operator activation missing"))?;
    if anchor.signer_key_id != package.operator_trust_root.key_id
        || anchor.signer_fingerprint
            != crate::sha256_data(package.operator_trust_root.public_key_hex.as_bytes())
        || anchor.trust_root_epoch != package.operator_trust_root.key_epoch
        || anchor.signer_scope != "operator-activation-anchor"
    {
        return Err(invalid("operator root does not own activation anchor"));
    }
    check_activation(anchor, activation)
}

fn allocate(
    document: &mut AnchorDocument,
    package_hash: &Hash256,
    authorization_sequence: u64,
    epoch: u64,
    revocation: &Hash256,
) -> Result<u64, SubstrateError> {
    if epoch != document.root.key_epoch
        || revocation != &document.initialization.revocation_state_hash
        || package_hash == &zero_hash()
        || authorization_sequence == 0
    {
        return Err(invalid(
            "allocation authority does not match signed initialization",
        ));
    }
    let anchor = &mut document.anchor;
    anchor.highest_sequence = anchor
        .highest_sequence
        .checked_add(1)
        .ok_or_else(|| invalid("activation sequence exhausted"))?;
    anchor.package_hash = package_hash.clone();
    anchor.authorization_sequence = authorization_sequence;
    anchor.activation_hash = zero_hash();
    document.activation = None;
    anchor.state_hash = anchor.content_hash()?;
    Ok(anchor.highest_sequence)
}

/// Reserve a sequence atomically. An allocation is not a serving activation.
pub fn allocate_qualification_activation_sequence(
    path: impl AsRef<Path>,
    package_hash: &Hash256,
    authorization_sequence: u64,
    epoch: u64,
    revocation: &Hash256,
) -> Result<u64, SubstrateError> {
    let path = path.as_ref();
    let _lock = store_lock(path)?;
    let mut document = read_document(path)?;
    let sequence = allocate(
        &mut document,
        package_hash,
        authorization_sequence,
        epoch,
        revocation,
    )?;
    publish(path, &document, false)?;
    Ok(sequence)
}

fn commit_activation(
    document: &mut AnchorDocument,
    activation: &QualificationOperatorActivation,
) -> Result<(), SubstrateError> {
    verify_signed_activation(
        activation,
        &document.root,
        &document.initialization.revocation_state_hash,
    )?;
    if document.activation.as_ref() == Some(activation) {
        return Ok(());
    }
    let anchor = &mut document.anchor;
    if anchor.activation_hash != zero_hash()
        || anchor.highest_sequence != activation.activation_sequence
        || anchor.package_hash != activation.package_hash
        || anchor.authorization_sequence != activation.authorization_sequence
    {
        return Err(invalid(
            "stale writer or conflicting activation at allocated sequence",
        ));
    }
    anchor.activation_hash = hash_json(activation)?;
    anchor.state_hash = anchor.content_hash()?;
    document.activation = Some(activation.clone());
    Ok(())
}

/// Commit only the exact pending allocation; serialize against every allocator.
pub fn store_qualification_activation_anchor(
    path: impl AsRef<Path>,
    activation: &QualificationOperatorActivation,
) -> Result<QualificationActivationAnchor, SubstrateError> {
    let path = path.as_ref();
    let _lock = store_lock(path)?;
    let mut document = read_document(path)?;
    commit_activation(&mut document, activation)?;
    publish(path, &document, false)?;
    Ok(document.anchor)
}

/// Allocate, sign and persist an operator activation under one lock.
///
/// The caller supplies reviewed identity/time fields, not the sequence. The
/// returned state hash must be committed to the external authority before use.
/// This performs no process launch, hardware probe or routing operation.
pub fn activate_qualification_package(
    path: impl AsRef<Path>,
    package: &mut QualificationPackage,
    mut activation: QualificationOperatorActivation,
    private_key: &[u8],
) -> Result<QualificationActivationAnchor, SubstrateError> {
    let path = path.as_ref();
    let _lock = store_lock(path)?;
    let mut document = read_document(path)?;
    verify_qualification_package_signature(package, &package.input.trust_root)?;
    let mut candidate = package.clone();
    candidate.activation = None;
    candidate.validate_structure()?;
    if document.root != package.operator_trust_root
        || document.anchor.initialization_hash()? != package.activation_anchor_hash
        || package.package_hash != package.content_hash()?
    {
        return Err(invalid(
            "activation package or initialization identity mismatch",
        ));
    }
    activation.package_hash = package.package_hash.clone();
    activation.authorization_id = package.input.authorization.authorization_id.clone();
    activation.authorization_sequence = package.input.authorization.sequence;
    activation.revocation_state_hash = document.initialization.revocation_state_hash.clone();
    activation.activation_sequence = allocate(
        &mut document,
        &package.package_hash,
        activation.authorization_sequence,
        package.operator_trust_root.key_epoch,
        &activation.revocation_state_hash,
    )?;
    sign_qualification_operator_activation(
        &mut activation,
        &package.operator_trust_root,
        private_key,
    )?;
    validate_qualification_activation_time(
        &package.trusted_time_policy,
        &package.input.authorization.issued_at,
        &activation.activated_at,
        time::OffsetDateTime::now_utc(),
    )?;
    if activation.time_source != package.trusted_time_policy.time_source {
        return Err(invalid("activation time-source policy mismatch"));
    }
    commit_activation(&mut document, &activation)?;
    candidate.activation = Some(activation);
    candidate.validate_package_bindings(true, Some(&document.anchor))?;
    publish(path, &document, false)?;
    *package = candidate;
    Ok(document.anchor)
}

#[cfg(test)]
mod tests;
