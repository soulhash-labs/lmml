use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

struct RecordingAdmission {
    calls: AtomicUsize,
}

impl GgufAdmissionProvider for RecordingAdmission {
    async fn admit(&self, artifact: &Path, server: &Path) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !server.is_file() {
            return Err("test server missing".into());
        }
        lmml_substrate::validate_gguf(artifact).map_err(|error| error.to_string())?;
        let metadata = lmml_models::parse_gguf_metadata(artifact)
            .await
            .map_err(|error| error.to_string())?;
        if metadata.tensor_count != 1 || metadata.architecture.as_deref() != Some("llama") {
            return Err("test admission received incomplete GGUF metadata".into());
        }
        Ok(())
    }
}

struct MutatingAdmission;

impl GgufAdmissionProvider for MutatingAdmission {
    async fn admit(&self, artifact: &Path, _server: &Path) -> Result<(), String> {
        use std::io::Write;

        lmml_substrate::validate_gguf(artifact).map_err(|error| error.to_string())?;
        std::fs::OpenOptions::new()
            .append(true)
            .open(artifact)
            .and_then(|mut file| file.write_all(b"replaced-after-open"))
            .map_err(|error| error.to_string())
    }
}

#[test]
fn publication_refuses_existing_destination() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("source.gguf");
    let destination = dir.path().join("destination.gguf");
    std::fs::write(&source, b"source").expect("source");
    std::fs::write(&destination, b"existing").expect("destination");

    let error = publish_no_clobber(&source, &destination).expect_err("conflict");
    assert!(error.contains("already exists"));
    assert_eq!(
        std::fs::read(&destination).expect("read destination"),
        b"existing"
    );
}

#[test]
fn source_anchor_reuse_rejects_invalid_timestamp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let digest = lmml_substrate::Hash256::parse("a".repeat(64)).expect("hash");
    let expected = artifact_manifest(
        "qwen38-27b-safetensors",
        "qwen38-27b",
        lmml_substrate::ModelRepresentation::Safetensors,
        None,
        digest.clone(),
        None,
        "lmml-canonical",
        "2",
        vec![digest],
        vec!["canonical_manifest".into()],
        dir.path(),
        None,
    )
    .expect("manifest");
    std::fs::create_dir_all(dir.path()).expect("artifact root");
    let mut corrupted = expected.clone();
    corrupted.created_at = "not-rfc3339".into();
    std::fs::write(
        dir.path().join("qwen38-27b-safetensors.json"),
        serde_json::to_vec_pretty(&corrupted).expect("serialize"),
    )
    .expect("corrupt anchor");

    assert!(matches!(
        ensure_source_artifact(dir.path(), &expected),
        Err(lmml_substrate::SubstrateError::InvalidArtifactManifest(_))
    ));
}

#[tokio::test]
async fn streamed_process_reports_success_and_failure_tail() {
    let success = run_streamed(
        "sh",
        &["-c".into(), "printf 'converted\\n'".into()],
        "[test]",
    )
    .await
    .expect("success process");
    assert!(success.success);
    assert_eq!(success.tail, vec!["converted"]);

    let failure = run_streamed(
        "sh",
        &["-c".into(), "printf 'failed\\n' >&2; exit 7".into()],
        "[test]",
    )
    .await
    .expect("failure process");
    assert!(!failure.success);
    assert_eq!(failure.tail, vec!["failed"]);
}

#[cfg(unix)]
#[tokio::test]
async fn quantizer_preflight_rejects_unadvertised_quantization() {
    // Exec a stable interpreter, not a just-written executable: a concurrent
    // fork can retain a writable descriptor until exec and cause ETXTBSY.
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..32 {
        tasks.spawn(async {
            for (help, quant, expected) in [
                ("printf 'Q8_0 F16\\n'", QuantizationArg::Q8_0, true),
                (
                    "printf 'Q8_0 F16\\n' >&2; exit 1",
                    QuantizationArg::Q6K,
                    false,
                ),
                ("printf 'Q6_K\\n' >&2; exit 1", QuantizationArg::Q6K, true),
                (
                    "printf 'NOT_Q8_0 Q8_0_EXTRA\\n'",
                    QuantizationArg::Q8_0,
                    false,
                ),
            ] {
                let result =
                    probe_quantizer_help(Command::new("/bin/sh").args(["-c", help]), quant)
                        .await
                        .expect("probe subprocess");
                assert_eq!(result, expected);
            }
        });
    }
    while let Some(result) = tasks.join_next().await {
        result.expect("parallel probe");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn quantizer_busy_executable_is_an_io_failure_not_unsupported_quantization() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("busy-quantizer");
    // Model the writable descriptor retained by another concurrent process.
    let mut writer = std::fs::File::create(&path).expect("writer");
    writer
        .write_all(b"#!/bin/sh\nprintf 'Q8_0\\n'\n")
        .expect("script");
    writer
        .set_permissions(std::fs::Permissions::from_mode(0o755))
        .expect("executable");
    let error = quantizer_supports(&path, QuantizationArg::Q8_0)
        .await
        .expect_err("writer prevents exec");
    assert_eq!(error.raw_os_error(), Some(26)); // Linux ETXTBSY.
    drop(writer);
}

#[tokio::test]
async fn quantized_output_is_validated_published_and_registered_from_temp_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let intermediate = dir.path().join("converted.gguf");
    let output_temp = dir.path().join(".derived.gguf.tmp");
    let output = dir.path().join("derived-q8.gguf");
    let artifact_root = dir.path().join("artifacts");
    let mut valid_header = b"GGUF".to_vec();
    valid_header.extend(3_u32.to_le_bytes());
    valid_header.extend([0_u8; 16]);
    std::fs::write(&intermediate, valid_header).expect("intermediate");

    let quantizer_args = build_quantizer_args(&intermediate, &output_temp, QuantizationArg::Q8_0);
    assert_eq!(quantizer_args[1], output_temp.to_string_lossy());
    assert_ne!(quantizer_args[1], output.to_string_lossy());
    let fake_quantizer_args = vec![
        "-c".into(),
        "cp \"$1\" \"$2\"".into(),
        "fake-quantizer".into(),
        quantizer_args[0].clone(),
        quantizer_args[1].clone(),
        quantizer_args[2].clone(),
    ];
    let result = run_streamed("sh", &fake_quantizer_args, "[fake quantizer]")
        .await
        .expect("fake quantizer");
    assert!(result.success);

    lmml_substrate::validate_gguf(&output_temp).expect("temporary GGUF validates");
    let hash = lmml_substrate::sha256_file(&output_temp).expect("hash");
    publish_no_clobber(&output_temp, &output).expect("publish");
    assert!(output.is_file());
    assert!(!output_temp.exists());

    let manifest = artifact_manifest(
        "qwen38-q8-test",
        "qwen38-27b",
        lmml_substrate::ModelRepresentation::Gguf,
        Some(lmml_substrate::QuantizationKind::Q8_0),
        hash.clone(),
        None,
        "fake-quantizer",
        "test",
        vec![hash],
        quantizer_args,
        &output,
        Some(lmml_substrate::ArtifactAdmission {
            backend: "llama.cpp".into(),
            backend_version: "test".into(),
            checked_at: "2026-08-25T00:00:00Z".into(),
        }),
    )
    .expect("artifact manifest");
    let registered =
        lmml_substrate::append_artifact_manifest(&artifact_root, &manifest).expect("register");
    assert!(registered.is_file());
}

#[tokio::test]
async fn admission_rejects_candidate_changed_during_backend_check() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("source");
    let data_root = dir.path().join("data");
    std::fs::create_dir_all(&source).expect("source");
    write_safetensors_fixture(&source);
    let substrate = lmml_substrate::import_safetensors(&source, "qwen38-27b").expect("substrate");
    let substrate_path = dir.path().join("substrate.json");
    std::fs::write(
        &substrate_path,
        lmml_substrate::manifest_json(&substrate).expect("manifest JSON"),
    )
    .expect("manifest");

    let output_temp = dir.path().join("candidate.tmp");
    let output = dir.path().join("candidate.gguf");
    std::fs::write(&output_temp, fixture_gguf()).expect("candidate");
    let hash = lmml_substrate::sha256_file(&output_temp).expect("hash");
    assert_eq!(
        super::candidate::record(
            super::candidate::RecordOptions {
                output_temp: &output_temp,
                output: &output,
                artifact_id: "qwen38-candidate",
                lineage_id: "qwen38-27b",
                parent_artifact: "qwen38-27b-safetensors",
                quantization: lmml_substrate::QuantizationKind::Q8_0,
                artifact_hash: hash,
                source_hash: substrate.model.canonical_manifest_hash.clone(),
                tool_version: "test",
                command_or_parameters: vec!["test".into()],
                json: false,
            },
            &data_root,
        ),
        0
    );

    let candidate_path = data_root.join("lmml/models/candidates/qwen38-candidate.json");
    let result = super::candidate::admit_with(
        &candidate_path,
        &substrate_path,
        &source,
        None,
        false,
        &data_root,
        &MutatingAdmission,
    )
    .await;

    assert_eq!(result, 1);
    assert!(!data_root
        .join("lmml/models/artifacts/qwen38-candidate.json")
        .exists());
}

#[test]
fn successor_derivation_requires_immutable_admission() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("successor");
    let data_root = dir.path().join("data");
    std::fs::create_dir_all(&source).expect("source");
    write_safetensors_fixture(&source);
    let successor =
        lmml_substrate::import_successor_safetensors(&source, "qwen38-successor-1", "qwen38-27b")
            .expect("successor import");

    assert!(matches!(
        require_admitted_successor(&successor, &data_root),
        Err(lmml_substrate::SubstrateError::SuccessorNotAdmitted(_))
    ));

    let admission = lmml_substrate::SuccessorManifest {
        schema_version: lmml_substrate::SCHEMA_VERSION,
        successor_lineage_id: "qwen38-successor-1".into(),
        parent_lineage_id: "qwen38-27b".into(),
        candidate_id: "candidate-1".into(),
        training_run_id: "train-1".into(),
        training_manifest_hash: lmml_substrate::Hash256::parse("e".repeat(64)).expect("hash"),
        candidate_manifest_hash: lmml_substrate::Hash256::parse("f".repeat(64)).expect("hash"),
        adapter_artifact_id: "adapter-1".into(),
        dataset_hash: lmml_substrate::Hash256::parse("d".repeat(64)).expect("hash"),
        seed: 42,
        training_config: std::collections::BTreeMap::new(),
        approved_allowlist: vec!["model.layers.*".into()],
        trainable_parameters: vec!["model.layers.0.self_attn.q_proj.lora_A".into()],
        requested_dtype: "bfloat16".into(),
        effective_load_dtype: "bfloat16".into(),
        merge_dtype: "bfloat16".into(),
        output_dtype: "bfloat16".into(),
        merge_tool: "scripts/merge_lora.py".into(),
        merge_tool_version: "sha256:test".into(),
        tensor_manifest_hash: successor.model.canonical_manifest_hash.clone(),
        merge_delta: lmml_substrate::MergeDelta {
            changed_tensor_count: 1,
            unchanged_tensor_count: 0,
            max_absolute_delta: 1.0,
            aggregate_norm_delta: 1.0,
        },
        equivalence_max_absolute_delta: 0.0,
        equivalence_tolerance: 1e-4,
        parent_baseline_id: "baseline-1".into(),
        parent_baseline_hash: lmml_substrate::Hash256::parse("b".repeat(64)).expect("hash"),
        successor_hash: successor.model.canonical_manifest_hash.clone(),
        regression: vec![lmml_substrate::RegressionResult {
            case_id: "anchor-1".into(),
            parent_metric: 1.0,
            candidate_metric: 1.0,
            delta: 0.0,
            maximum_degradation: 0.1,
            passed: true,
        }],
        admitted_at: "2026-08-25T00:00:00Z".into(),
    };
    let path = data_root.join("lmml/models/successors/qwen38-successor-1/successor_manifest.json");
    lmml_substrate::store_successor_manifest(&path, &admission).expect("store admission");
    require_admitted_successor(&successor, &data_root).expect("admitted successor");
}

#[cfg(unix)]
#[tokio::test]
async fn complete_quantized_derive_publishes_registers_and_rolls_back_conflicts() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("source");
    let tools = dir.path().join("tools");
    let data_root = dir.path().join("data");
    std::fs::create_dir_all(&source).expect("source");
    std::fs::create_dir_all(&tools).expect("tools");
    write_safetensors_fixture(&source);
    let substrate =
        lmml_substrate::import_safetensors(&source, "qwen38-27b").expect("import substrate");
    let manifest_path = dir.path().join("manifest.json");
    std::fs::write(
        &manifest_path,
        lmml_substrate::manifest_json(&substrate).expect("manifest JSON"),
    )
    .expect("manifest");
    let gguf_fixture = dir.path().join("fixture.gguf");
    std::fs::write(&gguf_fixture, fixture_gguf()).expect("GGUF fixture");

    let converter = tools.join("convert_hf_to_gguf.py");
    std::fs::write(
        &converter,
        format!("#!/bin/sh\ncp '{}' \"$3\"\n", gguf_fixture.display()),
    )
    .expect("converter");
    let quantizer = tools.join("llama-quantize");
    std::fs::write(
        &quantizer,
        "#!/bin/sh\nif [ \"${1:-}\" = --version ]; then echo fake-quantizer-1; exit 0; fi\nif [ \"${1:-}\" = --help ]; then echo Q8_0; exit 0; fi\ncp \"$1\" \"$2\"\n",
    )
    .expect("quantizer");
    let server = tools.join("llama-server");
    std::fs::write(&server, "#!/bin/sh\necho fake-server-1\n").expect("server");
    for executable in [&quantizer, &server] {
        let mut permissions = std::fs::metadata(executable)
            .expect("metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(executable, permissions).expect("permissions");
    }

    let admission = RecordingAdmission {
        calls: AtomicUsize::new(0),
    };
    let pending_output = dir.path().join("qwen38-q8-pending.gguf");
    let pending = derive_model_with(
        &manifest_path,
        &source,
        &pending_output,
        "qwen38-q8-pending",
        QuantizationArg::Q8_0,
        Some(&converter),
        Some(&quantizer),
        Some(&server),
        "/bin/sh",
        None,
        None,
        true,
        false,
        &data_root,
        &admission,
    )
    .await;
    assert_eq!(pending, 0);
    assert!(pending_output.is_file());
    assert!(data_root
        .join("lmml/models/candidates/qwen38-q8-pending.json")
        .is_file());
    assert!(!data_root.join("lmml/models/artifacts").exists());
    assert_eq!(admission.calls.load(Ordering::SeqCst), 0);
    let candidate_root = data_root.join("lmml/models/candidates");
    let first_candidate_path = candidate_root.join("qwen38-q8-pending.json");
    let mut second_candidate = lmml_substrate::parse_gguf_candidate_manifest_json(
        &std::fs::read_to_string(&first_candidate_path).expect("candidate record"),
    )
    .expect("candidate manifest");
    second_candidate.artifact.artifact_id = "qwen38-q8-pending-copy".into();
    let second_candidate_path =
        lmml_substrate::append_gguf_candidate_manifest(&candidate_root, &second_candidate)
            .expect("second candidate record");
    let verified = super::candidate::verify(
        &[first_candidate_path.clone(), second_candidate_path],
        &manifest_path,
        &source,
        false,
        &data_root,
    )
    .await;
    assert_eq!(verified, 0);
    assert_eq!(admission.calls.load(Ordering::SeqCst), 0);
    let admitted = super::candidate::admit_with(
        &first_candidate_path,
        &manifest_path,
        &source,
        Some(&server),
        false,
        &data_root,
        &admission,
    )
    .await;
    assert_eq!(admitted, 0);
    assert!(data_root
        .join("lmml/models/artifacts/qwen38-q8-pending.json")
        .is_file());
    assert_eq!(admission.calls.load(Ordering::SeqCst), 1);

    let output = dir.path().join("qwen38-q8.gguf");
    let result = derive_model_with(
        &manifest_path,
        &source,
        &output,
        "qwen38-q8-test",
        QuantizationArg::Q8_0,
        Some(&converter),
        Some(&quantizer),
        Some(&server),
        "/bin/sh",
        None,
        None,
        false,
        false,
        &data_root,
        &admission,
    )
    .await;
    assert_eq!(result, 0);
    assert!(output.is_file());
    assert!(data_root
        .join("lmml/models/artifacts/qwen38-27b-safetensors.json")
        .is_file());
    assert!(data_root
        .join("lmml/models/artifacts/qwen38-q8-test.json")
        .is_file());

    let conflicting_output = dir.path().join("qwen38-q8-conflict.gguf");
    let conflict = derive_model_with(
        &manifest_path,
        &source,
        &conflicting_output,
        "qwen38-q8-test",
        QuantizationArg::Q8_0,
        Some(&converter),
        Some(&quantizer),
        Some(&server),
        "/bin/sh",
        None,
        None,
        false,
        false,
        &data_root,
        &admission,
    )
    .await;
    assert_eq!(conflict, 1);
    assert!(!conflicting_output.exists());
    assert_eq!(admission.calls.load(Ordering::SeqCst), 3);
}

#[test]
fn rocm_converter_command_mounts_source_and_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let converter_root = dir.path().join("llama.cpp");
    let source = dir.path().join("source");
    let output = dir.path().join("output.gguf");
    std::fs::create_dir_all(&converter_root).expect("converter root");
    std::fs::create_dir_all(&source).expect("source");
    let converter = converter_root.join("convert_hf_to_gguf.py");
    std::fs::write(&converter, b"#!/usr/bin/env python3\n").expect("converter");
    let command = build_converter_command(
        "python3",
        &converter,
        &source,
        &output,
        QuantizationArg::F16,
        Some(Path::new("/usr/bin/docker")),
        Some("rocm/pytorch:test"),
    )
    .expect("container command");
    assert_eq!(command.0, PathBuf::from("/usr/bin/docker"));
    assert!(!command.1.iter().any(|arg| arg.starts_with("--device=")));
    assert!(command.1.iter().any(|arg| arg.contains("/lmml/source:ro")));
    assert!(command.1.iter().any(|arg| arg.contains("/lmml/output")));
    assert!(command
        .1
        .iter()
        .any(|arg| arg == "/lmml/output/output.gguf"));
}

#[test]
fn rocm_preflight_imports_and_reports_transformers() {
    assert!(container::CONVERTER_PREFLIGHT
        .contains("import sys, torch, numpy, safetensors, transformers, gguf"));
    assert!(container::CONVERTER_PREFLIGHT.contains("';transformers='"));
}

fn write_safetensors_fixture(root: &Path) {
    std::fs::write(
        root.join("config.json"),
        r#"{"model_type":"qwen3_5","architectures":["Qwen3_5ForConditionalGeneration"]}"#,
    )
    .expect("config");
    std::fs::write(root.join("tokenizer.json"), "tokenizer").expect("tokenizer");
    std::fs::write(
        root.join("model.safetensors.index.json"),
        r#"{"weight_map":{"layer.weight":"model-00001-of-00001.safetensors"}}"#,
    )
    .expect("index");
    let header = r#"{"layer.weight":{"dtype":"U8","shape":[4],"data_offsets":[0,4]}}"#;
    let mut shard = (header.len() as u64).to_le_bytes().to_vec();
    shard.extend(header.as_bytes());
    shard.extend([1, 2, 3, 4]);
    std::fs::write(root.join("model-00001-of-00001.safetensors"), shard).expect("shard");
}

fn fixture_gguf() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"GGUF");
    bytes.extend_from_slice(&3_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u64.to_le_bytes());
    bytes.extend_from_slice(&1_u64.to_le_bytes());
    write_gguf_string(&mut bytes, "general.architecture");
    bytes.extend_from_slice(&8_u32.to_le_bytes());
    write_gguf_string(&mut bytes, "llama");
    write_gguf_string(&mut bytes, "blk.0.weight");
    bytes.extend_from_slice(&1_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u64.to_le_bytes());
    bytes.extend_from_slice(&8_u32.to_le_bytes());
    bytes.extend_from_slice(&0_u64.to_le_bytes());
    bytes
}

fn write_gguf_string(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
    bytes.extend_from_slice(value.as_bytes());
}
