//! Synthetic cryptographic fixtures; no model or runtime operations.
use super::*;
use crate::*;

pub(super) fn hash(label: &str) -> Hash256 {
    crate::sha256_data(label.as_bytes())
}

pub(super) fn now() -> String {
    let time = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        time.year(),
        time.month() as u8,
        time.day(),
        time.hour(),
        time.minute(),
        time.second()
    )
}

pub(super) fn initialization(
    root: &ApprovalTrustRoot,
    key: &[u8],
) -> QualificationActivationAnchorInitialization {
    let mut init = QualificationActivationAnchorInitialization {
        schema_version: SCHEMA_VERSION,
        signing_key_id: String::new(),
        public_key_fingerprint: zero_hash(),
        signing_scope: String::new(),
        trust_root_epoch: 0,
        revocation_state_hash: hash("operator-revocation"),
        signature_hex: String::new(),
    };
    sign_qualification_activation_anchor_initialization(&mut init, root, key).expect("sign init");
    init
}

pub(super) fn activation() -> QualificationOperatorActivation {
    QualificationOperatorActivation {
        activation_id: "activation-1".into(),
        operator_id: "reviewer".into(),
        activated_at: now(),
        time_source: "lmml/system-clock/v1".into(),
        package_hash: hash("package"),
        authorization_id: "qual-qwen38-test".into(),
        authorization_sequence: 1,
        activation_sequence: 0,
        signing_key_id: String::new(),
        signing_scope: String::new(),
        public_key_fingerprint: zero_hash(),
        trust_root_epoch: 0,
        revocation_state_hash: hash("operator-revocation"),
        signing_algorithm: String::new(),
        signature_hex: String::new(),
    }
}

pub(super) fn package(
    root: &ApprovalTrustRoot,
    key: &[u8],
    operator: &ApprovalTrustRoot,
    initial: &QualificationActivationAnchor,
) -> QualificationPackage {
    let mut auth = authorization(&root.key_id);
    auth.issued_at = now();
    auth.public_key_fingerprint = crate::sha256_data(root.public_key_hex.as_bytes());
    auth.trust_root_epoch = root.key_epoch;
    sign_runtime_qualification_authorization(&mut auth, key).expect("sign auth");
    let replay = QualificationAuthorizationAnchor {
        schema_version: SCHEMA_VERSION,
        highest_sequence: 0,
        trust_root_epoch: root.key_epoch,
        revocation_epoch: 1,
        revocation_state_hash: auth.revocation_state_hash.clone(),
        state_hash: hash("authorization-anchor"),
    };
    let mut time_policy = QualificationTrustedTimePolicy {
        schema_version: SCHEMA_VERSION,
        policy_id: "time/v1".into(),
        time_source: "lmml/system-clock/v1".into(),
        max_clock_skew_seconds: 30,
        max_activation_age_seconds: 3600,
        policy_hash: zero_hash(),
    };
    time_policy.policy_hash = crate::sha256_data(&serde_json::to_vec(&time_policy).expect("time"));
    let input = QualificationTransactionInput {
        loader_closure: auth.loader_closure.clone(),
        secret_scan: QualificationSecretScan {
            policy: auth.secret_policy.policy.clone(),
            scanned_inputs: [
                "argv",
                "template",
                "environment",
                "logs",
                "crash_output",
                "snapshot",
            ]
            .into_iter()
            .map(|name| (name.into(), hash(name)))
            .collect(),
            redacted_values: 0,
            passed: true,
        },
        authorization: auth,
        trust_root: root.clone(),
        replay_anchor: replay.clone(),
        snapshot: QualificationSnapshotIdentity {
            schema_version: SCHEMA_VERSION,
            snapshot_id: "snapshot".into(),
            source_hashes: vec![hash("source")],
            published_hash: hash("snapshot"),
            launch_hash: hash("snapshot"),
        },
        reservation_id: "reservation".into(),
        receipt_paths: vec![],
    };
    let mut package = QualificationPackage {
        schema_version: SCHEMA_VERSION,
        package_id: "package".into(),
        package_hash: zero_hash(),
        trust_root_id: root.key_id.clone(),
        trust_root_fingerprint: crate::sha256_data(root.public_key_hex.as_bytes()),
        operator_trust_root: operator.clone(),
        cmio_trust_root: None,
        cmio_policy: policy("cmio"),
        trusted_time_policy: time_policy,
        authorization_anchor_hash: replay.state_hash,
        revocation_anchor_hash: replay.revocation_state_hash,
        activation_anchor_hash: initial.initialization_hash().expect("initial hash"),
        input,
        activation: None,
        runtime_signature: None,
    };
    package.package_hash = package.content_hash().expect("package hash");
    sign_qualification_package(&mut package, root, key).expect("sign package");
    package
}

pub(super) fn authority(
    package: &QualificationPackage,
    anchor: &QualificationActivationAnchor,
) -> QualificationPreflightAuthority {
    QualificationPreflightAuthority {
        schema_version: 1,
        runtime_root: package.input.trust_root.clone(),
        operator_root: package.operator_trust_root.clone(),
        cmio_root: None,
        authorization_anchor: package.input.replay_anchor.clone(),
        operator_revocation_state_hash: anchor.revocation_state_hash.clone(),
        activation_initialization_hash: anchor.initialization_hash().expect("initial hash"),
        activation_state_hash: anchor.state_hash.clone(),
    }
}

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
