//! Verified GGUF derivation and append-only artifact registration.
//!
//! Conversion may run through local llama.cpp tooling or a validated ROCm
//! container. All outputs remain private until metadata and backend admission
//! succeed.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

mod admission;
mod candidate;
mod container;
mod manifest;

use admission::{validate_gguf_structure, GgufAdmissionProvider, LlamaServerAdmission};
use container::{build_converter_command, inspect_rocm_container};
use manifest::{artifact_manifest, canonical_source_artifact, ensure_source_artifact, timestamp};

const DEFAULT_ROCM_CONVERSION_IMAGE: &str =
    "rocm/pytorch:rocm7.2.4_ubuntu24.04_py3.12_pytorch_release_2.9.1";

pub(super) async fn admit_candidate(
    candidate_path: &Path,
    substrate_path: &Path,
    source: &Path,
    server: Option<&Path>,
    json: bool,
    data_root: &Path,
) -> i32 {
    candidate::admit(
        candidate_path,
        substrate_path,
        source,
        server,
        json,
        data_root,
    )
    .await
}

pub(super) async fn verify_candidate(
    candidate_paths: &[PathBuf],
    substrate_path: &Path,
    source: &Path,
    json: bool,
    data_root: &Path,
) -> i32 {
    candidate::verify(candidate_paths, substrate_path, source, json, data_root).await
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(crate) enum QuantizationArg {
    /// Unquantized F16 GGUF.
    F16,
    /// Unquantized BF16 GGUF where supported by the converter.
    Bf16,
    /// Q8_0 GGUF.
    Q8_0,
    /// Q6_K GGUF.
    Q6K,
    /// Q4_K_M GGUF.
    Q4KM,
}

impl QuantizationArg {
    fn kind(self) -> lmml_substrate::QuantizationKind {
        match self {
            Self::F16 => lmml_substrate::QuantizationKind::F16,
            Self::Bf16 => lmml_substrate::QuantizationKind::Bf16,
            Self::Q8_0 => lmml_substrate::QuantizationKind::Q8_0,
            Self::Q6K => lmml_substrate::QuantizationKind::Q6_K,
            Self::Q4KM => lmml_substrate::QuantizationKind::Q4_K_M,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::F16 => "F16",
            Self::Bf16 => "BF16",
            Self::Q8_0 => "Q8_0",
            Self::Q6K => "Q6_K",
            Self::Q4KM => "Q4_K_M",
        }
    }

    fn converter_dtype(self) -> &'static str {
        match self {
            Self::F16 | Self::Q8_0 | Self::Q6K | Self::Q4KM => "f16",
            Self::Bf16 => "bf16",
        }
    }

    fn is_quantized(self) -> bool {
        matches!(self, Self::Q8_0 | Self::Q6K | Self::Q4KM)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn derive_model(
    manifest_path: &Path,
    source: &Path,
    output: &Path,
    artifact_id: &str,
    quant: QuantizationArg,
    converter: Option<&Path>,
    quantizer: Option<&Path>,
    server: Option<&Path>,
    python: &str,
    rocm_container: Option<&Path>,
    rocm_image: Option<&str>,
    defer_admission: bool,
    json: bool,
) -> i32 {
    derive_model_with(
        manifest_path,
        source,
        output,
        artifact_id,
        quant,
        converter,
        quantizer,
        server,
        python,
        rocm_container,
        rocm_image,
        defer_admission,
        json,
        &managed_data_root(),
        &LlamaServerAdmission,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn derive_model_with<A: GgufAdmissionProvider>(
    manifest_path: &Path,
    source: &Path,
    output: &Path,
    artifact_id: &str,
    quant: QuantizationArg,
    converter: Option<&Path>,
    quantizer: Option<&Path>,
    server: Option<&Path>,
    python: &str,
    rocm_container: Option<&Path>,
    rocm_image: Option<&str>,
    defer_admission: bool,
    json: bool,
    data_root: &Path,
    admission: &A,
) -> i32 {
    let substrate = match read_substrate_manifest(manifest_path) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("model derive failed: {error}");
            return 1;
        }
    };
    if let Err(error) = require_admitted_successor(&substrate, data_root) {
        eprintln!("model derive refused: {error}");
        return 1;
    }
    if output.exists() {
        eprintln!(
            "model derive refused: output already exists: {}",
            output.display()
        );
        return 1;
    }
    if let Err(error) = lmml_substrate::validate_identifier(artifact_id) {
        eprintln!("model derive refused: invalid artifact ID: {error}");
        return 1;
    }
    let converter = converter
        .map(PathBuf::from)
        .unwrap_or_else(default_converter_path);
    if !converter.is_file() {
        eprintln!(
            "model derive refused: converter not found: {}",
            converter.display()
        );
        return 1;
    }
    if rocm_container.is_none() && rocm_image.is_some() {
        eprintln!("model derive refused: --rocm-image requires --rocm-container");
        return 1;
    }
    if let Some(runtime) = rocm_container {
        if !runtime.is_file() {
            eprintln!(
                "model derive refused: ROCm container runtime not found: {}",
                runtime.display()
            );
            return 1;
        }
    }
    let rocm_image = rocm_container.map(|_| rocm_image.unwrap_or(DEFAULT_ROCM_CONVERSION_IMAGE));
    let quantizer = quantizer
        .map(PathBuf::from)
        .unwrap_or_else(default_quantizer_path);
    if quant.is_quantized() && !quantizer.is_file() {
        eprintln!(
            "model derive refused: quantizer not found: {}",
            quantizer.display()
        );
        return 1;
    }
    if quant.is_quantized() {
        match quantizer_supports(&quantizer, quant).await {
            Ok(true) => {}
            Ok(false) => {
                eprintln!(
                    "model derive refused: installed llama-quantize does not advertise {}",
                    quant.label()
                );
                return 1;
            }
            Err(error) => {
                eprintln!("model derive refused: cannot probe llama-quantize: {error}");
                return 1;
            }
        }
    }
    let container_provenance = match (rocm_container, rocm_image) {
        (Some(runtime), Some(image)) => {
            match inspect_rocm_container(runtime, image, python, &converter).await {
                Ok(provenance) => Some(provenance),
                Err(error) => {
                    eprintln!("model derive refused: ROCm container preflight failed: {error}");
                    return 1;
                }
            }
        }
        (None, None) => None,
        _ => {
            eprintln!("model derive refused: incomplete ROCm container configuration");
            return 1;
        }
    };
    if let Err(error) = lmml_substrate::verify_safetensors(source, &substrate) {
        eprintln!("model derive refused: canonical substrate verification failed: {error}");
        return 1;
    }
    if let Some(parent) = output.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            eprintln!(
                "could not create output directory {}: {error}",
                parent.display()
            );
            return 1;
        }
    }

    let temporary_directory = match tempfile::Builder::new()
        .prefix(".lmml-derive-")
        .tempdir_in(output.parent().unwrap_or_else(|| Path::new(".")))
    {
        Ok(directory) => directory,
        Err(error) => {
            eprintln!("could not create private derivation directory: {error}");
            return 1;
        }
    };
    let output_temp = temporary_directory.path().join("output.gguf");
    if let Err(error) = fs::File::create(&output_temp) {
        eprintln!("could not create temporary GGUF output: {error}");
        return 1;
    }
    let intermediate = if quant.is_quantized() {
        let path = temporary_directory.path().join("intermediate.gguf");
        if let Err(error) = fs::File::create(&path) {
            eprintln!("could not create temporary conversion output: {error}");
            return 1;
        }
        Some(path)
    } else {
        None
    };
    let conversion_output = intermediate.as_deref().unwrap_or(&output_temp);
    let (converter_program, converter_args) = match build_converter_command(
        python,
        &converter,
        source,
        conversion_output,
        quant,
        rocm_container,
        rocm_image,
    ) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("model derive refused: {error}");
            return 1;
        }
    };
    let conversion = run_streamed(&converter_program, &converter_args, "[llama.cpp convert]").await;
    match conversion {
        Ok(result) if result.success => {}
        Ok(result) => {
            eprintln!("llama.cpp conversion failed: {}", result.tail.join(" | "));
            return 1;
        }
        Err(error) => {
            eprintln!("could not execute converter {python}: {error}");
            return 1;
        }
    }
    if !conversion_output.is_file() {
        eprintln!("converter did not produce {}", conversion_output.display());
        return 1;
    }

    let mut command_parameters = vec![
        "converter-program".into(),
        converter_program.to_string_lossy().into_owned(),
    ];
    command_parameters.extend(converter_args);
    if let Some(intermediate) = &intermediate {
        let quantizer_args = build_quantizer_args(intermediate, &output_temp, quant);
        let quantized = run_streamed(&quantizer, &quantizer_args, "[llama.cpp quantize]").await;
        match quantized {
            Ok(result) if result.success => {
                command_parameters.push("quantizer".into());
                command_parameters.extend(quantizer_args);
            }
            Ok(result) => {
                eprintln!("llama-quantize failed: {}", result.tail.join(" | "));
                return 1;
            }
            Err(error) => {
                eprintln!(
                    "could not execute quantizer {}: {error}",
                    quantizer.display()
                );
                return 1;
            }
        }
    }

    if let Err(error) = validate_gguf_structure(&output_temp).await {
        eprintln!("model derive failed structural GGUF validation: {error}");
        return 1;
    }
    let artifact_hash = match lmml_substrate::sha256_file(&output_temp) {
        Ok(hash) => hash,
        Err(error) => {
            eprintln!("could not hash derived artifact: {error}");
            return 1;
        }
    };
    let source_artifact_id = format!("{}-safetensors", substrate.model.lineage_id);
    let host_converter_revision =
        git_revision(converter.parent().unwrap_or_else(|| Path::new("."))).await;
    let quantizer_provenance = if quant.is_quantized() {
        let version = tool_version(&quantizer).await;
        let version = if version == "unknown" {
            format!("llama.cpp-{host_converter_revision}")
        } else {
            version
        };
        format!(
            "quantizer_path={}; quantizer_version={}",
            quantizer.display(),
            version
        )
    } else {
        "quantizer=not-used".into()
    };
    let converter_provenance = if let Some(provenance) = container_provenance {
        format!(
            "converter_runtime={}; container_runtime_version={}; converter_image={}; converter_image_identity={}; container_environment={}; host_converter_revision={}",
            provenance.runtime_path.display(),
            provenance.runtime_version,
            provenance.image,
            provenance.image_identity,
            provenance.environment,
            host_converter_revision,
        )
    } else {
        format!(
            "converter_path={}; converter_revision={}",
            converter.display(),
            host_converter_revision
        )
    };
    let python_provenance = if rocm_container.is_some() {
        "python=container-environment".to_string()
    } else {
        format!(
            "python={}; python_version={}",
            python,
            command_version(python).await
        )
    };
    let conversion_tool_version =
        format!("{converter_provenance}; {quantizer_provenance}; {python_provenance}");
    if defer_admission {
        return candidate::record(
            candidate::RecordOptions {
                output_temp: &output_temp,
                output,
                artifact_id,
                lineage_id: &substrate.model.lineage_id,
                parent_artifact: &source_artifact_id,
                quantization: quant.kind(),
                artifact_hash,
                source_hash: substrate.model.canonical_manifest_hash.clone(),
                tool_version: &conversion_tool_version,
                command_or_parameters: command_parameters,
                json,
            },
            data_root,
        );
    }
    let server_path = server
        .map(PathBuf::from)
        .unwrap_or_else(default_server_path);
    if let Err(error) = admission.admit(&output_temp, &server_path).await {
        eprintln!("model derive failed post-conversion admission: {error}");
        return 1;
    }
    let source_artifact = match canonical_source_artifact(&substrate, source) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("could not create source artifact manifest: {error}");
            return 1;
        }
    };
    let server_version = tool_version(&server_path).await;
    let tool_version = format!(
        "{conversion_tool_version}; server_path={}; server_version={server_version}",
        server_path.display()
    );
    let admitted_at = match timestamp() {
        Ok(timestamp) => timestamp,
        Err(error) => {
            eprintln!("could not create admission timestamp: {error}");
            return 1;
        }
    };
    let derived = match artifact_manifest(
        artifact_id,
        &substrate.model.lineage_id,
        lmml_substrate::ModelRepresentation::Gguf,
        Some(quant.kind()),
        artifact_hash.clone(),
        Some(source_artifact_id),
        "llama.cpp",
        &tool_version,
        vec![substrate.model.canonical_manifest_hash.clone()],
        command_parameters,
        output,
        Some(lmml_substrate::ArtifactAdmission {
            backend: "llama.cpp".to_string(),
            backend_version: server_version,
            checked_at: admitted_at,
        }),
    ) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("could not create derived artifact manifest: {error}");
            return 1;
        }
    };
    let artifact_root = data_root.join("lmml/models/artifacts");
    if let Err(error) = publish_no_clobber(&output_temp, output) {
        eprintln!("could not publish derived artifact: {error}");
        return 1;
    }
    if let Err(error) = ensure_source_artifact(&artifact_root, &source_artifact)
        .and_then(|_| lmml_substrate::append_artifact_manifest(&artifact_root, &derived))
    {
        eprintln!("could not register derived artifact: {error}");
        if let Err(cleanup_error) = fs::remove_file(output) {
            eprintln!(
                "could not roll back derived output {}: {cleanup_error}",
                output.display()
            );
        }
        return 1;
    }
    if json {
        match serde_json::to_string_pretty(&derived) {
            Ok(payload) => println!("{payload}"),
            Err(error) => {
                eprintln!("could not serialize artifact manifest: {error}");
                return 1;
            }
        }
    } else {
        println!(
            "derived {} ({})\nartifact: {}\nhash: {}",
            output.display(),
            quant.label(),
            derived.artifact.artifact_id,
            derived.artifact.artifact_hash
        );
    }
    0
}

fn publish_no_clobber(source: &Path, destination: &Path) -> Result<(), String> {
    fs::hard_link(source, destination).map_err(|error| {
        if destination.exists() {
            format!("destination already exists: {}", destination.display())
        } else {
            format!("atomic publication failed: {error}")
        }
    })?;
    if let Err(error) = fs::remove_file(source) {
        let rollback = fs::remove_file(destination)
            .map_err(|rollback| format!("; destination rollback also failed: {rollback}"))
            .err()
            .unwrap_or_default();
        return Err(format!(
            "could not remove temporary publication link: {error}{rollback}"
        ));
    }
    Ok(())
}

fn build_quantizer_args(
    intermediate: &Path,
    output_temp: &Path,
    quant: QuantizationArg,
) -> Vec<String> {
    vec![
        intermediate.to_string_lossy().into_owned(),
        output_temp.to_string_lossy().into_owned(),
        quant.label().into(),
    ]
}

fn require_admitted_successor(
    substrate: &lmml_substrate::SubstrateManifest,
    data_root: &Path,
) -> Result<(), lmml_substrate::SubstrateError> {
    let Some(parent) = substrate.model.parent.as_deref() else {
        return Ok(());
    };
    let path = data_root
        .join("lmml/models/successors")
        .join(&substrate.model.lineage_id)
        .join("successor_manifest.json");
    let payload = fs::read_to_string(&path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            lmml_substrate::SubstrateError::SuccessorNotAdmitted(substrate.model.lineage_id.clone())
        } else {
            lmml_substrate::SubstrateError::Io {
                path: path.clone(),
                source,
            }
        }
    })?;
    let admission = lmml_substrate::parse_successor_manifest_json(&payload)?;
    if admission.successor_lineage_id != substrate.model.lineage_id
        || admission.parent_lineage_id != parent
        || admission.successor_hash != substrate.model.canonical_manifest_hash
    {
        return Err(lmml_substrate::SubstrateError::SuccessorNotAdmitted(
            substrate.model.lineage_id.clone(),
        ));
    }
    Ok(())
}

struct ProcessResult {
    success: bool,
    tail: Vec<String>,
}

async fn run_streamed(
    program: impl AsRef<Path>,
    args: &[String],
    prefix: &str,
) -> Result<ProcessResult, String> {
    let mut child = Command::new(program.as_ref())
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{}: {error}", program.as_ref().display()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "converter stdout pipe unavailable".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "converter stderr pipe unavailable".to_string())?;
    let stdout_task = tokio::spawn(drain_process_lines(stdout, prefix.to_string()));
    let stderr_task = tokio::spawn(drain_process_lines(stderr, prefix.to_string()));
    let status = child
        .wait()
        .await
        .map_err(|error| format!("failed waiting for {}: {error}", program.as_ref().display()))?;
    let mut tail = stdout_task.await.map_err(|error| error.to_string())?;
    tail.extend(stderr_task.await.map_err(|error| error.to_string())?);
    Ok(ProcessResult {
        success: status.success(),
        tail,
    })
}

async fn drain_process_lines<R>(reader: R, prefix: String) -> Vec<String>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut lines = BufReader::new(reader).lines();
    let mut tail = std::collections::VecDeque::with_capacity(64);
    while let Ok(Some(line)) = lines.next_line().await {
        eprintln!("{prefix} {line}");
        if tail.len() == 64 {
            tail.pop_front();
        }
        tail.push_back(line);
    }
    tail.into_iter().collect()
}

fn default_quantizer_path() -> PathBuf {
    managed_data_root().join("lmml/llama.cpp/build/bin/llama-quantize")
}

fn default_converter_path() -> PathBuf {
    managed_data_root().join("lmml/llama.cpp/convert_hf_to_gguf.py")
}

fn default_server_path() -> PathBuf {
    managed_data_root().join("lmml/llama.cpp/build/bin/llama-server")
}

async fn tool_version(path: &Path) -> String {
    Command::new(path)
        .arg("--version")
        .output()
        .await
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|version| version.trim().to_string())
        .filter(|version| !version.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

async fn quantizer_supports(path: &Path, quant: QuantizationArg) -> std::io::Result<bool> {
    probe_quantizer_help(Command::new(path).arg("--help"), quant).await
}

async fn probe_quantizer_help(
    command: &mut Command,
    quant: QuantizationArg,
) -> std::io::Result<bool> {
    let output = command.output().await?;
    // Some quantizers print usage to stderr and return nonzero for --help.
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(text
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| word == quant.label()))
}

async fn command_version(command: &str) -> String {
    Command::new(command)
        .arg("--version")
        .output()
        .await
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let value = if stdout.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            value.trim().to_string()
        })
        .filter(|version| !version.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

async fn git_revision(root: &Path) -> String {
    Command::new("git")
        .args(["-C", &root.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .await
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|revision| revision.trim().to_string())
        .filter(|revision| !revision.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn read_substrate_manifest(path: &Path) -> Result<lmml_substrate::SubstrateManifest, String> {
    let payload =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    lmml_substrate::parse_manifest_json(&payload)
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn managed_data_root() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests;
