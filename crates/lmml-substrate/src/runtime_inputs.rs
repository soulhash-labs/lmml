//! Non-serving runtime input preparation.
//!
//! This module collects loader evidence from operator-supplied paths and
//! redacts captured text before it can enter a manifest or log. It does not
//! inspect a live process, launch a backend, or probe hardware.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    loader_closure_hash, sha256_data, sha256_file, Hash256, LoaderLibraryEvidence,
    QualificationPolicyReference, QualificationSecretScan, SubstrateError,
};

/// A loader path supplied by a static inspection or deployment manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredLoaderPath {
    /// Resolved library or executable path.
    pub path: PathBuf,
    /// Evidence source, such as `static_manifest` or `ldd`.
    pub source: String,
}

/// Collect and hash a complete loader closure inside an allowlisted namespace.
///
/// The caller must provide the complete path set from its declared loader
/// evidence. This function only canonicalizes and hashes those paths; it does
/// not run `ldd`, inspect a process, or infer missing dependencies.
pub fn collect_declared_loader_closure(
    entries: &[DeclaredLoaderPath],
    allowed_roots: &[PathBuf],
) -> Result<(Vec<LoaderLibraryEvidence>, Hash256), SubstrateError> {
    if entries.is_empty() || allowed_roots.is_empty() {
        return Err(SubstrateError::InvalidApprovalContract(
            "loader namespace or closure is empty".into(),
        ));
    }
    let roots = allowed_roots
        .iter()
        .map(|root| {
            fs::canonicalize(root).map_err(|source| SubstrateError::Io {
                path: root.clone(),
                source,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = BTreeSet::<PathBuf>::new();
    let mut closure = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.source.trim().is_empty() {
            return Err(SubstrateError::InvalidApprovalContract(
                "loader evidence source is empty".into(),
            ));
        }
        let path = fs::canonicalize(&entry.path).map_err(|source| SubstrateError::Io {
            path: entry.path.clone(),
            source,
        })?;
        let in_namespace = roots.iter().any(|root| path.starts_with(root));
        if !in_namespace || !path.is_file() {
            return Err(SubstrateError::InvalidApprovalContract(format!(
                "loader path is outside the declared namespace: {}",
                path.display()
            )));
        }
        if !seen.insert(path.clone()) {
            return Err(SubstrateError::InvalidApprovalContract(format!(
                "loader path is duplicated: {}",
                path.display()
            )));
        }
        closure.push(LoaderLibraryEvidence {
            path,
            sha256: sha256_file(&entry.path)?,
            source: entry.source.clone(),
        });
    }
    let hash = loader_closure_hash(&closure)?;
    Ok((closure, hash))
}

/// Text captured from a launch input or diagnostic channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretCapture {
    /// Required category name, such as `argv`, `logs`, or `snapshot`.
    pub category: String,
    /// Raw text held only in memory while scanning.
    pub text: String,
}

/// Redacted text safe to persist after secret scanning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedCapture {
    /// Capture category.
    pub category: String,
    /// Redacted text with secret values removed.
    pub text: String,
    /// Hash of the raw input, never the raw input itself.
    pub input_hash: Hash256,
    /// Number of replacements made.
    pub redaction_count: u64,
}

/// Scan and redact launch captures before persistence.
pub fn scan_and_redact_captures(
    policy: QualificationPolicyReference,
    captures: &[SecretCapture],
) -> Result<(Vec<RedactedCapture>, QualificationSecretScan), SubstrateError> {
    if policy.policy_id.trim().is_empty() || captures.is_empty() {
        return Err(SubstrateError::InvalidApprovalContract(
            "secret scan policy or captures are empty".into(),
        ));
    }
    let required = [
        "argv",
        "template",
        "environment",
        "logs",
        "crash_output",
        "snapshot",
    ];
    let mut seen = BTreeSet::new();
    let mut redacted = Vec::with_capacity(captures.len());
    let mut scanned_inputs = std::collections::BTreeMap::new();
    let mut redacted_values = 0;
    for capture in captures {
        if !required.contains(&capture.category.as_str()) || !seen.insert(capture.category.clone())
        {
            return Err(SubstrateError::InvalidApprovalContract(
                "secret scan categories are incomplete or duplicated".into(),
            ));
        }
        let (text, count) = redact_text(&capture.text);
        scanned_inputs.insert(
            capture.category.clone(),
            sha256_data(capture.text.as_bytes()),
        );
        redacted_values += count;
        redacted.push(RedactedCapture {
            category: capture.category.clone(),
            text,
            input_hash: sha256_data(capture.text.as_bytes()),
            redaction_count: count,
        });
    }
    if required.iter().any(|category| !seen.contains(*category)) {
        return Err(SubstrateError::InvalidApprovalContract(
            "secret scan categories are incomplete".into(),
        ));
    }
    let scan = QualificationSecretScan {
        policy,
        scanned_inputs,
        redacted_values,
        passed: true,
    };
    Ok((redacted, scan))
}

fn redact_text(input: &str) -> (String, u64) {
    let sensitive = [
        "api_key",
        "apikey",
        "authorization",
        "bearer",
        "password",
        "private_key",
        "secret",
        "token",
    ];
    let mut output = Vec::with_capacity(input.len());
    let mut count = 0;
    for line in input.lines() {
        let lower = line.to_ascii_lowercase();
        if sensitive.iter().any(|marker| lower.contains(marker)) {
            output.push("[REDACTED]".to_string());
            count += 1;
        } else {
            output.push(line.to_string());
        }
    }
    (output.join("\n"), count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> QualificationPolicyReference {
        QualificationPolicyReference {
            policy_id: "secret-scan-v1".into(),
            policy_hash: Hash256("a".repeat(64)),
        }
    }

    #[test]
    fn loader_collection_rejects_paths_outside_namespace_and_hashes_inputs() {
        let directory = tempfile::tempdir().expect("tempdir");
        let allowed = directory.path().join("runtime");
        let outside = directory.path().join("outside.so");
        std::fs::create_dir(&allowed).expect("runtime");
        let library = allowed.join("libggml.so");
        std::fs::write(&library, b"library").expect("library");
        std::fs::write(&outside, b"outside").expect("outside");

        let (closure, hash) = collect_declared_loader_closure(
            &[DeclaredLoaderPath {
                path: library.clone(),
                source: "static_manifest".into(),
            }],
            std::slice::from_ref(&allowed),
        )
        .expect("closure");
        assert_eq!(closure.len(), 1);
        assert_ne!(hash, Hash256("0".repeat(64)));
        assert!(collect_declared_loader_closure(
            &[DeclaredLoaderPath {
                path: outside,
                source: "static_manifest".into(),
            }],
            std::slice::from_ref(&allowed),
        )
        .is_err());
    }

    #[test]
    fn secret_scan_returns_only_redacted_text_and_hashes() {
        let categories = [
            "argv",
            "template",
            "environment",
            "logs",
            "crash_output",
            "snapshot",
        ];
        let captures = categories
            .iter()
            .map(|category| SecretCapture {
                category: (*category).into(),
                text: if *category == "environment" {
                    "API_KEY=do-not-persist".into()
                } else {
                    "ordinary diagnostic".into()
                },
            })
            .collect::<Vec<_>>();
        let (redacted, scan) = scan_and_redact_captures(policy(), &captures).expect("scan");
        assert_eq!(redacted.len(), categories.len());
        assert_eq!(redacted[2].text, "[REDACTED]");
        assert_eq!(redacted[2].redaction_count, 1);
        assert!(!redacted[2].text.contains("do-not-persist"));
        crate::validate_secret_scan(&scan).expect("validated scan");
    }
}
