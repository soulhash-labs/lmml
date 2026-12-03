//! Externally pinned preflight trust and detached complete-package signatures.
//!
//! The authority context is loaded from protected operator storage, never from
//! the package being checked. Its activation state hash must be retained outside
//! the mutable anchor store to detect restoration of that store.

use super::anchor::{hex_decode, hex_encode};
use super::*;

/// Operator-managed current authorities, not package-supplied trust claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationPreflightAuthority {
    /// Version of this authority contract (currently 1).
    pub schema_version: u32,
    /// Pinned current runtime authorization root.
    pub runtime_root: ApprovalTrustRoot,
    /// Independently pinned current operator root.
    pub operator_root: ApprovalTrustRoot,
    /// Pinned current CMIO signer, required when CMIO is present.
    pub cmio_root: Option<ApprovalTrustRoot>,
    /// Current protected authorization/revocation state.
    pub authorization_anchor: QualificationAuthorizationAnchor,
    /// Independent operator-root revocation state.
    pub operator_revocation_state_hash: Hash256,
    /// Immutable signed initialization identity.
    pub activation_initialization_hash: Hash256,
    /// Latest committed activation state retained outside the anchor store.
    pub activation_state_hash: Hash256,
}

/// Runtime signer approval of the full unsigned package, not just its authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationPackageSignature {
    /// Signature envelope schema version (currently 1).
    pub schema_version: u32,
    /// Canonical signature domain.
    pub domain: String,
    /// Only Ed25519 is supported in this version.
    pub algorithm: String,
    /// Required signer role.
    pub scope: String,
    /// Approved package payload hash.
    pub package_hash: Hash256,
    /// Runtime signer identity.
    pub key_id: String,
    /// Runtime key fingerprint.
    pub key_fingerprint: Hash256,
    /// Runtime trust-root epoch.
    pub key_epoch: u64,
    /// Detached Ed25519 signature, excluded from its own preimage.
    pub signature_hex: String,
}

const DOMAIN: &str = "LMML/QUALIFICATION-PACKAGE/v1";

fn payload(signature: &QualificationPackageSignature) -> Result<Vec<u8>, SubstrateError> {
    let mut unsigned = signature.clone();
    unsigned.signature_hex.clear();
    let mut bytes = DOMAIN.as_bytes().to_vec();
    bytes.extend(
        serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
    );
    Ok(bytes)
}

/// Sign the complete package identity after signing the runtime authorization.
///
/// No activation is issued and no process or hardware operation is performed.
pub fn sign_qualification_package(
    package: &mut QualificationPackage,
    runtime_root: &ApprovalTrustRoot,
    private_key: &[u8],
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(runtime_root)?;
    if &package.input.trust_root != runtime_root
        || package.package_hash != package.content_hash()?
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    verify_runtime_qualification_authorization(&package.input.authorization, runtime_root)?;
    let pair = Ed25519KeyPair::from_pkcs8(private_key)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)?;
    if hex_encode(pair.public_key().as_ref()) != runtime_root.public_key_hex {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let mut signature = QualificationPackageSignature {
        schema_version: 1,
        domain: DOMAIN.into(),
        algorithm: "ed25519".into(),
        scope: "runtime-authorization".into(),
        package_hash: package.package_hash.clone(),
        key_id: runtime_root.key_id.clone(),
        key_fingerprint: crate::sha256_data(runtime_root.public_key_hex.as_bytes()),
        key_epoch: runtime_root.key_epoch,
        signature_hex: String::new(),
    };
    signature.signature_hex = hex_encode(pair.sign(&payload(&signature)?).as_ref());
    package.runtime_signature = Some(signature);
    Ok(())
}

/// Verify complete-package approval against a root supplied independently.
pub fn verify_qualification_package_signature(
    package: &QualificationPackage,
    root: &ApprovalTrustRoot,
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(root)?;
    let signature = package
        .runtime_signature
        .as_ref()
        .ok_or(SubstrateError::ApprovalSignatureInvalid)?;
    if signature.schema_version != 1
        || signature.domain != DOMAIN
        || signature.algorithm != "ed25519"
        || signature.scope != "runtime-authorization"
        || signature.package_hash != package.package_hash
        || package.package_hash != package.content_hash()?
        || signature.key_id != root.key_id
        || signature.key_epoch != root.key_epoch
        || signature.key_fingerprint != crate::sha256_data(root.public_key_hex.as_bytes())
        || &package.input.trust_root != root
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    UnparsedPublicKey::new(&ED25519, hex_decode(&root.public_key_hex)?)
        .verify(&payload(signature)?, &hex_decode(&signature.signature_hex)?)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)
}

impl QualificationPackage {
    /// Validate against independently provisioned, current authority state.
    ///
    /// This validates signed contracts only. Orchestration must additionally
    /// verify snapshot files and current CMIO evidence before use. Passing this
    /// method is not permission to launch or to issue a serving lease.
    pub fn validate_preflight_with_authority(
        &self,
        authority: &QualificationPreflightAuthority,
        require_activation: bool,
        anchor: Option<&QualificationActivationAnchor>,
    ) -> Result<(), SubstrateError> {
        if authority.schema_version != 1
            || self.input.trust_root != authority.runtime_root
            || self.operator_trust_root != authority.operator_root
            || self.cmio_trust_root != authority.cmio_root
            || self.input.replay_anchor != authority.authorization_anchor
            || self.authorization_anchor_hash != authority.authorization_anchor.state_hash
            || self.revocation_anchor_hash != authority.authorization_anchor.revocation_state_hash
            || self.activation_anchor_hash != authority.activation_initialization_hash
            || authority.operator_revocation_state_hash == zero_hash()
            || authority.activation_state_hash == zero_hash()
        {
            return Err(SubstrateError::ApprovalRollback(
                "package does not match externally pinned current authorities".into(),
            ));
        }
        verify_qualification_package_signature(self, &authority.runtime_root)?;
        crate::validate_qualification_replay(
            &self.input.authorization,
            &authority.authorization_anchor,
        )?;
        if let Some(activation) = &self.activation {
            if activation.revocation_state_hash != authority.operator_revocation_state_hash {
                return Err(SubstrateError::ApprovalRollback(
                    "operator activation revoked".into(),
                ));
            }
        }
        if require_activation || anchor.is_some() {
            let anchor = anchor.ok_or_else(|| {
                SubstrateError::ApprovalRollback("external activation anchor missing".into())
            })?;
            if anchor.state_hash != authority.activation_state_hash
                || anchor.initialization_hash()? != authority.activation_initialization_hash
                || anchor.revocation_state_hash != authority.operator_revocation_state_hash
            {
                return Err(SubstrateError::ApprovalRollback(
                    "activation store restored or authority changed".into(),
                ));
            }
        }
        self.validate_package_bindings(require_activation, anchor)
    }
}

#[cfg(test)]
mod tests;
