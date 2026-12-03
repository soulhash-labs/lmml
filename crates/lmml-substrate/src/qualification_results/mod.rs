//! Bounded, signed post-run evidence for controlled qualification.
//!
//! [`QualificationResultEnvelope`] reuses the authorization receipt policy and
//! header. Verification authenticates evidence, not its scientific validity or
//! production readiness. No launch, activation, or completion gate is advanced.
//! The caller must supply independently trusted run bindings and current anchors.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

use crate::{
    is_receipt_revoked, sha256_data, validate_identifier, validate_qualification_measurement,
    validate_qualification_result_header, verify_revocation_state,
    verify_runtime_qualification_authorization, ApprovalTrustRoot, Hash256,
    QualificationMeasurementEvidence, QualificationMeasurementStatus, QualificationReceiptAnchor,
    QualificationReceiptKind, QualificationResultKind, QualificationResultReceiptHeader,
    RevocationState, RuntimeQualificationAuthorization, SubstrateError, SCHEMA_VERSION,
};

mod persistence;
pub use persistence::*;

/// Maximum canonical envelope size, including its signature (64 KiB).
pub const QUALIFICATION_RESULT_MAX_BYTES: usize = 65_536;
const DOMAIN: &[u8] = b"LMML/QUALIFICATION-RESULT/v1\0";
const SCOPE: &str = "qualification-result";

/// Exact run identity obtained independently of the submitted receipt.
///
/// Callers must supply hashes of real measured live hardware and observed loader
/// evidence for this run, not copies of the authorized hardware target or static
/// loader closure. This module authenticates their binding, not their provenance
/// or compatibility. CMIO admission must already have been independently verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationResultBinding {
    /// Signed authorization's canonical payload hash.
    pub authorization_payload_hash: Hash256,
    /// Immutable qualification package digest.
    pub package_hash: Hash256,
    /// Published and launch-revalidated snapshot digest.
    pub snapshot_hash: Hash256,
    /// Exact configuration digest shared by all four result classes.
    pub configuration_hash: Hash256,
    /// Digest of live hardware evidence captured for this exact run.
    pub live_hardware_evidence_hash: Hash256,
    /// Digest of the loader closure actually observed for this exact run.
    pub observed_loader_closure_hash: Hash256,
    /// Independently confirmed reservation state, required exactly when CMIO is
    /// present and equal to its authorized reservation-state digest. A changed
    /// reservation requires fresh admission; `None` means no CMIO reservation.
    pub reservation_state_hash: Option<Hash256>,
    /// Transaction owning the measured run.
    pub transaction_id: String,
    /// Per-launch identity preventing evidence reuse across launches.
    pub launch_nonce: String,
}

/// Hash-only evidence; raw prompts, outputs, environment and logs are excluded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QualificationResultEvidence {
    /// Attested effective runtime configuration and command evidence.
    Configuration {
        /// Digest of the sanitized command evidence.
        command_hash: Hash256,
    },
    /// Fixture and response digests with explicit measured/unsupported metrics.
    Correctness {
        /// Digest of the exact fixture set.
        fixtures_hash: Hash256,
        /// Digest of the captured outputs, not a claim of correctness.
        outputs_hash: Hash256,
        /// Sorted, unique metric names.
        measurements: Vec<QualificationMeasurementEvidence>,
    },
    /// Memory evidence, including explicit unsupported RAM/VRAM metrics.
    Memory {
        /// Sorted, unique metric names.
        measurements: Vec<QualificationMeasurementEvidence>,
    },
    /// Performance evidence, without interpreting measurements as a pass.
    Performance {
        /// Sorted, unique metric names.
        measurements: Vec<QualificationMeasurementEvidence>,
    },
}

/// Domain-separated Ed25519 envelope for one result class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationResultEnvelope {
    /// Existing receipt contract, including immutable path and sequence.
    pub header: QualificationResultReceiptHeader,
    /// Exact run binding.
    pub binding: QualificationResultBinding,
    /// Class-specific evidence.
    pub evidence: QualificationResultEvidence,
    /// Must be `qualification-result`.
    pub signing_scope: String,
    /// Pinned trust-root epoch.
    pub signer_epoch: u64,
    /// Current externally anchored signed revocation-state hash.
    pub revocation_state_hash: Hash256,
    /// Lowercase hexadecimal Ed25519 signature.
    pub signature_hex: String,
}

/// Independently sourced verification inputs; never populate from the envelope.
pub struct QualificationResultVerification<'a> {
    /// Previously admitted signed authorization, verified again here.
    pub authorization: &'a RuntimeQualificationAuthorization,
    /// Operator-pinned current signer trust root. This bounded slice requires
    /// authorization, result and revocation signatures to use this same root;
    /// delegated or separate result-signing roots are not supported.
    pub trust_root: &'a ApprovalTrustRoot,
    /// External anti-rollback receipt anchor, before this receipt is accepted.
    pub receipt_anchor: &'a QualificationReceiptAnchor,
    /// Expected identity of the actual controlled run.
    pub binding: &'a QualificationResultBinding,
    /// Signed revocation state from the authority.
    pub revocations: &'a RevocationState,
    /// Current revocation digest from protected external state.
    pub current_revocation_hash: &'a Hash256,
}

/// Hash an explicit unsupported marker, distinct from a measured value.
pub fn qualification_unsupported_measurement_hash(
    metric: &str,
    provider: &str,
    reason: &str,
) -> Result<Hash256, SubstrateError> {
    for text in [metric, provider, reason] {
        bounded_text(text)?;
    }
    let mut bytes = b"LMML/QUALIFICATION-UNSUPPORTED/v1\0".to_vec();
    bytes.extend(json(&(metric, provider, reason))?);
    Ok(sha256_data(&bytes))
}

/// Produce canonical compact JSON with fixed struct order and sorted metrics.
///
/// This is a versioned wire encoding, not general-purpose JSON canonicalization.
/// It does not establish trust; call [`verify_qualification_result`] as well.
pub fn qualification_result_json(
    envelope: &QualificationResultEnvelope,
) -> Result<Vec<u8>, SubstrateError> {
    let bytes = json(envelope)?;
    if bytes.len() > QUALIFICATION_RESULT_MAX_BYTES {
        return Err(invalid("result envelope exceeds 64 KiB"));
    }
    Ok(bytes)
}

/// Sign supplied evidence with an operator-held key; never generates keys.
///
/// On failure the original envelope is unchanged. Signing requires the same
/// independently sourced context as verification and does not advance anchors.
pub fn sign_qualification_result(
    envelope: &mut QualificationResultEnvelope,
    context: &QualificationResultVerification<'_>,
    pkcs8_private_key: &[u8],
) -> Result<(), SubstrateError> {
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8_private_key)
        .map_err(|_| invalid("invalid result signing key"))?;
    if encode(pair.public_key().as_ref()) != context.trust_root.public_key_hex {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let mut signed = envelope.clone();
    signed.signing_scope = SCOPE.into();
    signed.signer_epoch = context.trust_root.key_epoch;
    signed.signature_hex.clear();
    signed.header.payload_hash = zero_hash();
    signed.header.payload_hash = sha256_data(&payload(&signed)?);
    signed.signature_hex = encode(pair.sign(&payload(&signed)?).as_ref());
    verify_qualification_result(&signed, context)?;
    *envelope = signed;
    Ok(())
}

/// Verify signature, policy, current revocations, exact bindings and freshness.
///
/// Success authenticates a single receipt only. Unsupported metrics remain
/// unsupported; callers must separately review all required evidence and update
/// protected receipt anchors transactionally. No operational gate is opened.
pub fn verify_qualification_result(
    envelope: &QualificationResultEnvelope,
    context: &QualificationResultVerification<'_>,
) -> Result<(), SubstrateError> {
    qualification_result_json(envelope)?;
    // Guard the existing trust verifier's hexadecimal decoder against non-ASCII.
    decode(&context.trust_root.public_key_hex, 32)?;
    decode(&context.authorization.signature_hex, 64)?;
    decode(&context.revocations.signature_hex, 64)?;
    verify_runtime_qualification_authorization(context.authorization, context.trust_root)?;
    verify_revocation_state(context.revocations, context.trust_root)?;
    validate_qualification_result_header(
        &envelope.header,
        context.authorization,
        context.receipt_anchor,
    )?;
    let policy = &context.authorization.receipt_policy;
    validate_identifier(&envelope.header.receipt_id)?;
    bounded_text(&envelope.header.receipt_id)?;
    bounded_text(&envelope.binding.transaction_id)?;
    bounded_text(&envelope.binding.launch_nonce)?;
    let (kind, measurements) = match &envelope.evidence {
        QualificationResultEvidence::Configuration { command_hash } => {
            valid_hash(command_hash)?;
            (QualificationReceiptKind::Configuration, None)
        }
        QualificationResultEvidence::Correctness {
            fixtures_hash,
            outputs_hash,
            measurements,
        } => {
            valid_hash(fixtures_hash)?;
            valid_hash(outputs_hash)?;
            (QualificationReceiptKind::Correctness, Some(measurements))
        }
        QualificationResultEvidence::Memory { measurements } => {
            (QualificationReceiptKind::Memory, Some(measurements))
        }
        QualificationResultEvidence::Performance { measurements } => {
            (QualificationReceiptKind::Performance, Some(measurements))
        }
    };
    let header_kind = match envelope.header.kind {
        QualificationResultKind::Configuration => QualificationReceiptKind::Configuration,
        QualificationResultKind::Correctness => QualificationReceiptKind::Correctness,
        QualificationResultKind::Memory => QualificationReceiptKind::Memory,
        QualificationResultKind::Performance => QualificationReceiptKind::Performance,
    };
    if kind != header_kind
        || !policy.required_receipts.contains(&kind)
        || !policy
            .required_schema_versions
            .contains(&envelope.header.schema_version)
        || envelope.header.schema_version != SCHEMA_VERSION
        || envelope.binding != *context.binding
        || envelope.binding.authorization_payload_hash
            != context.authorization.canonical_payload_hash
        || envelope.binding.reservation_state_hash.as_ref()
            != context
                .authorization
                .cmio
                .as_ref()
                .map(|cmio| &cmio.reservation_state_hash)
        || envelope.signing_scope != SCOPE
        || envelope.header.signer_key_id != context.trust_root.key_id
        || envelope.signer_epoch != context.trust_root.key_epoch
        || envelope.revocation_state_hash != *context.current_revocation_hash
        || context.revocations.state_hash != *context.current_revocation_hash
        || context.authorization.revocation_state_hash != *context.current_revocation_hash
        || is_receipt_revoked(context.revocations, &envelope.header.receipt_id)
        || is_receipt_revoked(context.revocations, &envelope.header.authorization_id)
    {
        return Err(invalid(
            "result policy, run binding, signer, or revocation mismatch",
        ));
    }
    for hash in [
        &envelope.binding.authorization_payload_hash,
        &envelope.binding.package_hash,
        &envelope.binding.snapshot_hash,
        &envelope.binding.configuration_hash,
        &envelope.binding.live_hardware_evidence_hash,
        &envelope.binding.observed_loader_closure_hash,
        &context.receipt_anchor.state_hash,
        context.current_revocation_hash,
    ] {
        valid_hash(hash)?;
    }
    if let Some(hash) = &envelope.binding.reservation_state_hash {
        valid_hash(hash)?;
    }
    if !policy.storage_root.is_absolute()
        || policy
            .storage_root
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
        || envelope.header.storage_path
            != policy
                .storage_root
                .join(format!("{}.json", envelope.header.receipt_id))
    {
        return Err(invalid(
            "result path is outside its exact policy destination",
        ));
    }
    if let Some(measurements) = measurements {
        if measurements.is_empty() || measurements.len() > 64 {
            return Err(invalid(
                "result requires between 1 and 64 explicit measurements",
            ));
        }
        let mut names = BTreeSet::new();
        let mut previous: Option<&str> = None;
        for measurement in measurements {
            validate_qualification_measurement(measurement)?;
            bounded_text(&measurement.metric)?;
            bounded_text(&measurement.provider)?;
            valid_hash(&measurement.value_hash)?;
            if !names.insert(&measurement.metric)
                || previous.is_some_and(|name| name >= measurement.metric.as_str())
            {
                return Err(invalid("measurement names must be unique and sorted"));
            }
            previous = Some(&measurement.metric);
            match measurement.status {
                QualificationMeasurementStatus::Measured => {
                    if measurement.reason.is_some() {
                        return Err(invalid(
                            "measured evidence cannot carry an unsupported reason",
                        ));
                    }
                }
                QualificationMeasurementStatus::Unsupported => {
                    let reason = measurement
                        .reason
                        .as_deref()
                        .ok_or_else(|| invalid("unsupported reason missing"))?;
                    if measurement.value_hash
                        != qualification_unsupported_measurement_hash(
                            &measurement.metric,
                            &measurement.provider,
                            reason,
                        )?
                    {
                        return Err(invalid("unsupported marker hash mismatch"));
                    }
                }
            }
        }
    }
    let mut unsigned = envelope.clone();
    unsigned.header.payload_hash = zero_hash();
    if envelope.header.payload_hash != sha256_data(&payload(&unsigned)?) {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    UnparsedPublicKey::new(&ED25519, decode(&context.trust_root.public_key_hex, 32)?)
        .verify(&payload(envelope)?, &decode(&envelope.signature_hex, 64)?)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)
}

fn payload(envelope: &QualificationResultEnvelope) -> Result<Vec<u8>, SubstrateError> {
    let mut unsigned = envelope.clone();
    unsigned.signature_hex.clear();
    let mut bytes = DOMAIN.to_vec();
    bytes.extend(qualification_result_json(&unsigned)?);
    Ok(bytes)
}

fn json(value: &impl Serialize) -> Result<Vec<u8>, SubstrateError> {
    serde_json::to_vec(value).map_err(|error| invalid(&error.to_string()))
}

fn invalid(message: &str) -> SubstrateError {
    SubstrateError::InvalidApprovalContract(message.into())
}

fn bounded_text(text: &str) -> Result<(), SubstrateError> {
    if text.trim().is_empty() || text.len() > 512 || text.chars().any(char::is_control) {
        return Err(invalid(
            "result text must be nonempty, control-free and at most 512 bytes",
        ));
    }
    Ok(())
}

fn valid_hash(hash: &Hash256) -> Result<(), SubstrateError> {
    decode(&hash.0, 32)?;
    if *hash == zero_hash() {
        return Err(invalid("missing result digest"));
    }
    Ok(())
}

fn zero_hash() -> Hash256 {
    Hash256("0".repeat(64))
}

fn encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode(text: &str, length: usize) -> Result<Vec<u8>, SubstrateError> {
    if text.len() != length * 2
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid(
            "invalid lowercase hexadecimal result signature or digest",
        ));
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let digit = |b: u8| if b <= b'9' { b - b'0' } else { b - b'a' + 10 };
            Ok(digit(pair[0]) * 16 + digit(pair[1]))
        })
        .collect()
}

#[cfg(test)]
mod tests;
