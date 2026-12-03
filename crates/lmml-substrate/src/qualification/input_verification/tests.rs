use super::*;
use crate::{
    publish_deployment_snapshot, sha256_data, sign_qualification_cmio_binding, LibraryIdentity,
    QualificationCmioBinding, SnapshotInput,
};

fn now() -> OffsetDateTime {
    OffsetDateTime::parse("2026-12-03T12:00:00Z", &Rfc3339).expect("time")
}

fn cmio_fixture() -> (
    RuntimeQualificationAuthorization,
    QualificationCmioCurrentEvidence,
) {
    let mut auth = super::super::tests::authorization("runtime");
    let (root, key) = crate::generate_approval_trust_root("cmio").expect("root");
    let hash = sha256_data(b"state");
    let mut binding = QualificationCmioBinding {
        schema_version: SCHEMA_VERSION,
        placement_plan_id: "plan".into(),
        placement_plan_hash: hash.clone(),
        reservation_id: "reservation".into(),
        reservation_state_hash: hash.clone(),
        resource_snapshot_hash: hash.clone(),
        artifact_hash: auth.artifact_hash.clone(),
        runtime_hash: auth.runtime_executable_hash.clone(),
        hardware_target_hash: auth.hardware.fingerprint_hash.clone(),
        expires_at: "2026-12-03T13:00:00Z".into(),
        resource_admission_receipt_id: "receipt".into(),
        signer_key_id: String::new(),
        signer_fingerprint: hash.clone(),
        signer_epoch: root.key_epoch,
        signing_scope: "cmio_admission".into(),
        revocation_state_hash: hash.clone(),
        receipt_schema: "cmio-admission-v1".into(),
        canonical_payload_hash: hash.clone(),
        signature_hex: String::new(),
    };
    sign_qualification_cmio_binding(&mut binding, &root, &key).expect("sign");
    let current = QualificationCmioCurrentEvidence {
        schema_version: SCHEMA_VERSION,
        signer_epoch: root.key_epoch,
        trust_root: root,
        signer_scope: "cmio_admission".into(),
        revocation_state_hash: hash,
        signer_revoked: false,
        authorization_id: auth.authorization_id.clone(),
        owner_id: auth.reviewer_id.clone(),
        placement_plan_id: binding.placement_plan_id.clone(),
        placement_plan_hash: binding.placement_plan_hash.clone(),
        reservation_id: binding.reservation_id.clone(),
        reservation_state_hash: binding.reservation_state_hash.clone(),
        reservation_active: true,
        resource_snapshot_hash: binding.resource_snapshot_hash.clone(),
        resource_observed_at: "2026-12-03T11:59:00Z".into(),
        resource_max_age_seconds: 300,
        artifact_hash: binding.artifact_hash.clone(),
        runtime_hash: binding.runtime_hash.clone(),
        hardware_target_hash: binding.hardware_target_hash.clone(),
        expires_at: binding.expires_at.clone(),
    };
    auth.cmio = Some(binding);
    (auth, current)
}

#[test]
fn cmio_accepts_exact_current_signed_admission() {
    let (auth, current) = cmio_fixture();
    verify_qualification_cmio_context(&auth, &current, now()).expect("current signed admission");
    let encoded = serde_json::to_vec(&current).expect("encode");
    assert_eq!(current, serde_json::from_slice(&encoded).expect("decode"));
}

#[test]
fn cmio_rejects_current_state_and_signer_drift() {
    let (auth, current) = cmio_fixture();
    let mutations: Vec<fn(&mut QualificationCmioCurrentEvidence)> = vec![
        |c| c.signer_scope = "operator_activation".into(),
        |c| c.signer_epoch += 1,
        |c| c.signer_revoked = true,
        |c| c.revocation_state_hash = sha256_data(b"new-revocation"),
        |c| c.authorization_id = "other".into(),
        |c| c.owner_id = "other".into(),
        |c| c.reservation_active = false,
        |c| c.placement_plan_hash = sha256_data(b"other"),
        |c| c.reservation_state_hash = sha256_data(b"other"),
        |c| c.resource_snapshot_hash = sha256_data(b"other"),
        |c| c.artifact_hash = sha256_data(b"other"),
        |c| c.runtime_hash = sha256_data(b"other"),
        |c| c.hardware_target_hash = sha256_data(b"other"),
        |c| c.resource_observed_at = "2026-12-03T11:00:00Z".into(),
        |c| c.resource_observed_at = "2026-12-03T12:01:00Z".into(),
        |c| c.expires_at = "invalid".into(),
    ];
    for mutate in mutations {
        let mut changed = current.clone();
        mutate(&mut changed);
        assert!(verify_qualification_cmio_context(&auth, &changed, now()).is_err());
    }
    let mut changed = current.clone();
    changed.trust_root = crate::generate_approval_trust_root("other")
        .expect("root")
        .0;
    assert!(verify_qualification_cmio_context(&auth, &changed, now()).is_err());
}

#[test]
fn cmio_rejects_expiry_and_wrong_authorization_bindings() {
    let (auth, current) = cmio_fixture();
    let expiry = OffsetDateTime::parse(&current.expires_at, &Rfc3339).expect("expiry");
    assert!(verify_qualification_cmio_context(&auth, &current, expiry).is_err());
    for mutate in [
        (|a: &mut RuntimeQualificationAuthorization| a.artifact_hash = sha256_data(b"other"))
            as fn(&mut RuntimeQualificationAuthorization),
        |a| a.runtime_executable_hash = sha256_data(b"other"),
        |a| a.hardware.fingerprint_hash = sha256_data(b"other"),
    ] {
        let mut changed = auth.clone();
        mutate(&mut changed);
        assert!(verify_qualification_cmio_context(&changed, &current, now()).is_err());
    }
}

#[test]
fn cmio_rejects_rotated_epoch_and_signed_malformed_expiry() {
    let (mut auth, mut current) = cmio_fixture();
    current.trust_root.key_epoch += 1;
    current.signer_epoch += 1;
    assert!(verify_qualification_cmio_context(&auth, &current, now()).is_err());
    let (root, key) = crate::generate_approval_trust_root("cmio").expect("root");
    let binding = auth.cmio.as_mut().expect("binding");
    binding.expires_at = "invalid".into();
    sign_qualification_cmio_binding(binding, &root, &key).expect("sign");
    assert!(verify_qualification_cmio_binding(binding, &root).is_err());
    binding.expires_at = "2026-12-03T13:00:00Z".into();
    binding.receipt_schema = "unknown".into();
    sign_qualification_cmio_binding(binding, &root, &key).expect("sign");
    assert!(verify_qualification_cmio_binding(binding, &root).is_err());
}

#[test]
fn trusted_time_maximum_policy_values_do_not_overflow() {
    let mut policy = crate::QualificationTrustedTimePolicy {
        schema_version: SCHEMA_VERSION,
        policy_id: "bounded-integer-test".into(),
        time_source: "test-clock".into(),
        max_clock_skew_seconds: u64::MAX,
        max_activation_age_seconds: u64::MAX,
        policy_hash: super::super::zero_hash(),
    };
    policy.policy_hash = sha256_data(&serde_json::to_vec(&policy).expect("encode"));
    crate::validate_qualification_activation_time(
        &policy,
        "2026-12-03T11:00:00Z",
        "2026-12-03T11:30:00Z",
        now(),
    )
    .expect("no overflow");
}

fn snapshot_fixture() -> (
    tempfile::TempDir,
    RuntimeQualificationAuthorization,
    QualificationSnapshotIdentity,
    QualificationSnapshotEvidence,
) {
    let directory = tempfile::tempdir().expect("directory");
    let mut auth = super::super::tests::authorization("runtime");
    let names = [
        ("model.gguf", b"model".as_slice()),
        ("bin/server", b"server".as_slice()),
        ("lib/backend.so", b"library".as_slice()),
    ];
    let mut inputs = Vec::new();
    for (index, (name, bytes)) in names.iter().enumerate() {
        let source = directory.path().join(format!("source-{index}"));
        fs::write(&source, bytes).expect("source");
        inputs.push(SnapshotInput {
            source,
            relative_path: name.into(),
            required: true,
        });
    }
    let (root, hash, files) =
        publish_deployment_snapshot(directory.path().join("snapshots"), &inputs).expect("publish");
    auth.artifact_hash = sha256_data(b"model");
    auth.runtime_executable_hash = sha256_data(b"server");
    auth.loader_closure = vec![LoaderLibraryEvidence {
        path: root.join("lib/backend.so"),
        sha256: sha256_data(b"library"),
        source: "static_manifest".into(),
    }];
    let identity = QualificationSnapshotIdentity {
        schema_version: SCHEMA_VERSION,
        snapshot_id: hash.as_str().into(),
        source_hashes: files.iter().map(|f| f.sha256.clone()).collect(),
        published_hash: hash.clone(),
        launch_hash: hash.clone(),
    };
    let evidence = QualificationSnapshotEvidence {
        root,
        deployment: DeploymentManifest {
            schema_version: 1,
            deployment_id: "deployment".into(),
            model_lineage_id: auth.model_lineage_id.clone(),
            artifact_hash: auth.artifact_hash.clone(),
            prompt_configuration_hash: sha256_data(b"prompt"),
            runtime_configuration_hash: sha256_data(b"runtime"),
            snapshot_hash: hash,
            files: files
                .into_iter()
                .map(|f| LibraryIdentity {
                    path: f.relative_path,
                    sha256: f.sha256,
                    required: f.required,
                })
                .collect(),
            created_at: "2026-12-03T00:00:00Z".into(),
        },
        artifact_path: "model.gguf".into(),
        executable_path: "bin/server".into(),
    };
    (directory, auth, identity, evidence)
}

#[test]
fn snapshot_reopens_all_approved_bytes_and_rejects_missing_or_changed_files() {
    let (_directory, auth, identity, evidence) = snapshot_fixture();
    verify_qualification_snapshot_bytes(&auth, &identity, &auth.loader_closure, &evidence)
        .expect("snapshot");
    let mut altered = auth.clone();
    altered.runtime_executable_hash = sha256_data(b"other");
    assert!(verify_qualification_snapshot_bytes(
        &altered,
        &identity,
        &auth.loader_closure,
        &evidence
    )
    .is_err());
    let library = evidence.root.join("lib/backend.so");
    fs::remove_file(&library).expect("remove library");
    assert!(
        verify_qualification_snapshot_bytes(&auth, &identity, &auth.loader_closure, &evidence)
            .is_err()
    );
    fs::write(&library, b"changed library").expect("replace");
    assert!(
        verify_qualification_snapshot_bytes(&auth, &identity, &auth.loader_closure, &evidence)
            .is_err()
    );
}

#[test]
fn snapshot_rejects_loader_escape_and_inventory_drift() {
    let (_directory, auth, identity, evidence) = snapshot_fixture();
    let mut altered = auth.clone();
    altered.loader_closure[0].path = PathBuf::from("/tmp/outside.so");
    assert!(verify_qualification_snapshot_bytes(
        &altered,
        &identity,
        &altered.loader_closure,
        &evidence
    )
    .is_err());
    let mut changed_identity = identity.clone();
    changed_identity.source_hashes.clear();
    assert!(verify_qualification_snapshot_bytes(
        &auth,
        &changed_identity,
        &auth.loader_closure,
        &evidence
    )
    .is_err());
    fs::write(evidence.root.join("lib/unlisted.so"), b"extra").expect("extra file");
    assert!(
        verify_qualification_snapshot_bytes(&auth, &identity, &auth.loader_closure, &evidence)
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn snapshot_rejects_parent_symlinks_even_if_contents_match() {
    let (directory, auth, identity, evidence) = snapshot_fixture();
    let old = evidence.root.join("lib");
    let outside = directory.path().join("outside");
    let mut permissions = fs::metadata(&evidence.root)
        .expect("metadata")
        .permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o700);
    fs::set_permissions(&evidence.root, permissions).expect("writable fixture");
    fs::rename(&old, &outside).expect("move library");
    std::os::unix::fs::symlink(&outside, &old).expect("symlink");
    assert!(
        verify_qualification_snapshot_bytes(&auth, &identity, &auth.loader_closure, &evidence)
            .is_err()
    );
}
