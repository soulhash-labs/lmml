//! Synthetic fixtures only: no external artifacts, processes or operational keys.

use super::*;
use crate::*;
use serde_json::json;

fn hash(label: &str) -> Hash256 {
    sha256_data(label.as_bytes())
}

struct Fixture {
    directory: tempfile::TempDir,
    root: ApprovalTrustRoot,
    key: Vec<u8>,
    authorization: RuntimeQualificationAuthorization,
    anchor: QualificationReceiptAnchor,
    binding: QualificationResultBinding,
    revocations: RevocationState,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (root, key) = generate_approval_trust_root("synthetic-result-key").expect("test key");
        let mut revocations = RevocationState {
            schema_version: root.schema_version,
            epoch: 1,
            events: vec![],
            state_hash: revocation_state_hash(1, &[]).expect("revocation digest"),
            signature_hex: String::new(),
        };
        sign_revocation_state(&mut revocations, &key).expect("sign revocations");
        let policy = json!({"policy_id": "synthetic-policy", "policy_hash": hash("policy")});
        let mut authorization: RuntimeQualificationAuthorization = serde_json::from_value(json!({
            "schema_version": SCHEMA_VERSION,
            "authorization_id": "synthetic-authorization",
            "model_lineage_id": "synthetic-lineage",
            "artifact_id": "synthetic-artifact",
            "artifact_hash": hash("artifact"),
            "canonical_manifest_hash": hash("manifest"),
            "tokenizer_hash": hash("tokenizer"),
            "runtime_executable_hash": hash("executable"),
            "backend": "synthetic-backend",
            "backend_version": "test-v1",
            "receipt_policy": {
                "schema_version": SCHEMA_VERSION,
                "policy_id": "synthetic-receipts",
                "required_receipts": ["configuration", "correctness", "memory", "performance"],
                "signing_key_id": root.key_id,
                "required_schema_versions": [SCHEMA_VERSION],
                "storage_root": fs::canonicalize(directory.path()).expect("canonical root"),
                "shared_authorization_sequence": 1
            },
            "reviewer_id": "synthetic-reviewer",
            "signing_key_id": root.key_id,
            "signing_scope": "runtime-authorization",
            "sequence": 1,
            "issued_at": "2026-12-03T00:00:00Z",
            "signature_hex": "",
            "signing_algorithm": "ed25519",
            "public_key_fingerprint": sha256_data(root.public_key_hex.as_bytes()),
            "trust_root_epoch": root.key_epoch,
            "revocation_state_hash": revocations.state_hash,
            "canonical_payload_hash": zero_hash(),
            "loader_closure": [{"path": "/synthetic/library", "sha256": hash("library"), "source": "fixture"}],
            "model_compatibility": {
                "architecture_fingerprint_hash": hash("architecture"),
                "gguf_metadata_hash": hash("gguf"), "tokenizer_hash": hash("tokenizer"),
                "special_tokens_hash": hash("tokens"), "context_limit_source": "fixture"
            },
            "hardware": {"fingerprint_hash": hash("hardware"), "probed_at": "2026-12-03T00:00:00Z",
                "max_age_seconds": 60, "driver_runtime_hash": hash("driver")},
            "secret_policy": {"policy": policy, "environment_policy_hash": hash("environment"), "reject_secret_material": true},
            "cancellation_policy": policy, "shutdown_policy": policy,
            "authentication_policy": policy, "moe_placement_policy": policy, "cmio": null
        })).expect("synthetic authorization");
        sign_runtime_qualification_authorization(&mut authorization, &key)
            .expect("sign authorization");
        let binding = QualificationResultBinding {
            authorization_payload_hash: authorization.canonical_payload_hash.clone(),
            package_hash: hash("package"),
            snapshot_hash: hash("snapshot"),
            configuration_hash: hash("configuration"),
            live_hardware_evidence_hash: hash("synthetic-live-hardware"),
            observed_loader_closure_hash: hash("synthetic-observed-loader"),
            reservation_state_hash: None,
            transaction_id: "synthetic-transaction".into(),
            launch_nonce: "synthetic-launch".into(),
        };
        Self {
            directory,
            root,
            key,
            authorization,
            binding,
            revocations,
            anchor: QualificationReceiptAnchor {
                schema_version: SCHEMA_VERSION,
                highest_sequence: 0,
                state_hash: hash("external-anchor"),
            },
        }
    }

    fn context(&self) -> QualificationResultVerification<'_> {
        QualificationResultVerification {
            authorization: &self.authorization,
            trust_root: &self.root,
            receipt_anchor: &self.anchor,
            binding: &self.binding,
            revocations: &self.revocations,
            current_revocation_hash: &self.revocations.state_hash,
        }
    }

    fn envelope(&self, kind: QualificationResultKind) -> QualificationResultEnvelope {
        let measurements = vec![QualificationMeasurementEvidence {
            metric: "synthetic-metric".into(),
            provider: "fixture-v1".into(),
            status: QualificationMeasurementStatus::Unsupported,
            reason: Some("fixture does not measure".into()),
            value_hash: qualification_unsupported_measurement_hash(
                "synthetic-metric",
                "fixture-v1",
                "fixture does not measure",
            )
            .expect("marker"),
        }];
        let evidence = match kind {
            QualificationResultKind::Configuration => QualificationResultEvidence::Configuration {
                command_hash: hash("command"),
            },
            QualificationResultKind::Correctness => QualificationResultEvidence::Correctness {
                fixtures_hash: hash("fixtures"),
                outputs_hash: hash("outputs"),
                measurements,
            },
            QualificationResultKind::Memory => QualificationResultEvidence::Memory { measurements },
            QualificationResultKind::Performance => {
                QualificationResultEvidence::Performance { measurements }
            }
        };
        let receipt_id = format!("synthetic-{kind:?}");
        let mut envelope = QualificationResultEnvelope {
            header: QualificationResultReceiptHeader {
                schema_version: SCHEMA_VERSION,
                storage_path: self
                    .authorization
                    .receipt_policy
                    .storage_root
                    .join(format!("{receipt_id}.json")),
                receipt_id,
                kind,
                authorization_id: self.authorization.authorization_id.clone(),
                authorization_sequence: 1,
                signer_key_id: self.root.key_id.clone(),
                payload_hash: zero_hash(),
                sequence: 1,
            },
            binding: self.binding.clone(),
            evidence,
            signing_scope: String::new(),
            signer_epoch: 0,
            revocation_state_hash: self.revocations.state_hash.clone(),
            signature_hex: String::new(),
        };
        sign_qualification_result(&mut envelope, &self.context(), &self.key).expect("sign result");
        envelope
    }
}

#[test]
#[cfg(unix)]
fn all_four_classes_round_trip_without_promoting_unsupported_measurements() {
    let fixture = Fixture::new();
    for kind in [
        QualificationResultKind::Configuration,
        QualificationResultKind::Correctness,
        QualificationResultKind::Memory,
        QualificationResultKind::Performance,
    ] {
        let envelope = fixture.envelope(kind);
        let path = store_qualification_result(&envelope, &fixture.context()).expect("store");
        assert_eq!(
            load_qualification_result(&path, &fixture.context()).expect("load"),
            envelope
        );
        let original = fs::read(&path).expect("read");
        assert!(store_qualification_result(&envelope, &fixture.context()).is_err());
        assert_eq!(fs::read(&path).expect("unchanged"), original);
        assert!(fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .readonly());
    }
}

#[test]
fn every_envelope_field_is_authenticated_or_policy_checked() {
    let fixture = Fixture::new();
    let original = fixture.envelope(QualificationResultKind::Configuration);
    let mutations: Vec<(&str, serde_json::Value)> = vec![
        ("/header/schema_version", json!(99)),
        ("/header/receipt_id", json!("other")),
        ("/header/kind", json!("memory")),
        ("/header/authorization_id", json!("other")),
        ("/header/authorization_sequence", json!(2)),
        ("/header/signer_key_id", json!("other")),
        ("/header/storage_path", json!("/tmp/outside.json")),
        ("/header/payload_hash", json!(hash("other"))),
        ("/header/sequence", json!(2)),
        ("/binding/authorization_payload_hash", json!(hash("other"))),
        ("/binding/package_hash", json!(hash("other"))),
        ("/binding/snapshot_hash", json!(hash("other"))),
        ("/binding/configuration_hash", json!(hash("other"))),
        ("/binding/live_hardware_evidence_hash", json!(hash("other"))),
        (
            "/binding/observed_loader_closure_hash",
            json!(hash("other")),
        ),
        ("/binding/reservation_state_hash", json!(hash("other"))),
        ("/binding/transaction_id", json!("other")),
        ("/binding/launch_nonce", json!("other")),
        ("/evidence/command_hash", json!(hash("other"))),
        ("/signing_scope", json!("runtime-authorization")),
        ("/signer_epoch", json!(2)),
        ("/revocation_state_hash", json!(hash("other"))),
        ("/signature_hex", json!("00".repeat(64))),
    ];
    for (pointer, replacement) in mutations {
        let mut value = serde_json::to_value(&original).expect("serialize");
        *value.pointer_mut(pointer).expect("field") = replacement;
        let changed = serde_json::from_value(value).expect("deserialize");
        assert!(
            verify_qualification_result(&changed, &fixture.context()).is_err(),
            "{pointer}"
        );
    }
}

#[test]
fn unauthorized_key_cannot_sign_even_with_authorized_key_id() {
    let fixture = Fixture::new();
    let mut envelope = fixture.envelope(QualificationResultKind::Memory);
    let original = envelope.clone();
    let (_, wrong_key) = generate_approval_trust_root(&fixture.root.key_id).expect("wrong key");
    assert!(sign_qualification_result(&mut envelope, &fixture.context(), &wrong_key).is_err());
    assert_eq!(envelope, original);
    let pair = Ed25519KeyPair::from_pkcs8(&wrong_key).expect("pair");
    envelope.signature_hex = encode(pair.sign(&payload(&envelope).expect("payload")).as_ref());
    assert!(verify_qualification_result(&envelope, &fixture.context()).is_err());
}

#[test]
fn observed_evidence_requires_nonzero_well_formed_independent_hashes() {
    for field in [
        "live_hardware_evidence_hash",
        "observed_loader_closure_hash",
    ] {
        for invalid_hash in [zero_hash(), Hash256("malformed".into())] {
            let mut fixture = Fixture::new();
            let mut envelope = fixture.envelope(QualificationResultKind::Configuration);
            if field == "live_hardware_evidence_hash" {
                fixture.binding.live_hardware_evidence_hash = invalid_hash;
            } else {
                fixture.binding.observed_loader_closure_hash = invalid_hash;
            }
            envelope.binding = fixture.binding.clone();
            assert!(
                sign_qualification_result(&mut envelope, &fixture.context(), &fixture.key).is_err(),
                "{field}"
            );
        }
        let mut fixture = Fixture::new();
        let envelope = fixture.envelope(QualificationResultKind::Configuration);
        let mut binding = serde_json::to_value(&fixture.binding).expect("binding");
        binding[field] = json!(hash("different-live-observation"));
        fixture.binding = serde_json::from_value(binding).expect("changed expected binding");
        assert!(
            verify_qualification_result(&envelope, &fixture.context()).is_err(),
            "{field}"
        );
    }
}

#[test]
fn cmio_reservation_requires_exact_nonzero_state_and_cannot_be_omitted() {
    let mut fixture = Fixture::new();
    let mut cmio = QualificationCmioBinding {
        schema_version: SCHEMA_VERSION,
        placement_plan_id: "synthetic-plan".into(),
        placement_plan_hash: hash("plan"),
        reservation_id: "synthetic-reservation".into(),
        reservation_state_hash: hash("reservation-state"),
        resource_snapshot_hash: hash("resource-snapshot"),
        artifact_hash: fixture.authorization.artifact_hash.clone(),
        runtime_hash: fixture.authorization.runtime_executable_hash.clone(),
        hardware_target_hash: fixture.authorization.hardware.fingerprint_hash.clone(),
        expires_at: "2026-12-04T00:00:00Z".into(),
        resource_admission_receipt_id: "synthetic-admission".into(),
        signer_key_id: fixture.root.key_id.clone(),
        signer_fingerprint: sha256_data(fixture.root.public_key_hex.as_bytes()),
        signer_epoch: fixture.root.key_epoch,
        signing_scope: "cmio_admission".into(),
        revocation_state_hash: fixture.revocations.state_hash.clone(),
        receipt_schema: "cmio-admission-v1".into(),
        canonical_payload_hash: zero_hash(),
        signature_hex: String::new(),
    };
    sign_qualification_cmio_binding(&mut cmio, &fixture.root, &fixture.key)
        .expect("synthetic CMIO signature");
    fixture.binding.reservation_state_hash = Some(cmio.reservation_state_hash.clone());
    fixture.authorization.cmio = Some(cmio);
    sign_runtime_qualification_authorization(&mut fixture.authorization, &fixture.key)
        .expect("sign CMIO authorization");
    fixture.binding.authorization_payload_hash =
        fixture.authorization.canonical_payload_hash.clone();
    let original = fixture.envelope(QualificationResultKind::Memory);
    verify_qualification_result(&original, &fixture.context()).expect("exact reservation");
    for state in [None, Some(zero_hash()), Some(hash("other-reservation"))] {
        let mut envelope = original.clone();
        envelope.binding.reservation_state_hash = state.clone();
        assert!(verify_qualification_result(&envelope, &fixture.context()).is_err());
        fixture.binding.reservation_state_hash = state;
        assert!(
            sign_qualification_result(&mut envelope, &fixture.context(), &fixture.key).is_err()
        );
    }
    // Even matching zero digests in the authorization and expected binding fail.
    fixture
        .authorization
        .cmio
        .as_mut()
        .expect("CMIO")
        .reservation_state_hash = zero_hash();
    sign_runtime_qualification_authorization(&mut fixture.authorization, &fixture.key)
        .expect("sign invalid fixture");
    fixture.binding.authorization_payload_hash =
        fixture.authorization.canonical_payload_hash.clone();
    fixture.binding.reservation_state_hash = Some(zero_hash());
    let mut envelope = original;
    envelope.binding = fixture.binding.clone();
    assert!(sign_qualification_result(&mut envelope, &fixture.context(), &fixture.key).is_err());
}

#[test]
fn separate_result_key_identity_is_explicitly_unsupported() {
    let mut fixture = Fixture::new();
    let mut envelope = fixture.envelope(QualificationResultKind::Memory);
    envelope.header.signer_key_id = "delegated-key".into();
    assert!(sign_qualification_result(&mut envelope, &fixture.context(), &fixture.key).is_err());
    fixture.authorization.receipt_policy.signing_key_id = "delegated-key".into();
    sign_runtime_qualification_authorization(&mut fixture.authorization, &fixture.key)
        .expect("sign authorization");
    fixture.binding.authorization_payload_hash =
        fixture.authorization.canonical_payload_hash.clone();
    envelope.binding = fixture.binding.clone();
    assert!(sign_qualification_result(&mut envelope, &fixture.context(), &fixture.key).is_err());
}

#[cfg(not(unix))]
#[test]
fn unsupported_persistence_does_not_publish() {
    let fixture = Fixture::new();
    let envelope = fixture.envelope(QualificationResultKind::Memory);
    assert!(store_qualification_result(&envelope, &fixture.context()).is_err());
    assert!(!envelope.header.storage_path.exists());
    assert_eq!(
        fs::read_dir(fixture.directory.path())
            .expect("directory")
            .count(),
        0
    );
}

#[test]
fn current_signed_revocation_rejects_receipt_and_authorization() {
    for revoke_authorization in [false, true] {
        let mut fixture = Fixture::new();
        let mut envelope = fixture.envelope(QualificationResultKind::Memory);
        fixture.revocations.events.push(RevocationEvent {
            schema_version: fixture.root.schema_version,
            sequence: 1,
            receipt_id: if revoke_authorization {
                fixture.authorization.authorization_id.clone()
            } else {
                envelope.header.receipt_id.clone()
            },
            reason: "synthetic revocation".into(),
            revoked_at: "2026-12-03T00:00:00Z".into(),
        });
        fixture.revocations.epoch = 2;
        fixture.revocations.state_hash =
            revocation_state_hash(2, &fixture.revocations.events).expect("revocation hash");
        sign_revocation_state(&mut fixture.revocations, &fixture.key).expect("sign revocation");
        fixture.authorization.revocation_state_hash = fixture.revocations.state_hash.clone();
        sign_runtime_qualification_authorization(&mut fixture.authorization, &fixture.key)
            .expect("sign authorization");
        fixture.binding.authorization_payload_hash =
            fixture.authorization.canonical_payload_hash.clone();
        envelope.binding = fixture.binding.clone();
        envelope.revocation_state_hash = fixture.revocations.state_hash.clone();
        assert!(
            sign_qualification_result(&mut envelope, &fixture.context(), &fixture.key).is_err()
        );
    }
}

#[test]
fn independent_bindings_replay_and_current_revocation_are_required() {
    let mut fixture = Fixture::new();
    let envelope = fixture.envelope(QualificationResultKind::Memory);
    fixture.binding.launch_nonce = "other-launch".into();
    assert!(verify_qualification_result(&envelope, &fixture.context()).is_err());
    fixture.binding = envelope.binding.clone();
    fixture.anchor.highest_sequence = envelope.header.sequence;
    assert!(verify_qualification_result(&envelope, &fixture.context()).is_err());
    fixture.anchor.highest_sequence = 0;
    let current = hash("new-revocation-state");
    let mut context = fixture.context();
    context.current_revocation_hash = &current;
    assert!(verify_qualification_result(&envelope, &context).is_err());
}

#[test]
fn unsupported_markers_and_measurement_limits_fail_closed_even_when_signing() {
    let fixture = Fixture::new();
    let original = fixture.envelope(QualificationResultKind::Memory);
    for change in 0..7 {
        let mut envelope = original.clone();
        let QualificationResultEvidence::Memory { measurements } = &mut envelope.evidence else {
            panic!("memory")
        };
        match change {
            0 => measurements[0].reason = None,
            1 => measurements[0].reason = Some("   ".into()),
            2 => measurements[0].value_hash = hash("not-a-marker"),
            3 => measurements[0].status = QualificationMeasurementStatus::Measured,
            4 => measurements.clear(),
            5 => measurements.push(measurements[0].clone()),
            6 => measurements[0].provider = "x".repeat(513),
            _ => unreachable!(),
        }
        assert!(
            sign_qualification_result(&mut envelope, &fixture.context(), &fixture.key).is_err(),
            "case {change}"
        );
    }
}

#[test]
fn noncanonical_oversized_and_untrusted_files_are_rejected() {
    let fixture = Fixture::new();
    let envelope = fixture.envelope(QualificationResultKind::Memory);
    let path = &envelope.header.storage_path;
    let mut bytes = qualification_result_json(&envelope).expect("canonical");
    bytes.push(b' ');
    fs::write(path, &bytes).expect("noncanonical fixture");
    assert!(load_qualification_result(path, &fixture.context()).is_err());
    let mut value = serde_json::to_value(&envelope).expect("value");
    value["header"]["unbound_field"] = json!(true);
    fs::write(path, serde_json::to_vec(&value).expect("unknown field")).expect("write");
    assert!(load_qualification_result(path, &fixture.context()).is_err());
    fs::write(path, vec![b' '; QUALIFICATION_RESULT_MAX_BYTES + 1]).expect("oversized fixture");
    assert!(load_qualification_result(path, &fixture.context()).is_err());
    fs::remove_file(path).expect("remove fixture");
    let mut tampered = envelope.clone();
    tampered.signature_hex = "\u{e9}".repeat(64);
    assert!(store_qualification_result(&tampered, &fixture.context()).is_err());
    assert!(!path.exists());
    assert_eq!(
        fs::read_dir(fixture.directory.path())
            .expect("directory")
            .count(),
        0
    );
}

#[test]
fn policy_restrictions_apply_to_correctly_resigned_authorizations() {
    let mut fixture = Fixture::new();
    let mut envelope = fixture.envelope(QualificationResultKind::Memory);
    fixture
        .authorization
        .receipt_policy
        .required_receipts
        .remove(&QualificationReceiptKind::Memory);
    sign_runtime_qualification_authorization(&mut fixture.authorization, &fixture.key)
        .expect("resign authorization");
    fixture.binding.authorization_payload_hash =
        fixture.authorization.canonical_payload_hash.clone();
    envelope.binding = fixture.binding.clone();
    assert!(sign_qualification_result(&mut envelope, &fixture.context(), &fixture.key).is_err());
}

#[cfg(unix)]
#[test]
fn symlink_destination_cannot_be_replaced_or_loaded() {
    let fixture = Fixture::new();
    let envelope = fixture.envelope(QualificationResultKind::Configuration);
    let target = fixture.directory.path().join("target");
    fs::write(&target, b"unchanged").expect("target");
    std::os::unix::fs::symlink(&target, &envelope.header.storage_path).expect("symlink");
    assert!(store_qualification_result(&envelope, &fixture.context()).is_err());
    assert!(load_qualification_result(&envelope.header.storage_path, &fixture.context()).is_err());
    assert_eq!(fs::read(&target).expect("target preserved"), b"unchanged");
}
