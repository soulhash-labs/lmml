//! Signed authorization for controlled runtime qualification.
//!
//! This contract selects one exact artifact and runtime binary for evidence
//! collection. It is deliberately separate from production runtime
//! qualification and cannot enable CMIO scheduling by itself.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use ring::signature::{Ed25519KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

use crate::{
    validate_approval_trust_root, ArtifactManifest, Hash256, ModelRepresentation, SubstrateError,
    SubstrateManifest, SCHEMA_VERSION,
};

const QUALIFICATION_DOMAIN: &str = "lmml-runtime-qualification-v1";

/// Receipt classes required before a controlled qualification can be reviewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualificationReceiptKind {
    /// Exact runtime configuration and command evidence.
    Configuration,
    /// Deterministic request/output correctness evidence.
    Correctness,
    /// Observed RAM and VRAM usage evidence.
    Memory,
    /// Timed prompt and generation measurements.
    Performance,
}

/// Policy describing the evidence required for one controlled run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationReceiptPolicy {
    /// Policy schema version.
    pub schema_version: u32,
    /// Policy identifier reviewed by the operator.
    pub policy_id: String,
    /// Receipt classes that must be signed and present.
    pub required_receipts: BTreeSet<QualificationReceiptKind>,
    /// Trust-root key authorized to sign the evidence.
    pub signing_key_id: String,
}

/// Signed authorization for a single controlled runtime qualification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeQualificationAuthorization {
    /// Contract schema version.
    pub schema_version: u32,
    /// Stable authorization identifier.
    pub authorization_id: String,
    /// Conceptual model lineage selected by the operator.
    pub model_lineage_id: String,
    /// Exact derived artifact selected for the run.
    pub artifact_id: String,
    /// Exact artifact payload digest.
    pub artifact_hash: Hash256,
    /// Canonical Safetensors manifest digest.
    pub canonical_manifest_hash: Hash256,
    /// Tokenizer asset digest from the canonical manifest.
    pub tokenizer_hash: Hash256,
    /// Exact runtime executable digest.
    pub runtime_executable_hash: Hash256,
    /// Backend selected for the controlled run.
    pub backend: String,
    /// Backend version or source revision.
    pub backend_version: String,
    /// Evidence policy that must be satisfied before review.
    pub receipt_policy: QualificationReceiptPolicy,
    /// Human/operator reviewer identity.
    pub reviewer_id: String,
    /// Trust-root key identity used to sign this authorization.
    pub signing_key_id: String,
    /// Monotonic authorization sequence.
    pub sequence: u64,
    /// RFC3339 issuance timestamp.
    pub issued_at: String,
    /// Ed25519 signature over the domain-separated authorization payload.
    pub signature_hex: String,
}

/// Validate that an authorization names the exact imported substrate and artifact.
pub fn validate_runtime_qualification_target(
    authorization: &RuntimeQualificationAuthorization,
    substrate: &SubstrateManifest,
    artifact: &ArtifactManifest,
) -> Result<(), SubstrateError> {
    validate_authorization_fields(authorization)?;
    if artifact.artifact.representation != ModelRepresentation::Gguf {
        return Err(SubstrateError::InvalidApprovalContract(
            "controlled qualification requires a GGUF artifact".into(),
        ));
    }
    if authorization.model_lineage_id != substrate.model.lineage_id
        || authorization.model_lineage_id != artifact.artifact.model_lineage_id
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification lineage does not match substrate and artifact".into(),
        ));
    }
    if authorization.artifact_id != artifact.artifact.artifact_id
        || authorization.artifact_hash != artifact.output_hash
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification artifact identity does not match artifact manifest".into(),
        ));
    }
    if authorization.canonical_manifest_hash != substrate.model.canonical_manifest_hash
        || authorization.tokenizer_hash != substrate.tokenizer_hash
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification substrate identity does not match canonical manifest".into(),
        ));
    }
    if !artifact
        .source_hashes
        .contains(&authorization.canonical_manifest_hash)
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "artifact is not derived from the authorized canonical manifest".into(),
        ));
    }
    Ok(())
}

/// Sign a controlled qualification authorization with an operator key.
pub fn sign_runtime_qualification_authorization(
    authorization: &mut RuntimeQualificationAuthorization,
    pkcs8_private_key: &[u8],
) -> Result<(), SubstrateError> {
    validate_authorization_fields(authorization)?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8_private_key)
        .map_err(|_| SubstrateError::InvalidApprovalContract("invalid signing key".into()))?;
    authorization.signature_hex =
        hex_encode(pair.sign(&authorization_payload(authorization)?).as_ref());
    Ok(())
}

/// Verify a controlled qualification authorization against the pinned trust root.
pub fn verify_runtime_qualification_authorization(
    authorization: &RuntimeQualificationAuthorization,
    trust_root: &crate::ApprovalTrustRoot,
) -> Result<(), SubstrateError> {
    validate_authorization_fields(authorization)?;
    validate_approval_trust_root(trust_root)?;
    if authorization.signature_hex.is_empty()
        || authorization.signing_key_id != trust_root.key_id
        || authorization.receipt_policy.signing_key_id != trust_root.key_id
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let public_key = hex_decode(&trust_root.public_key_hex)?;
    let signature = hex_decode(&authorization.signature_hex)?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&authorization_payload(authorization)?, &signature)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)
}

/// Store an authorization without replacing an existing authorization ID.
pub fn store_runtime_qualification_authorization(
    root: impl AsRef<Path>,
    authorization: &RuntimeQualificationAuthorization,
    trust_root: &crate::ApprovalTrustRoot,
) -> Result<PathBuf, SubstrateError> {
    verify_runtime_qualification_authorization(authorization, trust_root)?;
    fs::create_dir_all(root.as_ref()).map_err(|source| SubstrateError::Io {
        path: root.as_ref().to_path_buf(),
        source,
    })?;
    let path = root
        .as_ref()
        .join(format!("{}.json", authorization.authorization_id));
    let payload = serde_json::to_vec_pretty(authorization)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|source| SubstrateError::Io {
            path: path.clone(),
            source,
        })?;
    use std::io::Write;
    let mut file = file;
    file.write_all(&payload)
        .map_err(|source| SubstrateError::Io {
            path: path.clone(),
            source,
        })?;
    file.sync_all().map_err(|source| SubstrateError::Io {
        path: path.clone(),
        source,
    })?;
    Ok(path)
}

fn validate_authorization_fields(
    authorization: &RuntimeQualificationAuthorization,
) -> Result<(), SubstrateError> {
    if authorization.schema_version != SCHEMA_VERSION
        || authorization.receipt_policy.schema_version != SCHEMA_VERSION
        || authorization.authorization_id.trim().is_empty()
        || authorization.model_lineage_id.trim().is_empty()
        || authorization.artifact_id.trim().is_empty()
        || authorization.backend.trim().is_empty()
        || authorization.backend_version.trim().is_empty()
        || authorization.reviewer_id.trim().is_empty()
        || authorization.signing_key_id.trim().is_empty()
        || authorization.receipt_policy.policy_id.trim().is_empty()
        || authorization
            .receipt_policy
            .signing_key_id
            .trim()
            .is_empty()
        || authorization.receipt_policy.required_receipts.is_empty()
        || authorization.issued_at.trim().is_empty()
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "incomplete runtime qualification authorization".into(),
        ));
    }
    Ok(())
}

fn authorization_payload(
    authorization: &RuntimeQualificationAuthorization,
) -> Result<Vec<u8>, SubstrateError> {
    let mut unsigned = authorization.clone();
    unsigned.signature_hex.clear();
    let body = serde_json::to_vec(&unsigned)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    let mut payload = QUALIFICATION_DOMAIN.as_bytes().to_vec();
    payload.push(0);
    payload.extend(body);
    Ok(payload)
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_decode(value: &str) -> Result<Vec<u8>, SubstrateError> {
    if !value.len().is_multiple_of(2) {
        return Err(SubstrateError::InvalidApprovalContract(
            "invalid hex".into(),
        ));
    }
    (0..value.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&value[index..index + 2], 16)
                .map_err(|_| SubstrateError::InvalidApprovalContract("invalid hex".into()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authorization(key_id: &str) -> RuntimeQualificationAuthorization {
        let required_receipts = [
            QualificationReceiptKind::Configuration,
            QualificationReceiptKind::Correctness,
            QualificationReceiptKind::Memory,
            QualificationReceiptKind::Performance,
        ]
        .into_iter()
        .collect();
        RuntimeQualificationAuthorization {
            schema_version: SCHEMA_VERSION,
            authorization_id: "qual-qwen38-test".into(),
            model_lineage_id: "qwen38-27b".into(),
            artifact_id: "qwen38-27b-q4_k_m".into(),
            artifact_hash: Hash256::parse("a".repeat(64)).expect("hash"),
            canonical_manifest_hash: Hash256::parse("b".repeat(64)).expect("hash"),
            tokenizer_hash: Hash256::parse("c".repeat(64)).expect("hash"),
            runtime_executable_hash: Hash256::parse("d".repeat(64)).expect("hash"),
            backend: "llama.cpp".into(),
            backend_version: "aa631e03".into(),
            receipt_policy: QualificationReceiptPolicy {
                schema_version: SCHEMA_VERSION,
                policy_id: "controlled-runtime-v1".into(),
                required_receipts,
                signing_key_id: key_id.into(),
            },
            reviewer_id: "operator".into(),
            signing_key_id: key_id.into(),
            sequence: 1,
            issued_at: "2026-12-02T00:00:00Z".into(),
            signature_hex: String::new(),
        }
    }

    #[test]
    fn signed_authorization_requires_matching_trust_root() {
        let (root, private_key) =
            crate::generate_approval_trust_root("qualification-key").expect("root");
        let mut authorization = authorization(&root.key_id);
        sign_runtime_qualification_authorization(&mut authorization, &private_key).expect("sign");
        verify_runtime_qualification_authorization(&authorization, &root).expect("verify");

        authorization.artifact_hash = Hash256::parse("e".repeat(64)).expect("hash");
        assert!(matches!(
            verify_runtime_qualification_authorization(&authorization, &root),
            Err(SubstrateError::ApprovalSignatureInvalid)
        ));
    }

    #[test]
    fn incomplete_policy_cannot_be_signed() {
        let (root, private_key) =
            crate::generate_approval_trust_root("qualification-key").expect("root");
        let mut authorization = authorization(&root.key_id);
        authorization.receipt_policy.required_receipts.clear();
        assert!(
            sign_runtime_qualification_authorization(&mut authorization, &private_key).is_err()
        );
    }
}
