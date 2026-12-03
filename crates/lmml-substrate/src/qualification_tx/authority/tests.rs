use super::*;
use crate::qualification_tx::test_support::*;

struct Fixture {
    _directory: tempfile::TempDir,
    path: PathBuf,
    package: QualificationPackage,
    authority: QualificationPreflightAuthority,
    operator_key: Vec<u8>,
    anchor: QualificationActivationAnchor,
}

fn fixture(operator_epoch: u64) -> Fixture {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("anchor.json");
    let (runtime, runtime_key) = crate::generate_approval_trust_root("runtime").expect("runtime");
    let (mut operator, operator_key) =
        crate::generate_approval_trust_root("operator").expect("operator");
    operator.key_epoch = operator_epoch;
    let init = initialization(&operator, &operator_key);
    let initial =
        initialize_qualification_activation_anchor(&path, &init, &operator, &operator_key)
            .expect("initialize");
    let mut package = package(&runtime, &runtime_key, &operator, &initial);
    let anchor = activate_qualification_package(&path, &mut package, activation(), &operator_key)
        .expect("activate");
    let authority = authority(&package, &anchor);
    Fixture {
        _directory: directory,
        path,
        package,
        authority,
        operator_key,
        anchor,
    }
}

#[test]
fn independent_operator_rotation_and_revocation_are_validated() {
    let mut f = fixture(2);
    assert_ne!(
        f.authority.runtime_root.key_epoch,
        f.authority.operator_root.key_epoch
    );
    assert_ne!(
        f.authority.authorization_anchor.revocation_state_hash,
        f.authority.operator_revocation_state_hash
    );
    f.package
        .validate_preflight_with_authority(&f.authority, true, Some(&f.anchor))
        .expect("independent epochs");
    f.authority.operator_revocation_state_hash = hash("revoked");
    assert!(f
        .package
        .validate_preflight_with_authority(&f.authority, true, Some(&f.anchor))
        .is_err());
}

#[test]
fn substitution_and_rehash_cannot_preserve_runtime_package_signature() {
    let f = fixture(1);
    for case in 0..4 {
        let mut changed = f.package.clone();
        match case {
            0 => {
                changed.operator_trust_root = crate::generate_approval_trust_root("attacker")
                    .expect("key")
                    .0
            }
            1 => changed.trusted_time_policy.max_activation_age_seconds += 1,
            2 => changed.cmio_policy.policy_hash = hash("substituted"),
            3 => changed.input.replay_anchor.revocation_state_hash = hash("old revocation"),
            _ => unreachable!(),
        }
        changed.package_hash = changed.content_hash().expect("rehash");
        assert!(
            verify_qualification_package_signature(&changed, &f.authority.runtime_root).is_err()
        );
        assert!(changed
            .validate_preflight_with_authority(&f.authority, true, Some(&f.anchor))
            .is_err());
    }
}

#[test]
fn wrong_external_roots_and_current_authorization_are_rejected() {
    let f = fixture(1);
    let mut wrong = f.authority.clone();
    wrong.runtime_root = crate::generate_approval_trust_root("attacker")
        .expect("key")
        .0;
    assert!(f
        .package
        .validate_preflight_with_authority(&wrong, true, Some(&f.anchor))
        .is_err());
    let mut wrong = f.authority.clone();
    wrong.authorization_anchor.highest_sequence = f.package.input.authorization.sequence;
    assert!(f
        .package
        .validate_preflight_with_authority(&wrong, true, Some(&f.anchor))
        .is_err());
    assert!(f
        .package
        .validate_preflight_with_anchor(true, Some(&f.anchor))
        .is_err());
}

#[test]
fn same_package_reactivation_invalidates_old_activation_and_restored_store() {
    let mut f = fixture(1);
    let original = f.package.clone();
    let original_anchor = f.anchor.clone();
    let original_bytes = fs::read(&f.path).expect("backup");
    let mut next = activation();
    next.activation_id = "second".into();
    let next_anchor =
        activate_qualification_package(&f.path, &mut f.package, next, &f.operator_key)
            .expect("activate again");
    f.authority.activation_state_hash = next_anchor.state_hash.clone();
    f.package
        .validate_preflight_with_authority(&f.authority, true, Some(&next_anchor))
        .expect("new activation");
    assert!(original
        .validate_preflight_with_authority(&f.authority, true, Some(&next_anchor))
        .is_err());
    fs::write(&f.path, original_bytes).expect("restore local store");
    assert_eq!(
        load_qualification_activation_anchor(&f.path).expect("valid old signature"),
        original_anchor
    );
    assert!(original
        .validate_preflight_with_authority(&f.authority, true, Some(&original_anchor))
        .is_err());
}

#[test]
fn signing_key_failure_does_not_advance_anchor() {
    let mut f = fixture(1);
    let before = fs::read(&f.path).expect("before");
    let (_, wrong_key) = crate::generate_approval_trust_root("wrong").expect("key");
    assert!(
        activate_qualification_package(&f.path, &mut f.package, activation(), &wrong_key).is_err()
    );
    assert_eq!(fs::read(&f.path).expect("after"), before);
}

#[test]
fn unsigned_package_or_invalid_activation_cannot_mutate_anchor() {
    let mut f = fixture(1);
    let before = fs::read(&f.path).expect("before");
    let mut unsigned = f.package.clone();
    unsigned.runtime_signature = None;
    assert!(
        activate_qualification_package(&f.path, &mut unsigned, activation(), &f.operator_key)
            .is_err()
    );
    let mut invalid = activation();
    invalid.operator_id.clear();
    assert!(
        activate_qualification_package(&f.path, &mut f.package, invalid, &f.operator_key).is_err()
    );
    assert_eq!(fs::read(&f.path).expect("after"), before);
}

#[test]
fn same_public_key_under_different_id_is_not_an_independent_root() {
    let f = fixture(1);
    let mut package = f.package.clone();
    package.operator_trust_root = package.input.trust_root.clone();
    package.operator_trust_root.key_id = "different-label".into();
    package.package_hash = package.content_hash().expect("rehash");
    assert!(package.validate_structure().is_err());
}

#[test]
fn concurrent_atomic_activations_have_unique_sequences_and_exact_last_binding() {
    let f = fixture(1);
    let workers: Vec<_> = (0..4)
        .map(|index| {
            let (path, mut package, key) =
                (f.path.clone(), f.package.clone(), f.operator_key.clone());
            std::thread::spawn(move || {
                let mut activation = activation();
                activation.activation_id = format!("concurrent-{index}");
                let anchor = activate_qualification_package(&path, &mut package, activation, &key)
                    .expect("activate");
                (anchor, package)
            })
        })
        .collect();
    let mut results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().expect("worker"))
        .collect();
    results.sort_by_key(|(anchor, _)| anchor.highest_sequence);
    assert_eq!(
        results
            .iter()
            .map(|(anchor, _)| anchor.highest_sequence)
            .collect::<Vec<_>>(),
        vec![2, 3, 4, 5]
    );
    let last = load_qualification_activation_anchor(&f.path).expect("last");
    for (anchor, package) in results {
        assert_eq!(
            validate_qualification_activation_anchor(&last, &package).is_ok(),
            anchor.highest_sequence == 5
        );
    }
}
