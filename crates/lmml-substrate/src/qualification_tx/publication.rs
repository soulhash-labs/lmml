//! Atomic signed-package bundles. Publication never grants operator activation.

use super::*;
use std::collections::BTreeMap;

/// Publish a signed, inactive package and detached signatures as one durable bundle.
/// Exact retries succeed; partial, conflicting, or symlinked entries fail closed.
/// The store must be private and controlled by the operator.
pub fn publish_qualification_package(
    root: &Path,
    package: &QualificationPackage,
) -> Result<PathBuf, SubstrateError> {
    if package.activation.is_some() {
        return Err(invalid(
            "publication requires an inactive package; activation is a separate step",
        ));
    }
    package.validate_preflight(false)?;
    verify_qualification_package_signature(package, &package.input.trust_root)?;
    let signature = package
        .runtime_signature
        .as_ref()
        .ok_or_else(|| invalid("missing signature"))?;
    let mut files = BTreeMap::from([
        ("package.json", encode(package)?),
        (
            "authorization.sig",
            package
                .input
                .authorization
                .signature_hex
                .as_bytes()
                .to_vec(),
        ),
        ("package-signature.json", encode(signature)?),
    ]);
    // Receipt is outside the signed payload preimage. It is an assembly record,
    // not a runtime result receipt or qualification decision.
    let hashes: BTreeMap<_, _> = files
        .iter()
        .map(|(name, bytes)| (*name, crate::sha256_data(bytes)))
        .collect();
    files.insert(
        "assembly.json",
        encode(&serde_json::json!({
            "schema_version": 1,
            "domain": "lmml/qualification-assembly/v1",
            "package_hash": package.package_hash,
            "files": hashes,
            "operator_activation": "required",
            "launch_free": true
        }))?,
    );
    publish_files(root, package.package_hash.as_str(), &files)?;
    Ok(root
        .join(package.package_hash.as_str())
        .join("package.json"))
}

fn invalid(message: &str) -> SubstrateError {
    SubstrateError::InvalidApprovalContract(message.into())
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>, SubstrateError> {
    serde_json::to_vec_pretty(value).map_err(|error| invalid(&error.to_string()))
}

fn io(path: &Path, source: std::io::Error) -> SubstrateError {
    SubstrateError::Io {
        path: path.into(),
        source,
    }
}

fn verify_files(path: &Path, files: &BTreeMap<&str, Vec<u8>>) -> Result<(), SubstrateError> {
    let metadata = fs::symlink_metadata(path).map_err(|e| io(path, e))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(invalid("package entry is not a private directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid("package directory permissions changed"));
        }
    }
    let entries = fs::read_dir(path)
        .map_err(|e| io(path, e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| io(path, e))?;
    if entries.len() != files.len() {
        return Err(invalid("incomplete or conflicting package bundle"));
    }
    for (name, expected) in files {
        let file = path.join(name);
        let metadata = fs::symlink_metadata(&file).map_err(|e| io(&file, e))?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || fs::read(&file).map_err(|e| io(&file, e))? != *expected
        {
            return Err(invalid("conflicting package bundle bytes"));
        }
    }
    Ok(())
}

fn publish_files(
    root: &Path,
    id: &str,
    files: &BTreeMap<&str, Vec<u8>>,
) -> Result<(), SubstrateError> {
    publish_files_with_checkpoint(root, id, files, || Ok(()))
}

fn publish_files_with_checkpoint(
    root: &Path,
    id: &str,
    files: &BTreeMap<&str, Vec<u8>>,
    checkpoint: impl FnMut() -> Result<(), SubstrateError>,
) -> Result<(), SubstrateError> {
    publish_files_for_platform(root, id, files, cfg!(target_os = "linux"), checkpoint)
}

fn publish_files_for_platform(
    root: &Path,
    id: &str,
    files: &BTreeMap<&str, Vec<u8>>,
    supported: bool,
    mut checkpoint: impl FnMut() -> Result<(), SubstrateError>,
) -> Result<(), SubstrateError> {
    // Refuse before even opening a lock, including retries of existing bundles.
    if !supported {
        return Err(invalid(
            "atomic no-clobber package publication is unsupported on this platform",
        ));
    }
    let metadata = fs::symlink_metadata(root).map_err(|e| io(root, e))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(invalid(
            "package store must be an existing private directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid("package store requires mode 0700"));
        }
    }
    let lock_path = root.join(".publication.lock");
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| io(&lock_path, e))?;
    lock.lock().map_err(|e| io(&lock_path, e))?;
    let _lock = anchor::StoreLock(lock);
    let destination = root.join(id);
    match fs::symlink_metadata(&destination) {
        Ok(_) => {
            verify_files(&destination, files)?;
            return sync_directory(root);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(&destination, e)),
    }
    let staging = tempfile::Builder::new()
        .prefix(".package-")
        .tempdir_in(root)
        .map_err(|e| io(root, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staging.path(), fs::Permissions::from_mode(0o700))
            .map_err(|e| io(staging.path(), e))?;
    }
    for (name, bytes) in files {
        let path = staging.path().join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| io(&path, e))?;
        file.write_all(bytes).map_err(|e| io(&path, e))?;
        file.sync_all().map_err(|e| io(&path, e))?;
        checkpoint()?;
    }
    verify_files(staging.path(), files)?;
    sync_directory(staging.path())?;
    checkpoint()?;
    publish_directory(staging.path(), &destination)?;
    checkpoint()?;
    sync_directory(root)?;
    checkpoint()?;
    verify_files(&destination, files)
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    fn inventory(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn visit(root: &Path, directory: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(directory).expect("read fixture") {
                let path = entry.expect("fixture entry").path();
                let relative = path
                    .strip_prefix(root)
                    .expect("relative path")
                    .to_path_buf();
                if path.is_dir() {
                    entries.insert(relative, None);
                    visit(root, &path, entries);
                } else {
                    entries.insert(relative, Some(fs::read(path).expect("fixture bytes")));
                }
            }
        }
        let mut entries = BTreeMap::new();
        visit(root, root, &mut entries);
        entries
    }

    fn assert_refusal_without_writes(
        layout: &str,
        publish: impl FnOnce(&Path, &BTreeMap<&str, Vec<u8>>) -> Result<(), SubstrateError>,
    ) {
        let root = tempfile::tempdir().expect("root");
        let files = BTreeMap::from([
            ("package.json", b"fixture-package".to_vec()),
            ("authorization.sig", b"fixture-authorization".to_vec()),
            ("package-signature.json", b"fixture-signature".to_vec()),
            ("assembly.json", b"fixture-receipt".to_vec()),
        ]);
        match layout {
            "new" => {}
            "existing" => {
                let bundle = root.path().join("hash");
                fs::create_dir(&bundle).expect("existing bundle");
                for (name, bytes) in &files {
                    fs::write(bundle.join(name), bytes).expect("bundle member");
                }
            }
            "interrupted" => {
                let staging = root.path().join(".package-interrupted");
                fs::create_dir(&staging).expect("staging");
                fs::write(staging.join("package.json"), b"partial").expect("partial write");
                fs::write(root.path().join(".publication.lock"), b"preserve-lock")
                    .expect("lock fixture");
                fs::create_dir(root.path().join("hash")).expect("incomplete final bundle");
            }
            other => panic!("unknown fixture layout: {other}"),
        }
        let before = inventory(root.path());
        let error = publish(root.path(), &files).expect_err("unsupported");
        assert!(error.to_string().contains("unsupported on this platform"));
        assert_eq!(inventory(root.path()), before, "modified {layout} store");
    }

    #[test]
    fn unsupported_platform_refuses_new_existing_and_interrupted_entries_without_writes() {
        for layout in ["new", "existing", "interrupted"] {
            assert_refusal_without_writes(layout, |root, files| {
                publish_files_for_platform(root, "hash", files, false, || {
                    panic!("no writes permitted")
                })
            });
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn native_non_linux_new_store_is_rejected() {
        assert_refusal_without_writes("new", |root, files| publish_files(root, "hash", files));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn native_non_linux_existing_bundle_is_rejected() {
        assert_refusal_without_writes("existing", |root, files| publish_files(root, "hash", files));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn native_non_linux_interrupted_publication_is_rejected() {
        assert_refusal_without_writes("interrupted", |root, files| {
            publish_files(root, "hash", files)
        });
    }
}

fn publish_directory(source: &Path, destination: &Path) -> Result<(), SubstrateError> {
    #[cfg(target_os = "linux")]
    {
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            source,
            rustix::fs::CWD,
            destination,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(|e| io(destination, e.into()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _paths = (source, destination);
        Err(invalid(
            "atomic no-clobber package publication is unsupported on this platform",
        ))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn store() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("store");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).expect("private");
        }
        root
    }

    #[test]
    fn signed_bundle_reopens_without_activation_and_detects_mutation() {
        use super::super::test_support;
        let root = store();
        let (runtime, key) = crate::generate_approval_trust_root("runtime").expect("runtime");
        let (operator, operator_key) =
            crate::generate_approval_trust_root("operator").expect("operator");
        let initial = initialize_qualification_activation_anchor(
            root.path().join("anchor"),
            &test_support::initialization(&operator, &operator_key),
            &operator,
            &operator_key,
        )
        .expect("anchor");
        let package = test_support::package(&runtime, &key, &operator, &initial);
        let path = publish_qualification_package(root.path(), &package).expect("publish");
        let reopened: QualificationPackage =
            serde_json::from_slice(&fs::read(&path).expect("read")).expect("parse");
        assert_eq!(reopened, package);
        assert!(reopened.activation.is_none());
        verify_qualification_package_signature(&reopened, &runtime).expect("signature");
        assert_eq!(
            publish_qualification_package(root.path(), &package).expect("retry"),
            path
        );
        let bundle = path.parent().expect("parent");
        let names = [
            "package.json",
            "authorization.sig",
            "package-signature.json",
            "assembly.json",
        ];
        assert_eq!(fs::read_dir(bundle).expect("bundle").count(), names.len());
        let receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(bundle.join("assembly.json")).expect("receipt"))
                .expect("parse receipt");
        assert_eq!(receipt["package_hash"], package.package_hash.as_str());
        for name in &names[..3] {
            assert_eq!(
                receipt["files"][name],
                crate::sha256_data(&fs::read(bundle.join(name)).expect("bytes")).as_str()
            );
        }
        assert_eq!(
            fs::read(bundle.join("authorization.sig")).expect("signature"),
            package.input.authorization.signature_hex.as_bytes()
        );
        assert_eq!(
            fs::read(bundle.join("package-signature.json")).expect("signature envelope"),
            encode(package.runtime_signature.as_ref().expect("signature")).expect("encode")
        );
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| publish_qualification_package(root.path(), &package)))
                .collect();
            for thread in threads {
                assert_eq!(thread.join().expect("join").expect("retry"), path);
            }
        });
        for name in names {
            let file = bundle.join(name);
            let original = fs::read(&file).expect("original");
            fs::write(&file, b"changed").expect("mutate");
            assert!(
                publish_qualification_package(root.path(), &package).is_err(),
                "changed {name}"
            );
            assert_eq!(fs::read(&file).expect("unchanged conflict"), b"changed");
            fs::remove_file(&file).expect("remove");
            assert!(
                publish_qualification_package(root.path(), &package).is_err(),
                "missing {name}"
            );
            assert!(!file.exists());
            fs::write(&file, &original).expect("restore");
            assert_eq!(
                publish_qualification_package(root.path(), &package).expect("retry restored"),
                path
            );
            assert_eq!(fs::read(&file).expect("retry bytes"), original);
        }
        let mut activated = package.clone();
        activated.activation = Some(test_support::activation());
        assert!(publish_qualification_package(root.path(), &activated).is_err());
    }

    #[test]
    fn exact_retry_and_conflicts() {
        let root = store();
        let files = BTreeMap::from([
            ("package.json", b"fixture".to_vec()),
            ("signature", b"signature".to_vec()),
        ]);
        publish_files(root.path(), "hash", &files).expect("publish");
        publish_files(root.path(), "hash", &files).expect("retry");
        fs::write(root.path().join("hash/signature"), b"changed").expect("mutate");
        assert!(publish_files(root.path(), "hash", &files).is_err());
        fs::remove_file(root.path().join("hash/signature")).expect("partial");
        assert!(publish_files(root.path(), "hash", &files).is_err());
    }

    #[test]
    fn concurrent_publication_is_complete_and_idempotent() {
        let root = store();
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        publish_files(
                            root.path(),
                            "hash",
                            &BTreeMap::from([("package", b"fixture".to_vec())]),
                        )
                        .expect("publish");
                    })
                })
                .collect();
            for thread in threads {
                thread.join().expect("join");
            }
        });
    }

    #[test]
    fn abandoned_staging_is_not_a_published_package() {
        let root = store();
        fs::create_dir(root.path().join(".package-interrupted")).expect("stage");
        let files = BTreeMap::from([("package", b"fixture".to_vec())]);
        publish_files(root.path(), "hash", &files).expect("publish");
        verify_files(&root.path().join("hash"), &files).expect("complete");
    }

    #[test]
    fn publication_never_replaces_even_an_empty_existing_directory() {
        let root = store();
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir(&source).expect("source");
        fs::create_dir(&destination).expect("destination");
        fs::write(source.join("fixture"), b"fixture").expect("write");
        assert!(publish_directory(&source, &destination).is_err());
        assert!(source.join("fixture").exists());
        assert_eq!(fs::read_dir(&destination).expect("read").count(), 0);
    }

    #[test]
    fn interrupted_publication_is_absent_or_complete_and_retryable() {
        let files = BTreeMap::from([
            ("package", b"fixture".to_vec()),
            ("signature", b"signed".to_vec()),
        ]);
        for fail_at in 1..=5 {
            let root = store();
            let mut count = 0;
            assert!(
                publish_files_with_checkpoint(root.path(), "hash", &files, || {
                    count += 1;
                    if count == fail_at {
                        Err(invalid("injected interruption"))
                    } else {
                        Ok(())
                    }
                })
                .is_err()
            );
            let published = root.path().join("hash");
            if published.exists() {
                verify_files(&published, &files).expect("complete");
            }
            publish_files(root.path(), "hash", &files).expect("retry");
            verify_files(&published, &files).expect("complete after retry");
        }
    }
}
