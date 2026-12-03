//! Signed authorization for controlled runtime qualification.
//!
//! This contract selects one exact artifact and runtime binary for evidence
//! collection. It is deliberately separate from production runtime
//! qualification and cannot enable CMIO scheduling by itself.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

use crate::{
    validate_approval_trust_root, ArtifactManifest, Hash256, ModelRepresentation, SubstrateError,
    SubstrateManifest, SCHEMA_VERSION,
};

const QUALIFICATION_DOMAIN: &str = "lmml-runtime-qualification-v1";

mod input_verification;
pub use input_verification::*;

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
    /// Required receipt schema versions by receipt class.
    pub required_schema_versions: BTreeSet<u32>,
    /// Immutable root for signed result receipts.
    pub storage_root: PathBuf,
    /// Authorization sequence all result receipts must share.
    pub shared_authorization_sequence: u64,
}

/// One resolved dynamic-loader dependency bound to a path and digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoaderLibraryEvidence {
    /// Canonical path returned by the loader inspection.
    pub path: PathBuf,
    /// SHA-256 of the resolved library bytes.
    pub sha256: Hash256,
    /// Loader evidence source, such as `ldd`.
    pub source: String,
}

/// Model facts required for compatibility admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationModelCompatibility {
    /// Hash of the actual architecture fingerprint.
    pub architecture_fingerprint_hash: Hash256,
    /// Hash of parsed GGUF metadata.
    pub gguf_metadata_hash: Hash256,
    /// Canonical tokenizer manifest hash.
    pub tokenizer_hash: Hash256,
    /// Special-token identity hash.
    pub special_tokens_hash: Hash256,
    /// Source used to establish the measured context limit.
    pub context_limit_source: String,
}

/// Freshness-bound hardware evidence for one controlled run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationHardwareEvidence {
    /// Stable hardware fingerprint.
    pub fingerprint_hash: Hash256,
    /// RFC3339 probe timestamp.
    pub probed_at: String,
    /// Maximum age accepted at launch.
    pub max_age_seconds: u64,
    /// Driver/runtime identity used by the probe.
    pub driver_runtime_hash: Hash256,
}

/// Typed policy reference used by the runtime boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationPolicyReference {
    /// Versioned policy identifier.
    pub policy_id: String,
    /// Immutable policy content hash.
    pub policy_hash: Hash256,
}

/// Versioned clock policy used for operator activation timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationTrustedTimePolicy {
    /// Policy schema version.
    pub schema_version: u32,
    /// Stable policy identity.
    pub policy_id: String,
    /// Trusted timestamp source identifier.
    pub time_source: String,
    /// Maximum accepted local clock skew.
    pub max_clock_skew_seconds: u64,
    /// Maximum age of an activation at preflight.
    pub max_activation_age_seconds: u64,
    /// Hash of the policy's canonical content.
    pub policy_hash: Hash256,
}

/// Validate a trusted-time policy before it can authorize activation.
pub fn validate_qualification_time_policy(
    policy: &QualificationTrustedTimePolicy,
) -> Result<(), SubstrateError> {
    if policy.schema_version != SCHEMA_VERSION
        || policy.policy_id.trim().is_empty()
        || policy.time_source.trim().is_empty()
        || policy.max_clock_skew_seconds == 0
        || policy.max_activation_age_seconds == 0
        || policy.policy_hash == zero_hash()
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "trusted-time policy is incomplete".into(),
        ));
    }
    let mut unsigned = policy.clone();
    unsigned.policy_hash = zero_hash();
    let payload = serde_json::to_vec(&unsigned)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    if policy.policy_hash != crate::sha256_data(&payload) {
        return Err(SubstrateError::InvalidApprovalContract(
            "trusted-time policy hash is invalid".into(),
        ));
    }
    Ok(())
}

/// Validate activation age and clock skew against a trusted observation time.
pub fn validate_qualification_activation_time(
    policy: &QualificationTrustedTimePolicy,
    issued_at: &str,
    activated_at: &str,
    now: OffsetDateTime,
) -> Result<(), SubstrateError> {
    validate_qualification_time_policy(policy)?;
    let issued = OffsetDateTime::parse(issued_at, &Rfc3339).map_err(|_| {
        SubstrateError::InvalidApprovalContract("authorization timestamp is invalid".into())
    })?;
    let activated = OffsetDateTime::parse(activated_at, &Rfc3339).map_err(|_| {
        SubstrateError::InvalidApprovalContract("activation timestamp is invalid".into())
    })?;
    let skew = i128::from(policy.max_clock_skew_seconds) * 1_000_000_000;
    if (activated - now).whole_nanoseconds() > skew
        || (issued - now).whole_nanoseconds() > skew
        || (issued - activated).whole_nanoseconds() > skew
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification timestamp exceeds trusted clock-skew policy".into(),
        ));
    }
    let age = now - activated;
    if age.whole_nanoseconds() > i128::from(policy.max_activation_age_seconds) * 1_000_000_000 {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification activation exceeds trusted age policy".into(),
        ));
    }
    Ok(())
}

/// Secret-handling policy for captured runtime inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationSecretPolicy {
    /// Versioned policy reference.
    pub policy: QualificationPolicyReference,
    /// Hash of the allowlisted environment-key policy, never secret values.
    pub environment_policy_hash: Hash256,
    /// Indicates that argv/template/environment scans are mandatory.
    pub reject_secret_material: bool,
}

/// Optional CMIO binding for a scheduled qualification request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationCmioBinding {
    /// Binding schema version.
    pub schema_version: u32,
    /// Placement plan selected by CMIO.
    pub placement_plan_id: String,
    /// Immutable placement plan hash.
    pub placement_plan_hash: Hash256,
    /// Atomic reservation held for the run.
    pub reservation_id: String,
    /// Reservation state hash at admission.
    pub reservation_state_hash: Hash256,
    /// Resource snapshot hash used for admission.
    pub resource_snapshot_hash: Hash256,
    /// Artifact hash bound by the admission receipt.
    pub artifact_hash: Hash256,
    /// Runtime hash bound by the admission receipt.
    pub runtime_hash: Hash256,
    /// Hardware target hash bound by the admission receipt.
    pub hardware_target_hash: Hash256,
    /// RFC3339 reservation expiry.
    pub expires_at: String,
    /// Signed resource-admission receipt identity.
    pub resource_admission_receipt_id: String,
    /// CMIO signer key identity.
    pub signer_key_id: String,
    /// CMIO signer public-key fingerprint.
    pub signer_fingerprint: Hash256,
    /// CMIO key epoch covered by the admission signature.
    pub signer_epoch: u64,
    /// Authorized signing scope covered by the admission signature.
    pub signing_scope: String,
    /// Current CMIO revocation-state identity covered by the signature.
    pub revocation_state_hash: Hash256,
    /// CMIO receipt schema identity.
    pub receipt_schema: String,
    /// Domain-separated payload hash.
    pub canonical_payload_hash: Hash256,
    /// Detached Ed25519 signature over the binding.
    pub signature_hex: String,
}

/// Verify a signed CMIO admission binding without contacting CMIO.
pub fn verify_qualification_cmio_binding(
    binding: &QualificationCmioBinding,
    trust_root: &crate::ApprovalTrustRoot,
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(trust_root)?;
    if binding.schema_version != SCHEMA_VERSION
        || binding.placement_plan_id.trim().is_empty()
        || binding.reservation_id.trim().is_empty()
        || binding.resource_admission_receipt_id.trim().is_empty()
        || binding.signer_key_id != trust_root.key_id
        || binding.signer_fingerprint != crate::sha256_data(trust_root.public_key_hex.as_bytes())
        || binding.signer_epoch != trust_root.key_epoch
        || binding.signing_scope != "cmio_admission"
        || binding.revocation_state_hash == zero_hash()
        || binding.receipt_schema != "cmio-admission-v1"
        || OffsetDateTime::parse(&binding.expires_at, &Rfc3339).is_err()
        || binding.signature_hex.trim().is_empty()
        || binding.canonical_payload_hash == zero_hash()
        || [
            &binding.placement_plan_hash,
            &binding.reservation_state_hash,
            &binding.resource_snapshot_hash,
            &binding.artifact_hash,
            &binding.runtime_hash,
            &binding.hardware_target_hash,
        ]
        .iter()
        .any(|hash| **hash == zero_hash())
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "CMIO admission binding is incomplete".into(),
        ));
    }
    let mut unsigned = binding.clone();
    unsigned.signature_hex.clear();
    unsigned.canonical_payload_hash = zero_hash();
    let payload = cmio_binding_payload(&unsigned)?;
    if binding.canonical_payload_hash != crate::sha256_data(&payload) {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let public_key = hex_decode(&trust_root.public_key_hex)?;
    let signature = hex_decode(&binding.signature_hex)?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&cmio_binding_payload(binding)?, &signature)
        .map_err(|_| SubstrateError::ApprovalSignatureInvalid)
}

/// Sign a CMIO admission binding with the protected CMIO signer key.
pub fn sign_qualification_cmio_binding(
    binding: &mut QualificationCmioBinding,
    trust_root: &crate::ApprovalTrustRoot,
    pkcs8_private_key: &[u8],
) -> Result<(), SubstrateError> {
    validate_approval_trust_root(trust_root)?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8_private_key)
        .map_err(|_| SubstrateError::InvalidApprovalContract("invalid CMIO signing key".into()))?;
    let fingerprint = crate::sha256_data(hex_encode(pair.public_key().as_ref()).as_bytes());
    let expected = crate::sha256_data(trust_root.public_key_hex.as_bytes());
    if fingerprint != expected {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    binding.signer_key_id = trust_root.key_id.clone();
    binding.signer_fingerprint = expected;
    binding.signer_epoch = trust_root.key_epoch;
    binding.signing_scope = "cmio_admission".into();
    if binding.revocation_state_hash == zero_hash() {
        return Err(SubstrateError::InvalidApprovalContract(
            "CMIO revocation state is missing".into(),
        ));
    }
    binding.signature_hex.clear();
    let mut unsigned = binding.clone();
    unsigned.canonical_payload_hash = zero_hash();
    binding.canonical_payload_hash = crate::sha256_data(&cmio_binding_payload(&unsigned)?);
    binding.signature_hex = hex_encode(pair.sign(&cmio_binding_payload(binding)?).as_ref());
    Ok(())
}

fn cmio_binding_payload(binding: &QualificationCmioBinding) -> Result<Vec<u8>, SubstrateError> {
    let mut unsigned = binding.clone();
    unsigned.signature_hex.clear();
    let mut payload = b"LMML/CMIO-ADMISSION/v1".to_vec();
    payload.extend(
        serde_json::to_vec(&unsigned)
            .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?,
    );
    Ok(payload)
}

/// Identity recorded when the attested runtime process starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationProcessIdentity {
    /// Per-launch nonce that prevents PID reuse from being accepted.
    pub launch_nonce: String,
    /// Operating-system process identifier.
    pub pid: u32,
    /// Process start time from the operating system.
    pub process_start_time: String,
    /// Hash of the executable actually launched.
    pub executable_hash: Hash256,
    /// Hash of the immutable qualification package.
    pub package_hash: Hash256,
    /// Transaction that owns the process.
    pub transaction_id: String,
}

/// Validate the fields required to associate a process with a transaction.
pub fn validate_qualification_process_identity(
    identity: &QualificationProcessIdentity,
) -> Result<(), SubstrateError> {
    if identity.launch_nonce.trim().is_empty()
        || identity.pid == 0
        || identity.process_start_time.trim().is_empty()
        || identity.executable_hash == zero_hash()
        || identity.package_hash == zero_hash()
        || identity.transaction_id.trim().is_empty()
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification process identity is incomplete".into(),
        ));
    }
    Ok(())
}

/// Durable identity shared by gateway activation and lease binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationActivationBinding {
    /// Journal operation that coordinates activation.
    pub operation_id: String,
    /// Monotonic activation epoch.
    pub epoch: u64,
    /// Immutable qualification package hash.
    pub package_hash: Hash256,
    /// Stable gateway identity.
    pub gateway_id: String,
    /// Runtime lease identity.
    pub lease_id: String,
    /// Exact reserved resource identity; legacy incomplete bindings fail closed.
    pub reservation_id: String,
    /// Runtime authorization identity, not only its sequence.
    pub authorization_id: String,
    /// Authorization sequence shared by both surfaces.
    pub authorization_sequence: u64,
}

/// Validate gateway/lease activation identity before serving is enabled.
pub fn validate_qualification_activation_binding(
    binding: &QualificationActivationBinding,
) -> Result<(), SubstrateError> {
    if binding.operation_id.trim().is_empty()
        || binding.epoch == 0
        || binding.package_hash == zero_hash()
        || binding.gateway_id.trim().is_empty()
        || binding.lease_id.trim().is_empty()
        || binding.reservation_id.trim().is_empty()
        || binding.authorization_id.trim().is_empty()
        || binding.authorization_sequence == 0
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification activation binding is incomplete".into(),
        ));
    }
    Ok(())
}

/// Status of one measured qualification metric.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualificationMeasurementStatus {
    /// The provider returned a measured value.
    Measured,
    /// The provider cannot expose this metric; review policy decides whether
    /// that is acceptable.
    Unsupported,
}

/// Signed evidence for a measured or unavailable qualification metric.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationMeasurementEvidence {
    /// Metric name, such as `logits`, `vram`, or `peak_rss`.
    pub metric: String,
    /// Measurement status.
    pub status: QualificationMeasurementStatus,
    /// Provider identity and version.
    pub provider: String,
    /// Reason required when status is unsupported.
    pub reason: Option<String>,
    /// Hash of the measured value or a canonical unsupported marker.
    pub value_hash: Hash256,
}

/// Validate explicit unsupported-metric evidence without treating it as a pass.
pub fn validate_qualification_measurement(
    evidence: &QualificationMeasurementEvidence,
) -> Result<(), SubstrateError> {
    if evidence.metric.trim().is_empty()
        || evidence.provider.trim().is_empty()
        || evidence.value_hash == zero_hash()
        || (matches!(evidence.status, QualificationMeasurementStatus::Unsupported)
            && evidence.reason.as_deref().is_none_or(str::is_empty))
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification measurement evidence is incomplete".into(),
        ));
    }
    Ok(())
}

/// Immutable identity for a private qualification deployment snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationSnapshotIdentity {
    /// Contract schema version.
    pub schema_version: u32,
    /// Stable snapshot identifier.
    pub snapshot_id: String,
    /// Hashes of all source inputs copied into the snapshot.
    pub source_hashes: Vec<Hash256>,
    /// Hash of the atomically published snapshot inventory.
    pub published_hash: Hash256,
    /// Hash of the launch-time revalidation inventory.
    pub launch_hash: Hash256,
}

/// Compute the deterministic identity of a loader dependency closure.
pub fn loader_closure_hash(closure: &[LoaderLibraryEvidence]) -> Result<Hash256, SubstrateError> {
    if closure.is_empty()
        || closure
            .iter()
            .any(|entry| entry.path.as_os_str().is_empty() || entry.source.trim().is_empty())
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "loader closure is incomplete".into(),
        ));
    }
    let mut ordered = closure.to_vec();
    ordered.sort_by(|left, right| left.path.cmp(&right.path));
    let payload = serde_json::to_vec(&ordered)
        .map_err(|error| SubstrateError::InvalidApprovalContract(error.to_string()))?;
    Ok(crate::sha256_data(&payload))
}

/// Validate that snapshot publication and launch revalidation agree.
pub fn validate_qualification_snapshot(
    snapshot: &QualificationSnapshotIdentity,
) -> Result<(), SubstrateError> {
    if snapshot.schema_version != SCHEMA_VERSION
        || snapshot.snapshot_id.trim().is_empty()
        || snapshot.source_hashes.is_empty()
        || snapshot.published_hash != snapshot.launch_hash
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification snapshot identity is incomplete or changed".into(),
        ));
    }
    Ok(())
}

/// Signed result classes emitted after an authorized controlled run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualificationResultKind {
    /// Configuration and deployment evidence.
    Configuration,
    /// Correctness fixture and output evidence.
    Correctness,
    /// Memory and resource measurements.
    Memory,
    /// Performance measurements.
    Performance,
}

/// Common signed header for a post-run result receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationResultReceiptHeader {
    /// Receipt schema version.
    pub schema_version: u32,
    /// Stable receipt identifier.
    pub receipt_id: String,
    /// Receipt class.
    pub kind: QualificationResultKind,
    /// Authorization that permitted the run.
    pub authorization_id: String,
    /// Shared authorization sequence.
    pub authorization_sequence: u64,
    /// Authorized signer key identity.
    pub signer_key_id: String,
    /// Immutable storage path for the receipt.
    pub storage_path: PathBuf,
    /// Hash of the canonical receipt payload.
    pub payload_hash: Hash256,
    /// Monotonic receipt sequence.
    pub sequence: u64,
}

/// External anti-rollback state for result receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationReceiptAnchor {
    /// Contract schema version.
    pub schema_version: u32,
    /// Highest accepted receipt sequence.
    pub highest_sequence: u64,
    /// Canonical state hash maintained outside the receipt.
    pub state_hash: Hash256,
}

/// Validate a result header against its authorization and external anchor.
pub fn validate_qualification_result_header(
    header: &QualificationResultReceiptHeader,
    authorization: &RuntimeQualificationAuthorization,
    anchor: &QualificationReceiptAnchor,
) -> Result<(), SubstrateError> {
    if header.schema_version != SCHEMA_VERSION
        || header.receipt_id.trim().is_empty()
        || header.authorization_id != authorization.authorization_id
        || header.authorization_sequence != authorization.sequence
        || header.signer_key_id != authorization.receipt_policy.signing_key_id
        || header.storage_path.as_os_str().is_empty()
        || header.payload_hash == zero_hash()
        || header.sequence <= anchor.highest_sequence
        || anchor.schema_version != SCHEMA_VERSION
        || anchor.state_hash == zero_hash()
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification result receipt is unbound, stale, or incomplete".into(),
        ));
    }
    Ok(())
}

/// Outcome of scanning a launch input for secret material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationSecretScan {
    /// Versioned policy reference.
    pub policy: QualificationPolicyReference,
    /// Hashes of scanned input categories; values are never stored.
    pub scanned_inputs: BTreeMap<String, Hash256>,
    /// Number of values redacted before persistence.
    pub redacted_values: u64,
    /// Whether the scan passed without unredacted secret material.
    pub passed: bool,
}

/// Validate secret-scan evidence before any captured data is persisted.
pub fn validate_secret_scan(scan: &QualificationSecretScan) -> Result<(), SubstrateError> {
    let required = [
        "argv",
        "template",
        "environment",
        "logs",
        "crash_output",
        "snapshot",
    ];
    if scan.policy.policy_id.trim().is_empty()
        || scan.scanned_inputs.keys().any(|key| key.trim().is_empty())
        || required
            .iter()
            .any(|key| !scan.scanned_inputs.contains_key(*key))
        || !scan.passed
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "secret scan is missing, failed, or incomplete".into(),
        ));
    }
    Ok(())
}

/// Ordered CMIO transaction states for a controlled qualification run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualificationTransactionState {
    Created,
    Reserved,
    AuthorizationBound,
    LaunchPending,
    SimulationVerified,
    SimulationLeaseBound,
    Released,
    Revoked,
    Expired,
    QuarantineFailed,
    OperatorActivated,
    ProcessStarted,
    RuntimeVerified,
    GatewayActivationIntent,
    GatewayActivated,
    LeaseBound,
    ActivationCommitted,
}

/// Validate one forward or rollback transaction transition.
pub fn validate_qualification_transition(
    from: Option<QualificationTransactionState>,
    to: QualificationTransactionState,
) -> Result<(), SubstrateError> {
    let valid = matches!(
        (from, to),
        (None, QualificationTransactionState::Created)
            | (
                Some(QualificationTransactionState::Created),
                QualificationTransactionState::Reserved,
            )
            | (
                Some(QualificationTransactionState::Created),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::Reserved),
                QualificationTransactionState::AuthorizationBound,
            )
            | (
                Some(QualificationTransactionState::AuthorizationBound),
                QualificationTransactionState::LaunchPending,
            )
            | (
                Some(QualificationTransactionState::LaunchPending),
                QualificationTransactionState::SimulationVerified,
            )
            | (
                Some(QualificationTransactionState::SimulationVerified),
                QualificationTransactionState::SimulationLeaseBound,
            )
            | (
                Some(QualificationTransactionState::Reserved),
                QualificationTransactionState::Expired,
            )
            | (
                Some(QualificationTransactionState::AuthorizationBound),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::LaunchPending),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::SimulationVerified),
                QualificationTransactionState::Released,
            )
            | (
                Some(QualificationTransactionState::SimulationVerified),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::SimulationLeaseBound),
                QualificationTransactionState::Released,
            )
            | (
                Some(QualificationTransactionState::SimulationLeaseBound),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::LaunchPending),
                QualificationTransactionState::OperatorActivated,
            )
            | (
                Some(QualificationTransactionState::OperatorActivated),
                QualificationTransactionState::ProcessStarted,
            )
            | (
                Some(QualificationTransactionState::ProcessStarted),
                QualificationTransactionState::RuntimeVerified,
            )
            | (
                Some(QualificationTransactionState::RuntimeVerified),
                QualificationTransactionState::GatewayActivationIntent,
            )
            | (
                Some(QualificationTransactionState::GatewayActivationIntent),
                QualificationTransactionState::GatewayActivated,
            )
            | (
                Some(QualificationTransactionState::GatewayActivated),
                QualificationTransactionState::LeaseBound,
            )
            | (
                Some(QualificationTransactionState::LeaseBound),
                QualificationTransactionState::ActivationCommitted,
            )
            | (
                Some(QualificationTransactionState::OperatorActivated),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::ProcessStarted),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::RuntimeVerified),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::GatewayActivationIntent),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::GatewayActivated),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::LeaseBound),
                QualificationTransactionState::Revoked,
            )
            | (
                Some(QualificationTransactionState::ActivationCommitted),
                QualificationTransactionState::Revoked,
            ),
    );
    if valid {
        Ok(())
    } else {
        Err(SubstrateError::InvalidApprovalContract(
            "invalid qualification transaction transition".into(),
        ))
    }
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
    /// Scope authorized for the runtime authorization signer.
    pub signing_scope: String,
    /// Monotonic authorization sequence.
    pub sequence: u64,
    /// RFC3339 issuance timestamp.
    pub issued_at: String,
    /// Ed25519 signature over the domain-separated authorization payload.
    pub signature_hex: String,
    /// Signature algorithm identifier.
    pub signing_algorithm: String,
    /// Immutable public-key fingerprint.
    pub public_key_fingerprint: Hash256,
    /// Trust-root epoch used when this authorization was signed.
    pub trust_root_epoch: u64,
    /// Revocation-state hash observed when this authorization was signed.
    pub revocation_state_hash: Hash256,
    /// Hash of the canonical unsigned, domain-separated payload.
    pub canonical_payload_hash: Hash256,
    /// Complete resolved loader closure.
    pub loader_closure: Vec<LoaderLibraryEvidence>,
    /// Model compatibility identity.
    pub model_compatibility: QualificationModelCompatibility,
    /// Freshness-bound hardware evidence.
    pub hardware: QualificationHardwareEvidence,
    /// Secret exclusion requirements.
    pub secret_policy: QualificationSecretPolicy,
    /// Versioned cancellation policy.
    pub cancellation_policy: QualificationPolicyReference,
    /// Versioned shutdown policy.
    pub shutdown_policy: QualificationPolicyReference,
    /// Versioned authentication policy.
    pub authentication_policy: QualificationPolicyReference,
    /// Versioned MoE placement policy.
    pub moe_placement_policy: QualificationPolicyReference,
    /// CMIO binding, mandatory when scheduling is requested.
    pub cmio: Option<QualificationCmioBinding>,
}

/// External anti-replay state for qualification authorizations.
///
/// This state is persisted separately from an authorization and must advance
/// monotonically. It is not sufficient to verify the authorization signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationAuthorizationAnchor {
    /// Contract schema version.
    pub schema_version: u32,
    /// Highest authorization sequence accepted for this trust root.
    pub highest_sequence: u64,
    /// Current trust-root epoch.
    pub trust_root_epoch: u64,
    /// Current revocation epoch.
    pub revocation_epoch: u64,
    /// Hash of the current signed revocation state.
    pub revocation_state_hash: Hash256,
    /// Hash of the canonical anchor payload.
    pub state_hash: Hash256,
}

/// Reject an authorization that is stale, replayed, or based on revoked state.
pub fn validate_qualification_replay(
    authorization: &RuntimeQualificationAuthorization,
    anchor: &QualificationAuthorizationAnchor,
) -> Result<(), SubstrateError> {
    validate_authorization_fields(authorization)?;
    if anchor.schema_version != SCHEMA_VERSION
        || anchor.state_hash == zero_hash()
        || authorization.sequence <= anchor.highest_sequence
        || authorization.trust_root_epoch != anchor.trust_root_epoch
        || authorization.revocation_state_hash != anchor.revocation_state_hash
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "qualification authorization is stale, replayed, or revoked".into(),
        ));
    }
    Ok(())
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
    authorization.signing_scope = "runtime-authorization".into();
    let mut unsigned = authorization.clone();
    unsigned.signature_hex.clear();
    unsigned.canonical_payload_hash = zero_hash();
    authorization.canonical_payload_hash = crate::sha256_data(&authorization_payload(&unsigned)?);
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
        || authorization.signing_scope != "runtime-authorization"
        || authorization.receipt_policy.signing_key_id != trust_root.key_id
        || authorization.trust_root_epoch != trust_root.key_epoch
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    if authorization.public_key_fingerprint
        != crate::sha256_data(trust_root.public_key_hex.as_bytes())
    {
        return Err(SubstrateError::ApprovalSignatureInvalid);
    }
    let mut unsigned = authorization.clone();
    unsigned.signature_hex.clear();
    unsigned.canonical_payload_hash = zero_hash();
    if authorization.canonical_payload_hash
        != crate::sha256_data(&authorization_payload(&unsigned)?)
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
        || authorization
            .receipt_policy
            .required_schema_versions
            .is_empty()
        || authorization
            .receipt_policy
            .storage_root
            .as_os_str()
            .is_empty()
        || authorization.receipt_policy.shared_authorization_sequence != authorization.sequence
        || authorization.signing_algorithm != "ed25519"
        || authorization.trust_root_epoch == 0
        || authorization.revocation_state_hash == zero_hash()
        || authorization.loader_closure.is_empty()
        || authorization
            .model_compatibility
            .context_limit_source
            .trim()
            .is_empty()
        || authorization.hardware.probed_at.trim().is_empty()
        || authorization.hardware.max_age_seconds == 0
        || !authorization.secret_policy.reject_secret_material
        || authorization
            .secret_policy
            .policy
            .policy_id
            .trim()
            .is_empty()
        || authorization
            .cancellation_policy
            .policy_id
            .trim()
            .is_empty()
        || authorization.shutdown_policy.policy_id.trim().is_empty()
        || authorization
            .authentication_policy
            .policy_id
            .trim()
            .is_empty()
        || authorization
            .moe_placement_policy
            .policy_id
            .trim()
            .is_empty()
        || authorization.issued_at.trim().is_empty()
    {
        return Err(SubstrateError::InvalidApprovalContract(
            "incomplete runtime qualification authorization".into(),
        ));
    }
    Ok(())
}

fn zero_hash() -> Hash256 {
    Hash256("0".repeat(64))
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

    pub(super) fn authorization(key_id: &str) -> RuntimeQualificationAuthorization {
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
                required_schema_versions: [SCHEMA_VERSION].into_iter().collect(),
                storage_root: PathBuf::from("/var/lib/lmml/qualification-receipts"),
                shared_authorization_sequence: 1,
            },
            reviewer_id: "operator".into(),
            signing_key_id: key_id.into(),
            signing_scope: "runtime-authorization".into(),
            sequence: 1,
            issued_at: "2026-12-02T00:00:00Z".into(),
            signature_hex: String::new(),
            signing_algorithm: "ed25519".into(),
            public_key_fingerprint: Hash256::parse("e".repeat(64)).expect("hash"),
            trust_root_epoch: 1,
            revocation_state_hash: Hash256::parse("9".repeat(64)).expect("hash"),
            canonical_payload_hash: zero_hash(),
            loader_closure: vec![LoaderLibraryEvidence {
                path: PathBuf::from("/usr/lib/libc.so.6"),
                sha256: Hash256::parse("f".repeat(64)).expect("hash"),
                source: "ldd".into(),
            }],
            model_compatibility: QualificationModelCompatibility {
                architecture_fingerprint_hash: Hash256::parse("1".repeat(64)).expect("hash"),
                gguf_metadata_hash: Hash256::parse("2".repeat(64)).expect("hash"),
                tokenizer_hash: Hash256::parse("c".repeat(64)).expect("hash"),
                special_tokens_hash: Hash256::parse("3".repeat(64)).expect("hash"),
                context_limit_source: "model metadata".into(),
            },
            hardware: QualificationHardwareEvidence {
                fingerprint_hash: Hash256::parse("4".repeat(64)).expect("hash"),
                probed_at: "2026-12-02T00:00:00Z".into(),
                max_age_seconds: 3600,
                driver_runtime_hash: Hash256::parse("5".repeat(64)).expect("hash"),
            },
            secret_policy: QualificationSecretPolicy {
                policy: QualificationPolicyReference {
                    policy_id: "secret-exclusion-v1".into(),
                    policy_hash: Hash256::parse("6".repeat(64)).expect("hash"),
                },
                environment_policy_hash: Hash256::parse("7".repeat(64)).expect("hash"),
                reject_secret_material: true,
            },
            cancellation_policy: policy("cancellation-v1"),
            shutdown_policy: policy("shutdown-v1"),
            authentication_policy: policy("authentication-v1"),
            moe_placement_policy: policy("moe-placement-v1"),
            cmio: None,
        }
    }

    fn policy(policy_id: &str) -> QualificationPolicyReference {
        QualificationPolicyReference {
            policy_id: policy_id.into(),
            policy_hash: Hash256::parse("8".repeat(64)).expect("hash"),
        }
    }

    #[test]
    fn signed_authorization_requires_matching_trust_root() {
        let (root, private_key) =
            crate::generate_approval_trust_root("qualification-key").expect("root");
        let mut authorization = authorization(&root.key_id);
        authorization.public_key_fingerprint = crate::sha256_data(root.public_key_hex.as_bytes());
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

    #[test]
    fn cmio_binding_requires_a_signed_exact_resource_admission() {
        let (root, private_key) = crate::generate_approval_trust_root("cmio-key").expect("root");
        let hash = Hash256::parse("a".repeat(64)).expect("hash");
        let mut binding = QualificationCmioBinding {
            schema_version: SCHEMA_VERSION,
            placement_plan_id: "plan-1".into(),
            placement_plan_hash: hash.clone(),
            reservation_id: "reservation-1".into(),
            reservation_state_hash: hash.clone(),
            resource_snapshot_hash: hash.clone(),
            artifact_hash: hash.clone(),
            runtime_hash: hash.clone(),
            hardware_target_hash: hash,
            expires_at: "2026-12-04T00:00:00Z".into(),
            resource_admission_receipt_id: "receipt-1".into(),
            signer_key_id: String::new(),
            signer_fingerprint: zero_hash(),
            signer_epoch: root.key_epoch,
            signing_scope: "cmio_admission".into(),
            revocation_state_hash: Hash256::parse("a".repeat(64)).expect("hash"),
            receipt_schema: "cmio-admission-v1".into(),
            canonical_payload_hash: zero_hash(),
            signature_hex: String::new(),
        };
        sign_qualification_cmio_binding(&mut binding, &root, &private_key).expect("sign");
        verify_qualification_cmio_binding(&binding, &root).expect("verify");
        binding.resource_snapshot_hash = Hash256::parse("b".repeat(64)).expect("hash");
        assert!(verify_qualification_cmio_binding(&binding, &root).is_err());
    }

    #[test]
    fn trusted_time_policy_is_hashed_and_versioned() {
        let mut policy = QualificationTrustedTimePolicy {
            schema_version: SCHEMA_VERSION,
            policy_id: "time-v1".into(),
            time_source: "lmml/system-clock/v1".into(),
            max_clock_skew_seconds: 300,
            max_activation_age_seconds: 3600,
            policy_hash: zero_hash(),
        };
        let mut unsigned = policy.clone();
        unsigned.policy_hash = zero_hash();
        policy.policy_hash = crate::sha256_data(&serde_json::to_vec(&unsigned).expect("serialize"));
        validate_qualification_time_policy(&policy).expect("valid policy");
        policy.max_clock_skew_seconds = 0;
        assert!(validate_qualification_time_policy(&policy).is_err());
    }

    #[test]
    fn trusted_time_rejects_future_and_expired_activation() {
        let policy = QualificationTrustedTimePolicy {
            schema_version: SCHEMA_VERSION,
            policy_id: "time-v1".into(),
            time_source: "lmml/system-clock/v1".into(),
            max_clock_skew_seconds: 60,
            max_activation_age_seconds: 300,
            policy_hash: zero_hash(),
        };
        let mut signed_policy = policy.clone();
        signed_policy.policy_hash =
            crate::sha256_data(&serde_json::to_vec(&policy).expect("serialize policy"));
        let now = OffsetDateTime::parse("2026-12-03T12:00:00Z", &Rfc3339).expect("now");
        assert!(validate_qualification_activation_time(
            &signed_policy,
            "2026-12-03T11:59:00Z",
            "2026-12-03T12:00:30Z",
            now,
        )
        .is_ok());
        assert!(validate_qualification_activation_time(
            &signed_policy,
            "2026-12-03T11:59:00Z",
            "2026-12-03T12:02:00Z",
            now,
        )
        .is_err());
        assert!(validate_qualification_activation_time(
            &signed_policy,
            "2026-12-03T10:00:00Z",
            "2026-12-03T10:00:00Z",
            now,
        )
        .is_err());
    }

    #[test]
    fn replay_validation_requires_new_sequence_and_current_revocation_state() {
        let (root, private_key) =
            crate::generate_approval_trust_root("qualification-key").expect("root");
        let mut authorization = authorization(&root.key_id);
        authorization.public_key_fingerprint = crate::sha256_data(root.public_key_hex.as_bytes());
        sign_runtime_qualification_authorization(&mut authorization, &private_key).expect("sign");
        let anchor = QualificationAuthorizationAnchor {
            schema_version: SCHEMA_VERSION,
            highest_sequence: 0,
            trust_root_epoch: 1,
            revocation_epoch: 3,
            revocation_state_hash: authorization.revocation_state_hash.clone(),
            state_hash: Hash256::parse("a".repeat(64)).expect("hash"),
        };
        validate_qualification_replay(&authorization, &anchor).expect("fresh authorization");

        let mut replayed = authorization;
        replayed.sequence = 0;
        assert!(validate_qualification_replay(&replayed, &anchor).is_err());
    }

    #[test]
    fn snapshot_loader_and_transaction_contracts_fail_closed() {
        let closure = vec![LoaderLibraryEvidence {
            path: PathBuf::from("/lib/libc.so.6"),
            sha256: Hash256::parse("a".repeat(64)).expect("hash"),
            source: "ldd".into(),
        }];
        assert_ne!(
            loader_closure_hash(&closure).expect("closure hash"),
            zero_hash()
        );
        let snapshot = QualificationSnapshotIdentity {
            schema_version: SCHEMA_VERSION,
            snapshot_id: "snapshot-1".into(),
            source_hashes: vec![Hash256::parse("b".repeat(64)).expect("hash")],
            published_hash: Hash256::parse("c".repeat(64)).expect("hash"),
            launch_hash: Hash256::parse("c".repeat(64)).expect("hash"),
        };
        validate_qualification_snapshot(&snapshot).expect("snapshot");
        assert!(validate_qualification_transition(
            Some(QualificationTransactionState::SimulationLeaseBound),
            QualificationTransactionState::LaunchPending
        )
        .is_err());
        validate_qualification_transition(
            Some(QualificationTransactionState::LaunchPending),
            QualificationTransactionState::Revoked,
        )
        .expect("rollback");
    }

    #[test]
    fn secret_scan_requires_all_capture_categories() {
        let scan = QualificationSecretScan {
            policy: policy("secret-scan-v1"),
            scanned_inputs: [
                "argv",
                "template",
                "environment",
                "logs",
                "crash_output",
                "snapshot",
            ]
            .into_iter()
            .map(|key| (key.into(), Hash256::parse("d".repeat(64)).expect("hash")))
            .collect(),
            redacted_values: 0,
            passed: true,
        };
        validate_secret_scan(&scan).expect("complete scan");
    }
}
