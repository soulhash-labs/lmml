use super::*;
use crate::qualification_tx::test_support::*;

#[test]
fn guard_unlocks_even_while_duplicated_descriptor_is_alive() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("anchor.json");
    let guard = store_lock(&path).expect("lock");
    let duplicate = guard.0.try_clone().expect("duplicate descriptor");
    drop(guard);
    let contender = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path.with_extension("qualification-lock"))
        .expect("open contender");
    contender
        .try_lock()
        .expect("drop explicitly unlocked shared description");
    contender.unlock().expect("unlock");
    drop(duplicate);
}

fn fixture() -> (tempfile::TempDir, PathBuf, ApprovalTrustRoot, Vec<u8>) {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("anchor.json");
    let (root, key) = crate::generate_approval_trust_root("operator").expect("key");
    let init = initialization(&root, &key);
    initialize_qualification_activation_anchor(&path, &init, &root, &key).expect("initialize");
    (directory, path, root, key)
}

#[test]
fn persisted_initialization_signature_and_zero_hash_are_verified() {
    let (_directory, path, _root, _key) = fixture();
    let original = fs::read(&path).expect("read");
    let mut document: AnchorDocument = serde_json::from_slice(&original).expect("parse");
    document.initialization.signature_hex = "00".repeat(64);
    fs::write(&path, serde_json::to_vec(&document).expect("serialize")).expect("write");
    assert!(load_qualification_activation_anchor(&path).is_err());
    let mut document: AnchorDocument = serde_json::from_slice(&original).expect("parse");
    document.anchor.state_hash = zero_hash();
    fs::write(&path, serde_json::to_vec(&document).expect("serialize")).expect("write");
    assert!(allocate_qualification_activation_sequence(
        &path,
        &hash("package"),
        1,
        1,
        &hash("operator-revocation")
    )
    .is_err());
}

#[test]
fn unsigned_legacy_and_missing_initialization_are_rejected() {
    let (_directory, path, root, key) = fixture();
    let init = initialization(&root, &key);
    assert!(initialize_qualification_activation_anchor(&path, &init, &root, &key).is_err());
    let anchor = load_qualification_activation_anchor(&path).expect("anchor");
    fs::write(&path, serde_json::to_vec(&anchor).expect("serialize")).expect("legacy");
    assert!(load_qualification_activation_anchor(&path).is_err());
    fs::remove_file(&path).expect("remove");
    assert!(allocate_qualification_activation_sequence(
        &path,
        &hash("package"),
        1,
        1,
        &hash("operator-revocation")
    )
    .is_err());
}

#[test]
fn allocation_commit_is_exact_idempotent_and_rejects_stale_writers() {
    let (_directory, path, root, key) = fixture();
    let mut activation = activation();
    activation.activation_sequence = allocate_qualification_activation_sequence(
        &path,
        &activation.package_hash,
        1,
        1,
        &activation.revocation_state_hash,
    )
    .expect("allocate");
    sign_qualification_operator_activation(&mut activation, &root, &key).expect("sign");
    let first = store_qualification_activation_anchor(&path, &activation).expect("commit");
    assert_eq!(
        store_qualification_activation_anchor(&path, &activation).expect("replay"),
        first
    );
    let mut conflict = activation.clone();
    conflict.activation_id = "conflict".into();
    sign_qualification_operator_activation(&mut conflict, &root, &key).expect("sign");
    assert!(store_qualification_activation_anchor(&path, &conflict).is_err());
    allocate_qualification_activation_sequence(
        &path,
        &activation.package_hash,
        1,
        1,
        &activation.revocation_state_hash,
    )
    .expect("new allocation");
    assert!(store_qualification_activation_anchor(&path, &activation).is_err());
}

#[test]
fn concurrent_allocators_return_unique_sequences_and_sync_complete_json() {
    let (_directory, path, _root, _key) = fixture();
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || {
                allocate_qualification_activation_sequence(
                    &path,
                    &hash("package"),
                    1,
                    1,
                    &hash("operator-revocation"),
                )
                .expect("allocate")
            })
        })
        .collect();
    let mut sequences: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().expect("worker"))
        .collect();
    sequences.sort();
    assert_eq!(sequences, (1..=8).collect::<Vec<_>>());
    assert_eq!(
        load_qualification_activation_anchor(&path)
            .expect("anchor")
            .highest_sequence,
        8
    );
}

#[test]
fn initialization_race_has_exactly_one_winner() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("anchor.json");
    let (root, key) = crate::generate_approval_trust_root("operator").expect("key");
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let (path, root, key) = (path.clone(), root.clone(), key.clone());
            std::thread::spawn(move || {
                initialize_qualification_activation_anchor(
                    &path,
                    &initialization(&root, &key),
                    &root,
                    &key,
                )
                .is_ok()
            })
        })
        .collect();
    let winners = workers
        .into_iter()
        .map(|worker| usize::from(worker.join().expect("worker")))
        .sum::<usize>();
    assert_eq!(winners, 1);
    load_qualification_activation_anchor(&path).expect("complete signed anchor");
}
