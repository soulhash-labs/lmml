//! Scriptable model-substrate lifecycle commands.
//!
//! This module imports, inspects, and verifies canonical Safetensors manifests.
//! GGUF conversion and artifact admission live in the private [`derive`]
//! module.

mod artifacts;
mod baseline;
mod derive;
mod successor;

use std::path::{Path, PathBuf};

use clap::Subcommand;
use derive::{derive_model, QuantizationArg};
use serde::de::DeserializeOwned;

/// Commands for canonical model substrate registration and inspection.
#[derive(Debug, Subcommand)]
pub(crate) enum ModelCommand {
    /// Import a canonical Safetensors directory and immutably register its manifest.
    Import {
        /// Root directory containing config.json and Safetensors files.
        path: PathBuf,
        /// Stable conceptual lineage identifier.
        #[arg(long)]
        lineage_id: String,
        /// Explicit parent lineage for a successor checkpoint.
        #[arg(long)]
        parent: Option<String>,
        /// Manifest output path. Defaults to LMML's managed data directory.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Emit the manifest as JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Inspect a persisted substrate manifest.
    Inspect {
        /// Path to a substrate manifest JSON file.
        manifest: PathBuf,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect source tokenizer and chat-template assets without executing them.
    InspectTemplate {
        /// Root directory containing tokenizer_config.json and optional template assets.
        source: PathBuf,
        /// Optional deployed GGUF whose embedded templates should be compared.
        #[arg(long)]
        deployed: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Verify rendered prompt bytes and token IDs using the exact running llama-server.
    VerifyTemplate {
        /// Base URL of the private llama-server used for the verification.
        #[arg(long)]
        endpoint: String,
        /// Exact llama-server executable used by that instance.
        #[arg(long)]
        binary: PathBuf,
        /// Exact GGUF model loaded by that instance.
        #[arg(long)]
        model: PathBuf,
        /// JSON fixture array containing messages, rendered_prompt_hash, and token_ids.
        #[arg(long)]
        fixtures: PathBuf,
        /// Optional bearer token for a protected llama-server.
        #[arg(long)]
        api_key: Option<String>,
        /// Emit machine-readable evidence.
        #[arg(long)]
        json: bool,
    },
    /// Sign and persist an explicit template/runtime approval receipt.
    ApproveTemplate {
        /// JSON PromptConfiguration produced by inspection/review tooling.
        #[arg(long)]
        prompt: PathBuf,
        /// JSON RuntimeConfiguration for the exact launch.
        #[arg(long)]
        runtime: PathBuf,
        /// JSON DeploymentManifest for the immutable snapshot.
        #[arg(long)]
        deployment: PathBuf,
        /// Operator-pinned trust-root JSON.
        #[arg(long)]
        trust_root: PathBuf,
        /// Operator-held Ed25519 PKCS#8 private key.
        #[arg(long)]
        private_key: PathBuf,
        /// Stable receipt identifier.
        #[arg(long)]
        receipt_id: String,
        /// Monotonic receipt sequence.
        #[arg(long)]
        sequence: u64,
        /// Authorized reviewer identity.
        #[arg(long)]
        reviewer_id: String,
        /// Approval policy version.
        #[arg(long, default_value = "template-approval-v1")]
        policy_version: String,
        /// Validation-suite identity.
        #[arg(long, default_value = "manual-review-v1")]
        validation_suite_id: String,
        /// Receipt storage directory.
        #[arg(long)]
        store_dir: PathBuf,
        /// Protected receipt sequence anchor.
        #[arg(long)]
        anchor: PathBuf,
        /// Content-addressed deployment snapshot root.
        #[arg(long)]
        snapshot_root: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Optional managed bundle output for approved launch.
        #[arg(long)]
        bundle_out: Option<PathBuf>,
        /// Environment variable containing the private backend bearer token.
        #[arg(long, default_value = "LMML_BACKEND_API_KEY")]
        backend_api_key_env: String,
        /// Public gateway port recorded in the bundle.
        #[arg(long, default_value_t = 8080)]
        public_port: u16,
        /// Private backend port recorded in the bundle.
        #[arg(long, default_value_t = 1200)]
        backend_port: u16,
        /// Context size recorded in the bundle.
        #[arg(long, default_value_t = 262_144)]
        context: u32,
        /// GPU layer setting recorded in the bundle.
        #[arg(long, default_value_t = -1)]
        gpu_layers: i32,
        /// Worker thread setting recorded in the bundle.
        #[arg(long, default_value_t = 0)]
        threads: usize,
    },
    /// Rotate the pinned approval trust root through an old-key-signed migration.
    RotateApprovalTrustRoot {
        /// Current operator trust-root JSON.
        #[arg(long)]
        old_root: PathBuf,
        /// Current operator Ed25519 PKCS#8 private key.
        #[arg(long)]
        old_private_key: PathBuf,
        /// Identifier for the replacement key.
        #[arg(long)]
        new_key_id: String,
        /// Replacement trust-root JSON destination.
        #[arg(long)]
        new_root_out: PathBuf,
        /// Replacement private-key destination.
        #[arg(long)]
        new_private_key_out: PathBuf,
        /// Signed migration record destination.
        #[arg(long)]
        migration_out: PathBuf,
        /// Monotonic migration sequence.
        #[arg(long)]
        sequence: u64,
    },
    /// Compute current template/runtime/deployment admission without launching.
    TemplateStatus {
        /// JSON PromptConfiguration.
        #[arg(long)]
        prompt: PathBuf,
        /// JSON RuntimeConfiguration.
        #[arg(long)]
        runtime: PathBuf,
        /// JSON DeploymentManifest.
        #[arg(long)]
        deployment: PathBuf,
        /// Signed approval receipt JSON.
        #[arg(long)]
        receipt: PathBuf,
        /// Pinned approval trust root JSON.
        #[arg(long)]
        trust_root: PathBuf,
        /// Optional signed revocation state JSON.
        #[arg(long)]
        revocation_state: Option<PathBuf>,
        /// Optional content-addressed snapshot root to verify before status.
        #[arg(long)]
        snapshot_root: Option<PathBuf>,
        /// Emit machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Inspect a launch-free qualification journal and transaction document.
    QualificationStatus {
        /// Durable qualification operation journal.
        #[arg(long)]
        journal: PathBuf,
        /// External journal anti-rollback anchor.
        #[arg(long)]
        anchor: PathBuf,
        /// Persisted qualification transaction document.
        #[arg(long)]
        transaction: PathBuf,
        /// Current authorization sequence.
        #[arg(long)]
        authorization_sequence: u64,
        /// Current revocation epoch.
        #[arg(long)]
        revocation_epoch: u64,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Validate a complete qualification package without probing or launching.
    QualificationPreflight {
        /// Versioned qualification package JSON.
        #[arg(long)]
        package: PathBuf,
        /// Require an explicit operator activation record.
        #[arg(long)]
        require_activation: bool,
        /// Durable external activation anti-replay anchor.
        #[arg(long)]
        activation_anchor: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Assemble an unsigned review package without probing or launching.
    QualificationPackageAssemble {
        /// JSON qualification transaction input.
        #[arg(long)]
        input: PathBuf,
        /// Public trust-root JSON.
        #[arg(long)]
        trust_root: PathBuf,
        /// Independent public trust-root JSON for operator activation.
        #[arg(long)]
        operator_trust_root: PathBuf,
        /// Optional public CMIO signer trust-root JSON.
        #[arg(long)]
        cmio_trust_root: Option<PathBuf>,
        /// Versioned CMIO admission policy identifier.
        #[arg(long)]
        cmio_policy_id: String,
        /// Hash of the versioned CMIO admission policy.
        #[arg(long)]
        cmio_policy_hash: String,
        /// Versioned trusted-time policy identifier.
        #[arg(long, default_value = "lmml/system-clock/v1")]
        time_policy_id: String,
        /// Maximum permitted activation clock skew.
        #[arg(long, default_value_t = 300)]
        time_max_skew_seconds: u64,
        /// Maximum activation age at preflight.
        #[arg(long, default_value_t = 3600)]
        time_max_age_seconds: u64,
        /// Stable package identifier.
        #[arg(long)]
        package_id: String,
        /// External authorization-anchor hash.
        #[arg(long)]
        authorization_anchor_hash: String,
        /// External revocation-anchor hash.
        #[arg(long)]
        revocation_anchor_hash: String,
        /// External activation-anchor hash.
        #[arg(long)]
        activation_anchor_hash: String,
        /// Destination package JSON. Must not already exist.
        #[arg(long)]
        output: PathBuf,
        /// Emit machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Sign the runtime authorization and publish an immutable package store entry.
    QualificationPackageSign {
        /// Unsigned qualification package JSON.
        #[arg(long)]
        package: PathBuf,
        /// Public trust-root JSON.
        #[arg(long)]
        trust_root: PathBuf,
        /// Protected signer reference (`fd:<n>` or explicit `file:<path>` backend).
        #[arg(long)]
        signing_key_ref: String,
        /// Content-addressed package-store root.
        #[arg(long)]
        store_dir: PathBuf,
        /// Emit machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Sign a separate operator activation envelope for a signed package.
    QualificationPackageActivate {
        /// Signed qualification package JSON.
        #[arg(long)]
        package: PathBuf,
        /// Public trust-root JSON.
        #[arg(long)]
        trust_root: PathBuf,
        /// Independent public trust-root JSON for operator activation.
        #[arg(long)]
        operator_trust_root: PathBuf,
        /// Protected signer reference (`fd:<n>` or explicit `file:<path>` backend).
        #[arg(long)]
        signing_key_ref: String,
        /// Stable operator activation identifier.
        #[arg(long)]
        activation_id: String,
        /// Operator identity.
        #[arg(long)]
        operator_id: String,
        /// Durable external activation anti-replay anchor.
        #[arg(long)]
        activation_anchor: PathBuf,
        /// Output activated package JSON. Must not already exist.
        #[arg(long)]
        output: PathBuf,
        /// Emit machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Initialize the external activation anchor through a signed ceremony.
    QualificationActivationAnchorInitialize {
        /// Independent operator trust-root JSON that owns activation sequencing.
        #[arg(long)]
        operator_trust_root: PathBuf,
        /// Protected signer reference (`fd:<n>` or explicit `file:<path>` backend).
        #[arg(long)]
        signing_key_ref: String,
        /// Non-zero revocation-state hash accepted by the ceremony.
        #[arg(long)]
        revocation_state_hash: String,
        /// Destination anchor. It must not already exist.
        #[arg(long)]
        output: PathBuf,
        /// Emit machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Execute the complete launch-free qualification lifecycle from a JSON input.
    QualificationSimulate {
        /// JSON qualification transaction input.
        #[arg(long)]
        input: PathBuf,
        /// Stable transaction identifier.
        #[arg(long)]
        transaction_id: String,
        /// Durable qualification operation journal.
        #[arg(long)]
        journal: PathBuf,
        /// External journal anti-rollback anchor.
        #[arg(long)]
        anchor: PathBuf,
        /// Persisted qualification transaction document.
        #[arg(long)]
        transaction: PathBuf,
        /// Current authorization sequence.
        #[arg(long)]
        authorization_sequence: u64,
        /// Current revocation epoch.
        #[arg(long)]
        revocation_epoch: u64,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Recover an incomplete launch-free qualification transaction.
    QualificationRecover {
        /// Durable qualification operation journal.
        #[arg(long)]
        journal: PathBuf,
        /// External journal anti-rollback anchor.
        #[arg(long)]
        anchor: PathBuf,
        /// Persisted qualification transaction document.
        #[arg(long)]
        transaction: PathBuf,
        /// Quarantine root for partial receipts.
        #[arg(long)]
        quarantine_root: PathBuf,
        /// Current authorization sequence.
        #[arg(long)]
        authorization_sequence: u64,
        /// Current revocation epoch.
        #[arg(long)]
        revocation_epoch: u64,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Re-hash a canonical directory and compare it with its manifest.
    Verify {
        /// Root directory containing the canonical Safetensors files.
        path: PathBuf,
        /// Path to the substrate manifest JSON file.
        #[arg(long)]
        manifest: PathBuf,
        /// Emit a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Show the conceptual model identity recorded by a manifest.
    Lineage {
        /// Path to a substrate manifest JSON file.
        manifest: PathBuf,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Convert a verified canonical Safetensors substrate into a GGUF artifact.
    Derive {
        /// Canonical substrate manifest JSON.
        #[arg(long)]
        manifest: PathBuf,
        /// Canonical Safetensors directory.
        #[arg(long)]
        source: PathBuf,
        /// New GGUF output path. It must not already exist.
        #[arg(long)]
        output: PathBuf,
        /// Stable derived artifact identifier.
        #[arg(long)]
        artifact_id: String,
        /// GGUF precision or quantization.
        #[arg(long, value_enum)]
        quant: QuantizationArg,
        /// Path to llama.cpp's convert_hf_to_gguf.py.
        #[arg(long)]
        converter: Option<PathBuf>,
        /// Path to llama-quantize for quantized outputs.
        #[arg(long)]
        quantizer: Option<PathBuf>,
        /// Path to llama-server used to prove the GGUF can be opened.
        #[arg(long)]
        server: Option<PathBuf>,
        /// Python executable used for conversion.
        #[arg(long, default_value = "python3")]
        python: String,
        /// Container runtime for full-model conversion, such as docker or podman.
        #[arg(long)]
        rocm_container: Option<PathBuf>,
        /// Image used with --rocm-container. Defaults to LMML's validated ROCm image.
        #[arg(long)]
        rocm_image: Option<String>,
        /// Publish an immutable candidate without loading it in llama.cpp.
        #[arg(long)]
        defer_admission: bool,
        /// Emit the artifact manifest as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Admit a pending GGUF candidate and register it in the runnable artifact DAG.
    AdmitArtifact {
        /// Immutable pending candidate manifest.
        #[arg(long)]
        candidate: PathBuf,
        /// Canonical substrate manifest JSON.
        #[arg(long)]
        manifest: PathBuf,
        /// Canonical Safetensors directory.
        #[arg(long)]
        source: PathBuf,
        /// Path to llama-server used for tensor and backend admission.
        #[arg(long)]
        server: Option<PathBuf>,
        /// Emit the artifact manifest as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Verify a pending GGUF candidate without loading it in a backend.
    VerifyCandidate {
        /// Immutable pending candidate manifest. Repeat to verify a batch.
        #[arg(long)]
        candidate: Vec<PathBuf>,
        /// Canonical substrate manifest JSON.
        #[arg(long)]
        manifest: PathBuf,
        /// Canonical Safetensors directory.
        #[arg(long)]
        source: PathBuf,
        /// Emit a machine-readable verification report.
        #[arg(long)]
        json: bool,
    },
    /// List validated append-only artifact records.
    Artifacts {
        /// Restrict output to one conceptual lineage.
        #[arg(long)]
        lineage_id: Option<String>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect and finite-check a LoRA adapter Safetensors payload.
    InspectAdapter {
        /// Adapter Safetensors file.
        path: PathBuf,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Execute and persist a deterministic pristine baseline.
    Baseline {
        /// Exact admitted GGUF artifact ID.
        #[arg(long)]
        artifact_id: String,
        /// Stable baseline identifier.
        #[arg(long)]
        baseline_id: String,
        /// JSON array of objects containing case_id and prompt.
        #[arg(long)]
        prompts: PathBuf,
        /// llama-cli executable used for deterministic inference.
        #[arg(long)]
        cli: Option<PathBuf>,
        /// Baseline manifest destination.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Maximum generated tokens per case.
        #[arg(long, default_value_t = 32)]
        predict: u32,
        /// GPU layers passed to llama-cli. Use 0 for a CPU baseline.
        #[arg(long, default_value_t = -1)]
        gpu_layers: i32,
        /// Emit the baseline manifest as JSON.
        #[arg(long)]
        json: bool,
        /// Additional llama-cli arguments after `--`.
        #[arg(last = true)]
        extra_args: Vec<String>,
    },
    /// Authorize the trainable inventory before successor optimization starts.
    AuthorizeSuccessorTraining {
        /// Canonical parent substrate manifest.
        #[arg(long)]
        base_manifest: PathBuf,
        /// Proposed training authorization JSON.
        #[arg(long)]
        authorization: PathBuf,
        /// Immutable authorization destination.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Validate and register a completed training-side adapter report.
    TrainSuccessor {
        /// Canonical parent substrate manifest.
        #[arg(long)]
        base_manifest: PathBuf,
        /// Immutable pre-optimization authorization manifest.
        #[arg(long)]
        authorization: PathBuf,
        /// Training-run JSON emitted by the controlled trainer.
        #[arg(long)]
        report: PathBuf,
        /// Immutable training manifest destination.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Validate and register a candidate-only successor merge.
    MergeSuccessor {
        /// Canonical parent substrate manifest.
        #[arg(long)]
        base_manifest: PathBuf,
        /// Canonical parent Safetensors directory, used for identity verification.
        #[arg(long)]
        base_source: PathBuf,
        /// Validated training-run manifest.
        #[arg(long)]
        training_manifest: PathBuf,
        /// Pre-optimization authorization consumed by the training run.
        /// Defaults to the managed authorization named by the training manifest.
        #[arg(long)]
        authorization: Option<PathBuf>,
        /// New merged candidate Safetensors directory.
        #[arg(long)]
        candidate: PathBuf,
        /// New conceptual lineage for the candidate successor.
        #[arg(long)]
        successor_lineage_id: String,
        /// Stable candidate merge identifier.
        #[arg(long)]
        candidate_id: String,
        /// Merge delta, dtype, and equivalence report from merge_lora.py.
        #[arg(long)]
        report: PathBuf,
        /// Immutable candidate manifest destination.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Admit a successor after regression against its parent baseline.
    AdmitSuccessor {
        /// Validated candidate merge manifest.
        #[arg(long)]
        candidate_manifest: PathBuf,
        /// Frozen pristine parent baseline.
        #[arg(long)]
        baseline_manifest: PathBuf,
        /// Successor admission report with regression results.
        #[arg(long)]
        report: PathBuf,
        /// Immutable successor admission destination.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Execute a model-substrate command and return its process exit code.
pub(crate) async fn run(command: ModelCommand) -> i32 {
    match command {
        ModelCommand::Import {
            path,
            lineage_id,
            parent,
            manifest,
            json,
        } => import_model(path, lineage_id, parent, manifest, json),
        ModelCommand::Inspect { manifest, json } => inspect_model(&manifest, json),
        ModelCommand::InspectTemplate {
            source,
            deployed,
            json,
        } => inspect_template(&source, deployed.as_deref(), json).await,
        ModelCommand::VerifyTemplate {
            endpoint,
            binary,
            model,
            fixtures,
            api_key,
            json,
        } => {
            crate::template::verify(
                &endpoint,
                &binary,
                &model,
                &fixtures,
                api_key.as_deref(),
                json,
            )
            .await
        }
        ModelCommand::ApproveTemplate {
            prompt,
            runtime,
            deployment,
            trust_root,
            private_key,
            receipt_id,
            sequence,
            reviewer_id,
            policy_version,
            validation_suite_id,
            store_dir,
            anchor,
            snapshot_root,
            json,
            bundle_out,
            backend_api_key_env,
            public_port,
            backend_port,
            context,
            gpu_layers,
            threads,
        } => approve_template(ApproveTemplateOptions {
            prompt: &prompt,
            runtime: &runtime,
            deployment: &deployment,
            trust_root: &trust_root,
            private_key: &private_key,
            receipt_id: &receipt_id,
            sequence,
            reviewer_id: &reviewer_id,
            policy_version: &policy_version,
            validation_suite_id: &validation_suite_id,
            store_dir: &store_dir,
            anchor: &anchor,
            snapshot_root,
            json,
            bundle_out,
            backend_api_key_env,
            public_port,
            backend_port,
            context,
            gpu_layers,
            threads,
        }),
        ModelCommand::TemplateStatus {
            prompt,
            runtime,
            deployment,
            receipt,
            trust_root,
            revocation_state,
            snapshot_root,
            json,
        } => template_status(TemplateStatusOptions {
            prompt: &prompt,
            runtime: &runtime,
            deployment: &deployment,
            receipt: &receipt,
            trust_root: &trust_root,
            revocation_state: revocation_state.as_deref(),
            snapshot_root: snapshot_root.as_deref(),
            json,
        }),
        ModelCommand::QualificationStatus {
            journal,
            anchor,
            transaction,
            authorization_sequence,
            revocation_epoch,
            json,
        } => qualification_status(
            &journal,
            &anchor,
            &transaction,
            authorization_sequence,
            revocation_epoch,
            json,
        ),
        ModelCommand::QualificationPreflight {
            package,
            require_activation,
            activation_anchor,
            json,
        } => qualification_preflight(
            &package,
            require_activation,
            activation_anchor.as_deref(),
            json,
        ),
        ModelCommand::QualificationPackageAssemble {
            input,
            trust_root,
            operator_trust_root,
            cmio_trust_root,
            cmio_policy_id,
            cmio_policy_hash,
            time_policy_id,
            time_max_skew_seconds,
            time_max_age_seconds,
            package_id,
            authorization_anchor_hash,
            revocation_anchor_hash,
            activation_anchor_hash,
            output,
            json,
        } => qualification_package_assemble(QualificationPackageAssembly {
            input_path: &input,
            trust_root_path: &trust_root,
            operator_trust_root_path: &operator_trust_root,
            cmio_trust_root_path: cmio_trust_root.as_deref(),
            cmio_policy_id: &cmio_policy_id,
            cmio_policy_hash: &cmio_policy_hash,
            time_policy_id: &time_policy_id,
            time_max_skew_seconds,
            time_max_age_seconds,
            package_id: &package_id,
            authorization_anchor: &authorization_anchor_hash,
            revocation_anchor: &revocation_anchor_hash,
            activation_anchor: &activation_anchor_hash,
            output: &output,
            json,
        }),
        ModelCommand::QualificationPackageSign {
            package,
            trust_root,
            signing_key_ref,
            store_dir,
            json,
        } => qualification_package_sign(&package, &trust_root, &signing_key_ref, &store_dir, json),
        ModelCommand::QualificationPackageActivate {
            package,
            trust_root,
            operator_trust_root,
            signing_key_ref,
            activation_id,
            operator_id,
            activation_anchor,
            output,
            json,
        } => qualification_package_activate(QualificationPackageActivationOptions {
            package: &package,
            trust_root: &trust_root,
            operator_trust_root: &operator_trust_root,
            signing_key_ref: &signing_key_ref,
            activation_id: &activation_id,
            operator_id: &operator_id,
            activation_anchor: &activation_anchor,
            output: &output,
            json,
        }),
        ModelCommand::QualificationActivationAnchorInitialize {
            operator_trust_root,
            signing_key_ref,
            revocation_state_hash,
            output,
            json,
        } => qualification_activation_anchor_initialize(
            &operator_trust_root,
            &signing_key_ref,
            &revocation_state_hash,
            &output,
            json,
        ),
        ModelCommand::QualificationSimulate {
            input,
            transaction_id,
            journal,
            anchor,
            transaction,
            authorization_sequence,
            revocation_epoch,
            json,
        } => qualification_simulate(QualificationSimulateOptions {
            input: &input,
            transaction_id: &transaction_id,
            journal: &journal,
            anchor: &anchor,
            transaction: &transaction,
            authorization_sequence,
            revocation_epoch,
            json,
        }),
        ModelCommand::QualificationRecover {
            journal,
            anchor,
            transaction,
            quarantine_root,
            authorization_sequence,
            revocation_epoch,
            json,
        } => qualification_recover(
            &journal,
            &anchor,
            &transaction,
            &quarantine_root,
            authorization_sequence,
            revocation_epoch,
            json,
        ),
        ModelCommand::RotateApprovalTrustRoot {
            old_root,
            old_private_key,
            new_key_id,
            new_root_out,
            new_private_key_out,
            migration_out,
            sequence,
        } => rotate_approval_trust_root(
            &old_root,
            &old_private_key,
            &new_key_id,
            &new_root_out,
            &new_private_key_out,
            &migration_out,
            sequence,
        ),
        ModelCommand::Verify {
            path,
            manifest,
            json,
        } => verify_model(&path, &manifest, json),
        ModelCommand::Lineage { manifest, json } => show_lineage(&manifest, json),
        ModelCommand::Derive {
            manifest,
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
        } => {
            derive_model(
                &manifest,
                &source,
                &output,
                &artifact_id,
                quant,
                converter.as_deref(),
                quantizer.as_deref(),
                server.as_deref(),
                &python,
                rocm_container.as_deref(),
                rocm_image.as_deref(),
                defer_admission,
                json,
            )
            .await
        }
        ModelCommand::AdmitArtifact {
            candidate,
            manifest,
            source,
            server,
            json,
        } => {
            derive::admit_candidate(
                &candidate,
                &manifest,
                &source,
                server.as_deref(),
                json,
                &managed_data_root(),
            )
            .await
        }
        ModelCommand::VerifyCandidate {
            candidate,
            manifest,
            source,
            json,
        } => {
            derive::verify_candidate(&candidate, &manifest, &source, json, &managed_data_root())
                .await
        }
        ModelCommand::Artifacts { lineage_id, json } => {
            artifacts::list(lineage_id.as_deref(), &managed_data_root(), json)
        }
        ModelCommand::InspectAdapter { path, json } => successor::inspect_adapter(&path, json),
        ModelCommand::Baseline {
            artifact_id,
            baseline_id,
            prompts,
            cli,
            output,
            predict,
            gpu_layers,
            json,
            extra_args,
        } => {
            baseline::run(
                baseline::BaselineOptions {
                    artifact_id: &artifact_id,
                    baseline_id: &baseline_id,
                    prompts: &prompts,
                    cli: cli.as_deref(),
                    output: output.as_deref(),
                    predict,
                    gpu_layers,
                    extra_args: &extra_args,
                    json,
                },
                &managed_data_root(),
            )
            .await
        }
        ModelCommand::AuthorizeSuccessorTraining {
            base_manifest,
            authorization,
            output,
            json,
        } => successor::authorize_training(
            &base_manifest,
            &authorization,
            output.as_deref(),
            &managed_data_root(),
            json,
        ),
        ModelCommand::TrainSuccessor {
            base_manifest,
            authorization,
            report,
            output,
            json,
        } => successor::register_training(
            &base_manifest,
            &authorization,
            &report,
            output.as_deref(),
            &managed_data_root(),
            json,
        ),
        ModelCommand::MergeSuccessor {
            base_manifest,
            base_source,
            training_manifest,
            authorization,
            candidate,
            successor_lineage_id,
            candidate_id,
            report,
            output,
            json,
        } => successor::register_candidate(
            successor::CandidateOptions {
                base_manifest: &base_manifest,
                base_source: &base_source,
                training_manifest: &training_manifest,
                authorization_manifest: authorization.as_deref(),
                candidate_path: &candidate,
                successor_lineage_id: &successor_lineage_id,
                candidate_id: &candidate_id,
                report: &report,
                output: output.as_deref(),
                json,
            },
            &managed_data_root(),
        ),
        ModelCommand::AdmitSuccessor {
            candidate_manifest,
            baseline_manifest,
            report,
            output,
            json,
        } => successor::admit(
            &candidate_manifest,
            &baseline_manifest,
            &report,
            output.as_deref(),
            &managed_data_root(),
            json,
        ),
    }
}

fn import_model(
    path: PathBuf,
    lineage_id: String,
    parent: Option<String>,
    manifest_path: Option<PathBuf>,
    json: bool,
) -> i32 {
    let imported = match parent.as_deref() {
        Some(parent) => lmml_substrate::import_successor_safetensors(&path, &lineage_id, parent),
        None => lmml_substrate::import_safetensors_with_progress(&path, &lineage_id, |progress| {
            eprintln!(
                "[model-import] hashed {}/{} shards ({:.2}/{:.2} GiB): {}",
                progress.shards_completed,
                progress.shards_total,
                progress.bytes_hashed as f64 / 1024_f64.powi(3),
                progress.total_bytes as f64 / 1024_f64.powi(3),
                progress.current_shard
            );
        }),
    };
    let imported = match imported {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("model import failed: {error}");
            return 1;
        }
    };
    let manifest_path = manifest_path.unwrap_or_else(|| {
        default_substrate_manifest_path(&managed_data_root(), &imported.model.lineage_id)
    });
    if let Err(error) = lmml_substrate::store_substrate_manifest(&manifest_path, &imported) {
        eprintln!(
            "could not register manifest {}: {error}",
            manifest_path.display()
        );
        return 1;
    }
    let payload = match lmml_substrate::manifest_json(&imported) {
        Ok(payload) => payload,
        Err(error) => {
            eprintln!("could not serialize substrate manifest: {error}");
            return 1;
        }
    };
    if json {
        println!("{payload}");
    } else {
        println!(
            "imported {} as {}\nmanifest: {}\ntensors: {}\nparameters: {}",
            path.display(),
            imported.model.lineage_id,
            manifest_path.display(),
            imported.tensor_count,
            imported.parameter_count
        );
    }
    0
}

fn inspect_model(path: &Path, json: bool) -> i32 {
    let substrate = match read_substrate_manifest(path) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("model inspect failed: {error}");
            return 1;
        }
    };
    if json {
        match lmml_substrate::manifest_json(&substrate) {
            Ok(payload) => println!("{payload}"),
            Err(error) => {
                eprintln!("could not serialize substrate manifest: {error}");
                return 1;
            }
        }
    } else {
        println!("lineage: {}", substrate.model.lineage_id);
        println!("model: {}", substrate.model.model_name);
        println!("manifest hash: {}", substrate.model.canonical_manifest_hash);
        println!(
            "architecture: {}",
            substrate
                .architecture
                .model_type
                .as_deref()
                .unwrap_or("unknown")
        );
        println!("shards: {}", substrate.shards.len());
        println!("auxiliary files: {}", substrate.auxiliary_files.len());
        println!("tensors: {}", substrate.tensor_count);
        println!("parameters: {}", substrate.parameter_count);
    }
    0
}

async fn inspect_template(source: &Path, deployed: Option<&Path>, json: bool) -> i32 {
    let inspection = match lmml_substrate::inspect_template_source(source) {
        Ok(inspection) => inspection,
        Err(error) => {
            eprintln!("template inspection failed: {error}");
            return 1;
        }
    };
    let deployed_templates = if let Some(deployed) = deployed {
        match lmml_models::parse_gguf_metadata(deployed).await {
            Ok(metadata) => Some(metadata.chat_templates),
            Err(error) => {
                eprintln!("deployed GGUF inspection failed: {error}");
                return 1;
            }
        }
    } else {
        None
    };
    if json {
        let payload = serde_json::json!({
            "source": inspection,
            "deployed_chat_templates": deployed_templates,
            "mode": "inspection_only",
        });
        match serde_json::to_string_pretty(&payload) {
            Ok(payload) => println!("{payload}"),
            Err(error) => {
                eprintln!("could not serialize template inspection: {error}");
                return 1;
            }
        }
    } else {
        println!(
            "source template container: {}",
            inspection.source_template_container_hash
        );
        println!("template variants: {}", inspection.template_hashes.len());
        for (variant, hash) in inspection.template_hashes {
            println!("  {variant}: {hash}");
        }
        println!(
            "external template: {}",
            inspection
                .external_template_hash
                .map_or_else(|| "none".to_string(), |hash| hash.to_string())
        );
        println!(
            "special-token map: {}",
            inspection
                .special_tokens_hash
                .map_or_else(|| "none".to_string(), |hash| hash.to_string())
        );
        println!("mode: inspection_only");
        if let Some(templates) = deployed_templates {
            println!("deployed GGUF templates: {}", templates.len());
            for (name, template) in templates {
                println!(
                    "  {}: {}",
                    name,
                    lmml_substrate::sha256_data(template.as_bytes())
                );
            }
        }
    }
    0
}

struct ApproveTemplateOptions<'a> {
    prompt: &'a Path,
    runtime: &'a Path,
    deployment: &'a Path,
    trust_root: &'a Path,
    private_key: &'a Path,
    receipt_id: &'a str,
    sequence: u64,
    reviewer_id: &'a str,
    policy_version: &'a str,
    validation_suite_id: &'a str,
    store_dir: &'a Path,
    anchor: &'a Path,
    snapshot_root: Option<PathBuf>,
    json: bool,
    bundle_out: Option<PathBuf>,
    backend_api_key_env: String,
    public_port: u16,
    backend_port: u16,
    context: u32,
    gpu_layers: i32,
    threads: usize,
}

fn approve_template(options: ApproveTemplateOptions<'_>) -> i32 {
    let prompt: lmml_substrate::PromptConfiguration = match read_json(options.prompt) {
        Ok(value) => value,
        Err(error) => return model_cli_error("prompt configuration", error),
    };
    let runtime: lmml_substrate::RuntimeConfiguration = match read_json(options.runtime) {
        Ok(value) => value,
        Err(error) => return model_cli_error("runtime configuration", error),
    };
    let deployment: lmml_substrate::DeploymentManifest = match read_json(options.deployment) {
        Ok(value) => value,
        Err(error) => return model_cli_error("deployment manifest", error),
    };
    let trust_root = match lmml_substrate::load_approval_trust_root(options.trust_root) {
        Ok(value) => value,
        Err(error) => return model_cli_error("trust root", error),
    };
    let private_key = match std::fs::read(options.private_key) {
        Ok(value) => value,
        Err(error) => return model_cli_error("private key", error),
    };
    let prompt_hash = match lmml_substrate::prompt_configuration_hash(&prompt) {
        Ok(value) => value,
        Err(error) => return model_cli_error("prompt configuration", error),
    };
    let runtime_hash = match lmml_substrate::runtime_configuration_hash(&runtime) {
        Ok(value) => value,
        Err(error) => return model_cli_error("runtime configuration", error),
    };
    let deployment_hash = match lmml_substrate::deployment_manifest_hash(&deployment) {
        Ok(value) => value,
        Err(error) => return model_cli_error("deployment manifest", error),
    };
    let issued_at = match time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
    {
        Ok(value) => value,
        Err(error) => return model_cli_error("receipt timestamp", error),
    };
    let mut receipt = lmml_substrate::ApprovalReceipt {
        schema_version: 1,
        receipt_id: options.receipt_id.to_string(),
        decision: lmml_substrate::ApprovalDecision::Approved,
        model_lineage_id: prompt.model_lineage_id,
        artifact_hash: prompt.artifact_hash,
        prompt_configuration_hash: prompt_hash,
        runtime_configuration_hash: runtime_hash,
        deployment_manifest_hash: deployment_hash,
        policy_version: options.policy_version.to_string(),
        validation_suite_id: options.validation_suite_id.to_string(),
        reviewer_id: options.reviewer_id.to_string(),
        signing_key_id: trust_root.key_id.clone(),
        sequence: options.sequence,
        issued_at,
        signature_hex: String::new(),
    };
    if let Err(error) = lmml_substrate::sign_approval_receipt(&mut receipt, &private_key) {
        return model_cli_error("approval signing", error);
    }
    let path = match lmml_substrate::store_approval_receipt(
        options.store_dir,
        options.anchor,
        &receipt,
        &trust_root,
    ) {
        Ok(path) => path,
        Err(error) => return model_cli_error("approval storage", error),
    };
    let bundle_path = if let Some(bundle_path) = options.bundle_out.as_ref() {
        let bundle = lmml_substrate::ApprovalBundle {
            schema_version: 1,
            bundle_id: options.receipt_id.to_string(),
            prompt: options.prompt.to_path_buf(),
            runtime: options.runtime.to_path_buf(),
            deployment: options.deployment.to_path_buf(),
            snapshot_root: match options.snapshot_root.as_ref() {
                Some(path) => path.clone(),
                None => {
                    return model_cli_error(
                        "approval bundle",
                        "--snapshot-root is required when --bundle-out is used",
                    )
                }
            },
            receipt: path.clone(),
            trust_root: options.trust_root.to_path_buf(),
            revocation_state: None,
            backend_api_key_env: options.backend_api_key_env.clone(),
            public_port: options.public_port,
            backend_port: options.backend_port,
            context: options.context,
            gpu_layers: options.gpu_layers,
            threads: options.threads,
        };
        if let Err(error) = lmml_substrate::validate_approval_bundle(&bundle) {
            return model_cli_error("approval bundle", error);
        }
        match lmml_substrate::store_approval_bundle(bundle_path, &bundle) {
            Ok(path) => Some(path),
            Err(error) => return model_cli_error("approval bundle", error),
        }
    } else {
        None
    };
    if options.json {
        match serde_json::to_string_pretty(&receipt) {
            Ok(payload) => println!("{payload}"),
            Err(error) => return model_cli_error("approval output", error),
        }
    } else {
        println!("approved receipt: {}", path.display());
        println!("receipt id: {}", receipt.receipt_id);
        println!(
            "prompt configuration: {}",
            receipt.prompt_configuration_hash
        );
        println!(
            "runtime configuration: {}",
            receipt.runtime_configuration_hash
        );
        println!("deployment: {}", receipt.deployment_manifest_hash);
        match bundle_path {
            Some(path) => println!(
                "bundle: {} (launch requires LMML_APPROVAL_ENFORCEMENT=1)",
                path.display()
            ),
            None => println!("mode: inspection_only (no launch bundle created)"),
        }
    }
    0
}

fn rotate_approval_trust_root(
    old_root_path: &Path,
    old_private_key_path: &Path,
    new_key_id: &str,
    new_root_path: &Path,
    new_private_key_path: &Path,
    migration_path: &Path,
    sequence: u64,
) -> i32 {
    let old_root = match lmml_substrate::load_approval_trust_root(old_root_path) {
        Ok(root) => root,
        Err(error) => return model_cli_error("old trust root", error),
    };
    let old_private_key = match std::fs::read(old_private_key_path) {
        Ok(key) => key,
        Err(error) => return model_cli_error("old private key", error),
    };
    let (new_root, new_private_key) =
        match lmml_substrate::generate_approval_trust_root(new_key_id.to_string()) {
            Ok(value) => value,
            Err(error) => return model_cli_error("new trust root", error),
        };
    let issued_at = match time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
    {
        Ok(value) => value,
        Err(error) => return model_cli_error("rotation timestamp", error),
    };
    let mut rotation = lmml_substrate::TrustRootRotation {
        schema_version: 1,
        old_key_id: old_root.key_id.clone(),
        old_key_epoch: old_root.key_epoch,
        new_root: new_root.clone(),
        sequence,
        issued_at,
        signature_hex: String::new(),
    };
    if let Err(error) = lmml_substrate::sign_trust_root_rotation(&mut rotation, &old_private_key) {
        return model_cli_error("rotation signing", error);
    }
    if let Err(error) = write_private_key(new_private_key_path, &new_private_key) {
        return model_cli_error("new private key", error);
    }
    if let Err(error) = lmml_substrate::store_trust_root_rotation(
        new_root_path,
        migration_path,
        &rotation,
        &old_root,
    ) {
        return model_cli_error("trust-root rotation", error);
    }
    println!("new trust root: {}", new_root_path.display());
    println!("new private key: {}", new_private_key_path.display());
    println!("signed migration: {}", migration_path.display());
    0
}

fn write_private_key(path: &Path, key: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| error.to_string())?;
    file.write_all(key).map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

struct TemplateStatusOptions<'a> {
    prompt: &'a Path,
    runtime: &'a Path,
    deployment: &'a Path,
    receipt: &'a Path,
    trust_root: &'a Path,
    revocation_state: Option<&'a Path>,
    snapshot_root: Option<&'a Path>,
    json: bool,
}

fn template_status(options: TemplateStatusOptions<'_>) -> i32 {
    let prompt: lmml_substrate::PromptConfiguration = match read_json(options.prompt) {
        Ok(value) => value,
        Err(error) => return model_cli_error("prompt configuration", error),
    };
    let runtime: lmml_substrate::RuntimeConfiguration = match read_json(options.runtime) {
        Ok(value) => value,
        Err(error) => return model_cli_error("runtime configuration", error),
    };
    let deployment: lmml_substrate::DeploymentManifest = match read_json(options.deployment) {
        Ok(value) => value,
        Err(error) => return model_cli_error("deployment manifest", error),
    };
    if let Some(snapshot_root) = options.snapshot_root {
        if let Err(error) = lmml_substrate::verify_deployment_snapshot(snapshot_root, &deployment) {
            return model_cli_error("deployment snapshot", error);
        }
    }
    let trust_root = match lmml_substrate::load_approval_trust_root(options.trust_root) {
        Ok(value) => value,
        Err(error) => return model_cli_error("trust root", error),
    };
    let receipt = match lmml_substrate::load_approval_receipt(options.receipt, &trust_root) {
        Ok(value) => value,
        Err(error) => return model_cli_error("approval receipt", error),
    };
    let revoked = match options.revocation_state {
        Some(path) => match lmml_substrate::load_revocation_state(path, &trust_root) {
            Ok(state) => lmml_substrate::is_receipt_revoked(&state, &receipt.receipt_id),
            Err(error) => return model_cli_error("revocation state", error),
        },
        None => false,
    };
    let prompt_hash = match lmml_substrate::prompt_configuration_hash(&prompt) {
        Ok(value) => value,
        Err(error) => return model_cli_error("prompt configuration", error),
    };
    let runtime_hash = match lmml_substrate::runtime_configuration_hash(&runtime) {
        Ok(value) => value,
        Err(error) => return model_cli_error("runtime configuration", error),
    };
    let deployment_hash = match lmml_substrate::deployment_manifest_hash(&deployment) {
        Ok(value) => value,
        Err(error) => return model_cli_error("deployment manifest", error),
    };
    let status = lmml_substrate::compute_admission_status(
        Some(&receipt),
        &prompt_hash,
        &runtime_hash,
        &deployment_hash,
        revoked,
    );
    if options.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&status).expect("admission status serialization")
        );
    } else {
        println!("state: {:?}", status.state);
        println!("reason: {}", status.reason);
        println!("receipt: {}", receipt.receipt_id);
    }
    (status.state != lmml_substrate::AdmissionState::Approved) as i32
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, String> {
    let payload = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    serde_json::from_str(&payload).map_err(|error| error.to_string())
}

fn qualification_status(
    journal_path: &Path,
    anchor_path: &Path,
    transaction_path: &Path,
    authorization_sequence: u64,
    revocation_epoch: u64,
    json: bool,
) -> i32 {
    let journal = match lmml_substrate::QualificationJournalStore::open(
        journal_path,
        anchor_path,
        authorization_sequence,
        revocation_epoch,
    ) {
        Ok(journal) => journal,
        Err(error) => return model_cli_error("qualification journal", error),
    };
    let transaction = match lmml_substrate::load_qualification_transaction(transaction_path) {
        Ok(transaction) => transaction,
        Err(error) => return model_cli_error("qualification transaction", error),
    };
    let output = serde_json::json!({
        "launch_free": true,
        "journal_anchor": journal.anchor(),
        "journal_entries": journal.entries(),
        "transaction": transaction,
    });
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&output).expect("qualification status serialization")
        );
    } else {
        println!("launch-free qualification diagnostics");
        println!("journal entries: {}", journal.entries().len());
        match transaction {
            Some((generation, transaction)) => {
                println!("transaction generation: {generation}");
                println!("transaction state: {:?}", transaction.state);
                println!("reservation: {}", transaction.reservation_id);
            }
            None => println!("transaction: not found"),
        }
    }
    0
}

fn qualification_preflight(
    package_path: &Path,
    require_activation: bool,
    activation_anchor_path: Option<&Path>,
    json: bool,
) -> i32 {
    let package: lmml_substrate::QualificationPackage = match read_json(package_path) {
        Ok(package) => package,
        Err(error) => return model_cli_error("qualification package", error),
    };
    let activation_anchor = if require_activation {
        let Some(path) = activation_anchor_path else {
            return model_cli_error("qualification preflight", "activation anchor is required");
        };
        match lmml_substrate::load_qualification_activation_anchor(path) {
            Ok(anchor) => Some(anchor),
            Err(error) => return model_cli_error("qualification activation anchor", error),
        }
    } else {
        None
    };
    if let Err(error) =
        package.validate_preflight_with_anchor(require_activation, activation_anchor.as_ref())
    {
        return model_cli_error("qualification preflight", error);
    }
    let output = serde_json::json!({
        "preflight": "passed",
        "launch_free": true,
        "hardware_probe": "deferred",
        "process_launch": "deferred",
        "package_id": package.package_id,
        "package_hash": package.package_hash,
        "operator_activation": package.activation.is_some(),
    });
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&output).expect("qualification preflight serialization")
        );
    } else {
        println!("qualification preflight: passed");
        println!("package: {}", output["package_id"]);
        println!("launch: deferred");
        println!("hardware probe: deferred");
    }
    0
}

struct QualificationPackageAssembly<'a> {
    input_path: &'a Path,
    trust_root_path: &'a Path,
    operator_trust_root_path: &'a Path,
    cmio_trust_root_path: Option<&'a Path>,
    cmio_policy_id: &'a str,
    cmio_policy_hash: &'a str,
    time_policy_id: &'a str,
    time_max_skew_seconds: u64,
    time_max_age_seconds: u64,
    package_id: &'a str,
    authorization_anchor: &'a str,
    revocation_anchor: &'a str,
    activation_anchor: &'a str,
    output: &'a Path,
    json: bool,
}

fn qualification_package_assemble(options: QualificationPackageAssembly<'_>) -> i32 {
    let QualificationPackageAssembly {
        input_path,
        trust_root_path,
        operator_trust_root_path,
        cmio_trust_root_path,
        cmio_policy_id,
        cmio_policy_hash,
        time_policy_id,
        time_max_skew_seconds,
        time_max_age_seconds,
        package_id,
        authorization_anchor,
        revocation_anchor,
        activation_anchor,
        output,
        json,
    } = options;
    let input: lmml_substrate::QualificationTransactionInput = match read_json(input_path) {
        Ok(input) => input,
        Err(error) => return model_cli_error("qualification input", error),
    };
    let trust_root = match lmml_substrate::load_approval_trust_root(trust_root_path) {
        Ok(root) => root,
        Err(error) => return model_cli_error("qualification trust root", error),
    };
    let operator_trust_root =
        match lmml_substrate::load_approval_trust_root(operator_trust_root_path) {
            Ok(root) => root,
            Err(error) => return model_cli_error("operator trust root", error),
        };
    let cmio_trust_root = match cmio_trust_root_path {
        Some(path) => match lmml_substrate::load_approval_trust_root(path) {
            Ok(root) => Some(root),
            Err(error) => return model_cli_error("CMIO trust root", error),
        },
        None => None,
    };
    let cmio_policy_hash = match lmml_substrate::Hash256::parse(cmio_policy_hash) {
        Ok(hash) => hash,
        Err(error) => return model_cli_error("CMIO policy hash", error),
    };
    let mut trusted_time_policy = lmml_substrate::QualificationTrustedTimePolicy {
        schema_version: lmml_substrate::SCHEMA_VERSION,
        policy_id: time_policy_id.to_string(),
        time_source: time_policy_id.to_string(),
        max_clock_skew_seconds: time_max_skew_seconds,
        max_activation_age_seconds: time_max_age_seconds,
        policy_hash: lmml_substrate::sha256_data(b"uninitialized-time-policy"),
    };
    trusted_time_policy.policy_hash = {
        let mut unsigned = trusted_time_policy.clone();
        unsigned.policy_hash = lmml_substrate::Hash256::parse("0".repeat(64)).expect("zero hash");
        lmml_substrate::sha256_data(
            &serde_json::to_vec(&unsigned).expect("time policy serialization"),
        )
    };
    if trust_root.key_id != input.authorization.signing_key_id
        || lmml_substrate::sha256_data(trust_root.public_key_hex.as_bytes())
            != input.authorization.public_key_fingerprint
    {
        return model_cli_error(
            "qualification trust root",
            "trust-root identity does not match authorization",
        );
    }
    let parse_hash = |value: &str, name: &str| match lmml_substrate::Hash256::parse(value) {
        Ok(hash) => Ok(hash),
        Err(error) => Err(model_cli_error(name, error)),
    };
    let authorization_anchor_hash = match parse_hash(authorization_anchor, "authorization anchor") {
        Ok(hash) => hash,
        Err(code) => return code,
    };
    let revocation_anchor_hash = match parse_hash(revocation_anchor, "revocation anchor") {
        Ok(hash) => hash,
        Err(code) => return code,
    };
    let activation_anchor_hash = match parse_hash(activation_anchor, "activation anchor") {
        Ok(hash) => hash,
        Err(code) => return code,
    };
    if package_id.trim().is_empty() {
        return model_cli_error("qualification package", "package ID must not be empty");
    }
    let is_zero_hash =
        |hash: &lmml_substrate::Hash256| hash.as_str().bytes().all(|byte| byte == b'0');
    if is_zero_hash(&authorization_anchor_hash)
        || is_zero_hash(&revocation_anchor_hash)
        || is_zero_hash(&activation_anchor_hash)
    {
        return model_cli_error(
            "qualification package",
            "authorization, revocation, and activation anchors must be non-zero",
        );
    }
    let mut package = lmml_substrate::QualificationPackage {
        schema_version: lmml_substrate::SCHEMA_VERSION,
        package_id: package_id.to_string(),
        package_hash: lmml_substrate::sha256_data(b"unsigned-package"),
        trust_root_id: trust_root.key_id,
        trust_root_fingerprint: lmml_substrate::sha256_data(trust_root.public_key_hex.as_bytes()),
        operator_trust_root,
        cmio_trust_root,
        cmio_policy: lmml_substrate::QualificationPolicyReference {
            policy_id: cmio_policy_id.to_string(),
            policy_hash: cmio_policy_hash,
        },
        trusted_time_policy,
        authorization_anchor_hash,
        revocation_anchor_hash,
        activation_anchor_hash,
        input,
        activation: None,
    };
    package.package_hash = match package.content_hash() {
        Ok(hash) => hash,
        Err(error) => return model_cli_error("qualification package hash", error),
    };
    let payload = match serde_json::to_vec_pretty(&package) {
        Ok(payload) => payload,
        Err(error) => return model_cli_error("qualification package serialization", error),
    };
    let parent = match output.parent() {
        Some(parent) => parent,
        None => return model_cli_error("qualification package output", "output has no parent"),
    };
    if let Err(error) = std::fs::create_dir_all(parent) {
        return model_cli_error("qualification package output", error);
    }
    let mut temporary = match tempfile::NamedTempFile::new_in(parent) {
        Ok(file) => file,
        Err(error) => return model_cli_error("qualification package output", error),
    };
    use std::io::Write;
    if let Err(error) = temporary.write_all(&payload) {
        return model_cli_error("qualification package output", error);
    }
    if let Err(error) = temporary.as_file().sync_all() {
        return model_cli_error("qualification package output", error);
    }
    if output.exists() {
        return model_cli_error("qualification package output", "destination already exists");
    }
    if let Err(error) = temporary.persist_noclobber(output) {
        return model_cli_error("qualification package output", error.error);
    }
    if let Ok(directory) = std::fs::File::open(parent) {
        if let Err(error) = directory.sync_all() {
            return model_cli_error("qualification package output", error);
        }
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "package": output,
                "package_id": package.package_id,
                "package_hash": package.package_hash,
                "signed": false,
                "launch_free": true,
            })
        );
    } else {
        println!("unsigned qualification package: {}", output.display());
        println!("package hash: {}", package.package_hash);
        println!("status: review/signing required");
    }
    0
}

fn qualification_package_sign(
    package_path: &Path,
    trust_root_path: &Path,
    signing_key_ref: &str,
    store_root: &Path,
    json: bool,
) -> i32 {
    let mut package: lmml_substrate::QualificationPackage = match read_json(package_path) {
        Ok(package) => package,
        Err(error) => return model_cli_error("qualification package", error),
    };
    let trust_root = match lmml_substrate::load_approval_trust_root(trust_root_path) {
        Ok(root) => root,
        Err(error) => return model_cli_error("qualification trust root", error),
    };
    let private_key = match resolve_qualification_signing_key(signing_key_ref) {
        Ok(key) => key,
        Err(error) => return model_cli_error("qualification signing key reference", error),
    };
    if package.trust_root_id != trust_root.key_id
        || package.trust_root_fingerprint
            != lmml_substrate::sha256_data(trust_root.public_key_hex.as_bytes())
    {
        return model_cli_error("qualification package", "trust-root binding mismatch");
    }
    let content_hash = match package.content_hash() {
        Ok(hash) => hash,
        Err(error) => return model_cli_error("qualification package", error),
    };
    if package.package_hash != content_hash {
        return model_cli_error("qualification package", "package hash is invalid");
    }
    if let Err(error) = lmml_substrate::sign_runtime_qualification_authorization(
        &mut package.input.authorization,
        &private_key,
    ) {
        return model_cli_error("qualification authorization signing", error);
    }
    if let Err(error) = lmml_substrate::verify_runtime_qualification_authorization(
        &package.input.authorization,
        &trust_root,
    ) {
        return model_cli_error("qualification authorization verification", error);
    }
    if let Err(error) = package.validate_preflight(false) {
        return model_cli_error("qualification package", error);
    }
    let package_dir = store_root.join(package.package_hash.as_str());
    if let Err(error) = std::fs::create_dir(&package_dir) {
        return model_cli_error("qualification package store", error);
    }
    let payload = match serde_json::to_vec_pretty(&package) {
        Ok(payload) => payload,
        Err(error) => return model_cli_error("qualification package serialization", error),
    };
    if let Err(error) = write_immutable_file(&package_dir.join("package.json"), &payload) {
        return model_cli_error("qualification package store", error);
    }
    if let Err(error) = write_immutable_file(
        &package_dir.join("authorization.sig"),
        package.input.authorization.signature_hex.as_bytes(),
    ) {
        return model_cli_error("qualification package store", error);
    }
    let package_path = package_dir.join("package.json");
    if json {
        println!(
            "{}",
            serde_json::json!({
                "package": package_path,
                "package_hash": package.package_hash,
                "signed": true,
                "activation": "required",
                "launch_free": true,
            })
        );
    } else {
        println!("signed qualification package: {}", package_path.display());
        println!("package hash: {}", package.package_hash);
        println!("status: operator activation required");
    }
    0
}

struct QualificationPackageActivationOptions<'a> {
    package: &'a Path,
    trust_root: &'a Path,
    operator_trust_root: &'a Path,
    signing_key_ref: &'a str,
    activation_id: &'a str,
    operator_id: &'a str,
    activation_anchor: &'a Path,
    output: &'a Path,
    json: bool,
}

fn qualification_package_activate(options: QualificationPackageActivationOptions<'_>) -> i32 {
    let QualificationPackageActivationOptions {
        package: package_path,
        trust_root: trust_root_path,
        operator_trust_root: operator_trust_root_path,
        signing_key_ref,
        activation_id,
        operator_id,
        activation_anchor,
        output,
        json,
    } = options;
    let mut package: lmml_substrate::QualificationPackage = match read_json(package_path) {
        Ok(package) => package,
        Err(error) => return model_cli_error("qualification package", error),
    };
    let trust_root = match lmml_substrate::load_approval_trust_root(trust_root_path) {
        Ok(root) => root,
        Err(error) => return model_cli_error("qualification trust root", error),
    };
    let operator_trust_root =
        match lmml_substrate::load_approval_trust_root(operator_trust_root_path) {
            Ok(root) => root,
            Err(error) => return model_cli_error("operator trust root", error),
        };
    if package.input.trust_root.key_id != trust_root.key_id
        || package.operator_trust_root != operator_trust_root
    {
        return model_cli_error(
            "qualification trust roots",
            "runtime or operator trust-root binding mismatch",
        );
    }
    let private_key = match resolve_qualification_signing_key(signing_key_ref) {
        Ok(key) => key,
        Err(error) => return model_cli_error("qualification signing key reference", error),
    };
    if let Err(error) = package.validate_preflight(false) {
        return model_cli_error("qualification package", error);
    }
    let zero = match lmml_substrate::Hash256::parse("0".repeat(64)) {
        Ok(hash) => hash,
        Err(error) => return model_cli_error("qualification activation", error),
    };
    let activation_sequence = match lmml_substrate::allocate_qualification_activation_sequence(
        activation_anchor,
        &package.package_hash,
        package.input.authorization.sequence,
        package.input.authorization.trust_root_epoch,
        &package.input.authorization.revocation_state_hash,
    ) {
        Ok(sequence) => sequence,
        Err(error) => return model_cli_error("qualification activation anchor", error),
    };
    let activated_at = match time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
    {
        Ok(value) => value,
        Err(error) => return model_cli_error("qualification activation time", error),
    };
    let mut activation = lmml_substrate::QualificationOperatorActivation {
        activation_id: activation_id.to_string(),
        operator_id: operator_id.to_string(),
        activated_at,
        time_source: "lmml/system-clock/v1".into(),
        package_hash: package.package_hash.clone(),
        authorization_id: package.input.authorization.authorization_id.clone(),
        authorization_sequence: package.input.authorization.sequence,
        activation_sequence,
        signing_key_id: String::new(),
        signing_scope: "operator-activation".into(),
        public_key_fingerprint: zero,
        trust_root_epoch: 0,
        revocation_state_hash: package.input.authorization.revocation_state_hash.clone(),
        signing_algorithm: String::new(),
        signature_hex: String::new(),
    };
    if let Err(error) = lmml_substrate::sign_qualification_operator_activation(
        &mut activation,
        &operator_trust_root,
        &private_key,
    ) {
        return model_cli_error("qualification activation signing", error);
    }
    package.activation = Some(activation);
    if let Err(error) = package.validate_preflight(false) {
        return model_cli_error("qualification activation", error);
    }
    let activation = match package.activation.as_ref() {
        Some(activation) => activation,
        None => return model_cli_error("qualification activation", "activation is missing"),
    };
    let anchor = match lmml_substrate::store_qualification_activation_anchor(
        activation_anchor,
        activation,
    ) {
        Ok(anchor) => anchor,
        Err(error) => return model_cli_error("qualification activation anchor", error),
    };
    if let Err(error) = package.validate_preflight_with_anchor(true, Some(&anchor)) {
        return model_cli_error("qualification activation", error);
    }
    let payload = match serde_json::to_vec_pretty(&package) {
        Ok(payload) => payload,
        Err(error) => return model_cli_error("qualification activation serialization", error),
    };
    if let Err(error) = write_immutable_file(output, &payload) {
        return model_cli_error("qualification activation", error);
    }
    if let Some(activation) = &package.activation {
        if let Err(error) = write_immutable_file(
            &output.with_extension("activation.sig"),
            activation.signature_hex.as_bytes(),
        ) {
            return model_cli_error("qualification activation", error);
        }
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "package": output,
                "package_hash": package.package_hash,
                "activation_sequence": activation_sequence,
                "signed": true,
                "launch_free": true,
            })
        );
    } else {
        println!("activated qualification package: {}", output.display());
        println!("package hash: {}", package.package_hash);
        println!("status: preflight eligible; launch remains deferred");
    }
    0
}

fn qualification_activation_anchor_initialize(
    trust_root_path: &Path,
    signing_key_ref: &str,
    revocation_state_hash: &str,
    output: &Path,
    json: bool,
) -> i32 {
    let trust_root = match lmml_substrate::load_approval_trust_root(trust_root_path) {
        Ok(root) => root,
        Err(error) => return model_cli_error("qualification trust root", error),
    };
    let revocation_state_hash = match lmml_substrate::Hash256::parse(revocation_state_hash) {
        Ok(hash) => hash,
        Err(error) => return model_cli_error("revocation state hash", error),
    };
    let private_key = match resolve_qualification_signing_key(signing_key_ref) {
        Ok(key) => key,
        Err(error) => return model_cli_error("qualification signing key reference", error),
    };
    let mut initialization = lmml_substrate::QualificationActivationAnchorInitialization {
        schema_version: lmml_substrate::SCHEMA_VERSION,
        signing_key_id: String::new(),
        public_key_fingerprint: lmml_substrate::sha256_data(b"uninitialized"),
        signing_scope: "operator-activation-anchor".into(),
        trust_root_epoch: 0,
        revocation_state_hash,
        signature_hex: String::new(),
    };
    if let Err(error) = lmml_substrate::sign_qualification_activation_anchor_initialization(
        &mut initialization,
        &trust_root,
        &private_key,
    ) {
        return model_cli_error("qualification anchor initialization signing", error);
    }
    let anchor = match lmml_substrate::initialize_qualification_activation_anchor(
        output,
        &initialization,
        &trust_root,
        &private_key,
    ) {
        Ok(anchor) => anchor,
        Err(error) => return model_cli_error("qualification activation anchor", error),
    };
    if json {
        println!(
            "{}",
            serde_json::json!({
                "anchor": output,
                "state_hash": anchor.state_hash,
                "initialized": true,
                "launch_free": true,
            })
        );
    } else {
        println!(
            "initialized qualification activation anchor: {}",
            output.display()
        );
        println!("state hash: {}", anchor.state_hash);
    }
    0
}

fn write_immutable_file(path: &Path, payload: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "destination has no parent directory".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    use std::io::Write;
    temporary
        .write_all(payload)
        .map_err(|error| error.to_string())?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error.to_string())?;
    std::fs::File::open(parent)
        .map_err(|error| error.to_string())?
        .sync_all()
        .map_err(|error| error.to_string())
}

fn resolve_qualification_signing_key(reference: &str) -> Result<Vec<u8>, String> {
    if let Some(fd) = reference.strip_prefix("fd:") {
        let descriptor = fd
            .parse::<u32>()
            .map_err(|_| "signing-key-ref fd is invalid".to_string())?;
        return std::fs::read(format!("/proc/self/fd/{descriptor}"))
            .map_err(|error| format!("protected signing fd unavailable: {error}"));
    }
    if let Some(path) = reference.strip_prefix("file:") {
        if path.is_empty() {
            return Err("protected signing file reference is empty".into());
        }
        return std::fs::read(path)
            .map_err(|error| format!("protected signing file unavailable: {error}"));
    }
    Err("signing-key-ref must use fd:<n> or explicit file:<path> backend".into())
}

fn qualification_recover(
    journal_path: &Path,
    anchor_path: &Path,
    transaction_path: &Path,
    quarantine_root: &Path,
    authorization_sequence: u64,
    revocation_epoch: u64,
    json: bool,
) -> i32 {
    let mut journal = match lmml_substrate::QualificationJournalStore::open(
        journal_path,
        anchor_path,
        authorization_sequence,
        revocation_epoch,
    ) {
        Ok(journal) => journal,
        Err(error) => return model_cli_error("qualification journal", error),
    };
    let Some((generation, mut transaction)) =
        (match lmml_substrate::load_qualification_transaction(transaction_path) {
            Ok(transaction) => transaction,
            Err(error) => return model_cli_error("qualification transaction", error),
        })
    else {
        return model_cli_error(
            "qualification recovery",
            "transaction document does not exist",
        );
    };
    let changed = match lmml_substrate::recover_qualification_transaction(
        &mut transaction,
        quarantine_root,
    ) {
        Ok(changed) => changed,
        Err(error) => return model_cli_error("qualification recovery", error),
    };
    let operation_id = format!("{}-recover", transaction.transaction_id);
    let payload_hash = lmml_substrate::sha256_data(
        format!("{}:{:?}", transaction.transaction_id, transaction.state).as_bytes(),
    );
    if let Err(error) = journal
        .start(&operation_id, &operation_id, payload_hash.clone())
        .and_then(|_| {
            journal.complete(
                &operation_id,
                &operation_id,
                payload_hash,
                if changed {
                    "recovered"
                } else {
                    "already_terminal"
                },
                transaction.authorization_sequence,
                revocation_epoch,
            )
        })
    {
        return model_cli_error("qualification recovery journal", error);
    }
    if changed {
        if let Err(error) = lmml_substrate::persist_qualification_transaction(
            transaction_path,
            &transaction,
            generation,
        ) {
            return model_cli_error("qualification recovery persistence", error);
        }
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "launch_free": true,
                "changed": changed,
                "transaction": transaction,
            })
        );
    } else {
        println!(
            "qualification recovery: {} ({:?})",
            if changed {
                "recovered and rolled back"
            } else {
                "already terminal"
            },
            transaction.state
        );
    }
    0
}

struct QualificationSimulateOptions<'a> {
    input: &'a Path,
    transaction_id: &'a str,
    journal: &'a Path,
    anchor: &'a Path,
    transaction: &'a Path,
    authorization_sequence: u64,
    revocation_epoch: u64,
    json: bool,
}

fn qualification_simulate(options: QualificationSimulateOptions<'_>) -> i32 {
    let input: lmml_substrate::QualificationTransactionInput = match read_json(options.input) {
        Ok(input) => input,
        Err(error) => return model_cli_error("qualification input", error),
    };
    if input.authorization.sequence != options.authorization_sequence {
        return model_cli_error(
            "qualification input",
            "authorization sequence does not match the current sequence",
        );
    }
    let mut journal = match lmml_substrate::QualificationJournalStore::open(
        options.journal,
        options.anchor,
        options.authorization_sequence,
        options.revocation_epoch,
    ) {
        Ok(journal) => journal,
        Err(error) => return model_cli_error("qualification journal", error),
    };
    let transaction = match lmml_substrate::execute_simulated_qualification(
        options.transaction_id,
        input,
        &mut journal,
        options.transaction,
        options.revocation_epoch,
    ) {
        Ok(transaction) => transaction,
        Err(error) => return model_cli_error("qualification simulation", error),
    };
    let output = serde_json::json!({
        "launch_free": true,
        "state": transaction.state,
        "transaction": transaction,
        "journal_anchor": journal.anchor(),
        "journal_entries": journal.entries().len(),
        "qualification": "simulation_verified",
    });
    if options.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&output).expect("qualification simulation serialization")
        );
    } else {
        println!("launch-free qualification simulation complete");
        println!("transaction: {}", options.transaction_id);
        println!("state: {:?}", output["state"]);
        println!("journal entries: {}", journal.entries().len());
        println!("qualification: simulation_verified");
    }
    0
}

fn model_cli_error(context: &str, error: impl std::fmt::Display) -> i32 {
    eprintln!("{context} failed: {error}");
    1
}

fn verify_model(root: &Path, manifest_path: &Path, json: bool) -> i32 {
    let expected = match read_substrate_manifest(manifest_path) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("model verify failed: {error}");
            return 1;
        }
    };
    match lmml_substrate::verify_safetensors(root, &expected) {
        Ok(()) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "verified": true,
                        "lineage_id": expected.model.lineage_id,
                    })
                );
            } else {
                println!(
                    "verified: {} ({})",
                    root.display(),
                    expected.model.lineage_id
                );
            }
            0
        }
        Err(error) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "verified": false,
                        "error": error.to_string(),
                    })
                );
            } else {
                eprintln!("verification failed: {error}");
            }
            1
        }
    }
}

fn show_lineage(path: &Path, json: bool) -> i32 {
    let substrate = match read_substrate_manifest(path) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("model lineage failed: {error}");
            return 1;
        }
    };
    if json {
        println!(
            "{}",
            serde_json::json!({
                "lineage_id": substrate.model.lineage_id,
                "model_name": substrate.model.model_name,
                "parent": substrate.model.parent,
                "canonical_manifest_hash": substrate.model.canonical_manifest_hash,
            })
        );
    } else {
        println!("{}", substrate.model.lineage_id);
        if let Some(parent) = substrate.model.parent {
            println!("parent: {parent}");
        }
    }
    0
}

pub(super) fn read_substrate_manifest(
    path: &Path,
) -> Result<lmml_substrate::SubstrateManifest, String> {
    let payload =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    lmml_substrate::parse_manifest_json(&payload)
        .map_err(|error| format!("{}: {error}", path.display()))
}

pub(super) fn managed_data_root() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn default_substrate_manifest_path(data_root: &Path, lineage_id: &str) -> PathBuf {
    data_root
        .join("lmml/models/manifests")
        .join(format!("{lineage_id}.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_manifest_path_is_derived_from_lineage() {
        assert_eq!(
            default_substrate_manifest_path(Path::new("/data"), "qwen38-successor-1"),
            PathBuf::from("/data/lmml/models/manifests/qwen38-successor-1.json")
        );
    }

    #[test]
    fn successor_merge_uses_explicit_transformers_dtype() {
        let script = include_str!("../../../scripts/merge_lora.py");
        assert!(script.contains("dtype=dtype"));
        assert!(!script.contains("torch_dtype="));
        assert!(script.contains("merge_and_unload(safe_merge=True)"));
        assert!(script.contains("successor output and report must remain outside"));
        assert!(script.contains("output_path.parent.mkdir(parents=True, exist_ok=True)"));
        assert!(script.contains("merge report must remain outside the successor output"));
    }
}
