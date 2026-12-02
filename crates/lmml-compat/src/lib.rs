//! llama.cpp server compatibility layer for lmml.
//!
//! llama.cpp changes command-line flags over time. This crate owns all
//! knowledge of those spellings and exposes a stable [`ServerConfig`] plus
//! [`build_argv`] translator for the rest of lmml.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Trusted llama.cpp runtime implementation selected for a GGUF model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlamaRuntimeFlavor {
    /// The normal ggml-org/llama.cpp runtime.
    #[default]
    Upstream,
    /// The isolated PrismML fork required by Prism tensor formats.
    Prism,
}

impl LlamaRuntimeFlavor {
    /// Return the canonical trusted source repository for this runtime.
    pub const fn repository_url(self) -> &'static str {
        match self {
            Self::Upstream => "https://github.com/ggml-org/llama.cpp.git",
            Self::Prism => "https://github.com/PrismML-Eng/llama.cpp.git",
        }
    }

    /// Return the initial source ref LMML trusts for this runtime.
    pub const fn initial_ref(self) -> Option<&'static str> {
        match self {
            Self::Upstream => None,
            Self::Prism => Some("d8f26eec76da6d09bb708bcba51ef64b8cd868a3"),
        }
    }
}

impl std::fmt::Display for LlamaRuntimeFlavor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Upstream => formatter.write_str("upstream"),
            Self::Prism => formatter.write_str("prism"),
        }
    }
}

/// Result of running a command through a [`CommandRunner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    /// Whether the command exited successfully.
    pub success: bool,
    /// UTF-8 decoded stdout, using lossy replacement for invalid bytes.
    pub stdout: String,
    /// UTF-8 decoded stderr, using lossy replacement for invalid bytes.
    pub stderr: String,
}

/// Process runner abstraction used by tests to probe fake llama-server binaries.
pub trait CommandRunner {
    /// Run `program` with `args` and capture stdout/stderr.
    fn run(&self, program: &Path, args: &[&str]) -> impl Future<Output = CommandOutput> + Send;
}

/// Command runner backed by [`tokio::process::Command`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RealCommandRunner;

impl CommandRunner for RealCommandRunner {
    async fn run(&self, program: &Path, args: &[&str]) -> CommandOutput {
        match tokio::process::Command::new(program)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
        {
            Ok(output) => CommandOutput {
                success: output.status.success(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            },
            Err(error) => CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: error.to_string(),
            },
        }
    }
}

/// Capabilities detected from a `llama-server` binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlamaBinaryCapabilities {
    /// Version string reported by `llama-server --version`, if available.
    pub version: Option<String>,
    /// Whether flash attention can be enabled.
    pub flash_attn: bool,
    /// Whether `--flash-attn` requires an explicit value.
    pub flash_attn_requires_value: bool,
    /// Whether memory locking can be enabled.
    pub mlock: bool,
    /// Whether API key authentication can be configured.
    pub api_key: bool,
    /// Whether micro-batch size can be configured.
    pub ubatch_size: bool,
    /// Whether a chat template can be passed directly.
    pub chat_template: bool,
    /// Whether Jinja chat templates are supported.
    pub jinja: bool,
    /// Whether reranking mode is supported.
    pub reranking: bool,
    /// All CLI flags parsed from `llama-server --help`.
    ///
    /// This keeps flag spelling decisions centralized in this crate while still
    /// allowing [`build_argv`] to adapt to upstream aliases such as `-ngl` and
    /// `--n-gpu-layers`.
    pub flags: Vec<String>,
}

/// Capability evidence bound to the exact bytes of a llama-server executable.
///
/// This evidence describes the binary's advertised CLI surface only. It does
/// not qualify a model, GPU kernel, numerical result, or production workload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttestedLlamaCapabilities {
    /// Canonical executable path used for the probe.
    pub executable: PathBuf,
    /// SHA-256 digest of the executable bytes at probe time.
    pub executable_sha256: String,
    /// Capabilities advertised by the attested executable.
    pub capabilities: LlamaBinaryCapabilities,
}

impl LlamaBinaryCapabilities {
    /// Run `llama-server --version` and `llama-server --help` to detect flags.
    #[tracing::instrument(fields(binary = %binary.display()))]
    pub async fn probe(binary: &Path) -> Result<Self, CompatError> {
        probe_with_runner(&RealCommandRunner, binary).await
    }

    /// Probe and hash a llama-server executable without starting a model.
    pub async fn probe_attested(binary: &Path) -> Result<AttestedLlamaCapabilities, CompatError> {
        probe_attested_with_runner(&RealCommandRunner, binary, None).await
    }

    fn has_any(&self, names: &[&str]) -> bool {
        names
            .iter()
            .any(|name| self.flags.iter().any(|flag| flag == name))
    }
}

/// Probe a llama-server binary and bind its capability evidence to its bytes.
///
/// When `expected_sha256` is supplied, a changed executable is rejected before
/// its advertised flags are used. The injected runner keeps this contract
/// testable without launching a real server.
pub async fn probe_attested_with_runner<R>(
    runner: &R,
    binary: &Path,
    expected_sha256: Option<&str>,
) -> Result<AttestedLlamaCapabilities, CompatError>
where
    R: CommandRunner + Sync,
{
    let executable =
        tokio::fs::canonicalize(binary)
            .await
            .map_err(|source| CompatError::ExecutableRead {
                binary: binary.to_path_buf(),
                detail: source.to_string(),
            })?;
    let bytes =
        tokio::fs::read(&executable)
            .await
            .map_err(|source| CompatError::ExecutableRead {
                binary: executable.clone(),
                detail: source.to_string(),
            })?;
    let mut digest = Sha256::new();
    digest.update(bytes);
    let executable_sha256 = format!("{:x}", digest.finalize());
    if let Some(expected_sha256) = expected_sha256 {
        if expected_sha256 != executable_sha256 {
            return Err(CompatError::ExecutableHashMismatch {
                binary: executable,
                expected: expected_sha256.to_string(),
                actual: executable_sha256,
            });
        }
    }
    let capabilities = probe_with_runner(runner, &executable).await?;
    Ok(AttestedLlamaCapabilities {
        executable,
        executable_sha256,
        capabilities,
    })
}

/// Probe a llama-server binary with an injected command runner.
#[tracing::instrument(skip(runner), fields(binary = %binary.display()))]
pub async fn probe_with_runner<R>(
    runner: &R,
    binary: &Path,
) -> Result<LlamaBinaryCapabilities, CompatError>
where
    R: CommandRunner + Sync,
{
    let (version, help) = tokio::join!(
        runner.run(binary, &["--version"]),
        runner.run(binary, &["--help"])
    );

    if !help.success {
        return Err(CompatError::HelpFailed {
            binary: binary.to_path_buf(),
            stderr: non_empty_error(&help),
        });
    }

    let help_text = format!("{}\n{}", help.stdout, help.stderr);
    let flags = parse_help_flags(&help_text);
    let version = if version.success {
        parse_version_line(&version.stdout, &version.stderr)
    } else {
        None
    };

    let caps = capabilities_from_help(version, &help_text, flags);
    tracing::info!(
        version = ?caps.version,
        flags = caps.flags.len(),
        "llama-server capabilities probed"
    );
    Ok(caps)
}

/// Stable internal server configuration, independent of llama.cpp flag spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// GGUF model path.
    pub model: PathBuf,
    /// HTTP listen port.
    pub port: u16,
    /// HTTP listen host.
    pub host: String,
    /// Context size in tokens.
    pub ctx_size: u32,
    /// GPU layers to offload; `-1` means caller-selected auto behavior.
    pub n_gpu_layers: i32,
    /// Prompt processing batch size.
    pub batch_size: u32,
    /// Physical micro-batch size.
    pub ubatch_size: u32,
    /// Worker thread count.
    pub threads: usize,
    /// Enable flash attention when supported by the binary.
    pub flash_attn: bool,
    /// Lock model memory with mlock when supported by the binary.
    pub mlock: bool,
    /// Optional API key for server authentication.
    pub api_key: Option<String>,
    /// Optional chat template content or name.
    pub chat_template: Option<String>,
    /// Enable Jinja chat template processing when supported.
    pub jinja: bool,
    /// Extra caller-supplied arguments appended last.
    pub extra_args: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            model: PathBuf::new(),
            port: 8080,
            host: "127.0.0.1".to_string(),
            ctx_size: 4096,
            n_gpu_layers: -1,
            batch_size: 512,
            ubatch_size: 512,
            threads: 0,
            flash_attn: true,
            mlock: false,
            api_key: None,
            chat_template: None,
            jinja: false,
            extra_args: Vec::new(),
        }
    }
}

/// Translate a [`ServerConfig`] into argv for the detected llama-server binary.
pub fn build_argv(config: &ServerConfig, caps: &LlamaBinaryCapabilities) -> Vec<String> {
    let mut argv = Vec::new();

    push_value(
        &mut argv,
        caps,
        &[FlagName::Long("--model"), FlagName::Short("-m")],
        config.model.to_string_lossy().into_owned(),
    );
    push_value(
        &mut argv,
        caps,
        &[FlagName::Long("--host")],
        config.host.clone(),
    );
    push_value(
        &mut argv,
        caps,
        &[FlagName::Long("--port")],
        config.port.to_string(),
    );
    push_value(
        &mut argv,
        caps,
        &[
            FlagName::Long("--ctx-size"),
            FlagName::Long("--context-size"),
            FlagName::Short("-c"),
        ],
        config.ctx_size.to_string(),
    );
    push_value(
        &mut argv,
        caps,
        &[FlagName::Short("-ngl"), FlagName::Long("--n-gpu-layers")],
        config.n_gpu_layers.to_string(),
    );
    push_value(
        &mut argv,
        caps,
        &[FlagName::Long("--batch-size"), FlagName::Short("-b")],
        config.batch_size.to_string(),
    );
    if config.ubatch_size > 0 && caps.ubatch_size {
        push_value(
            &mut argv,
            caps,
            &[
                FlagName::Long("--ubatch-size"),
                FlagName::Long("--micro-batch-size"),
                FlagName::Short("-ub"),
            ],
            config.ubatch_size.to_string(),
        );
    }
    if config.threads > 0 {
        push_value(
            &mut argv,
            caps,
            &[FlagName::Long("--threads"), FlagName::Short("-t")],
            config.threads.to_string(),
        );
    }
    if config.flash_attn && caps.flash_attn {
        if caps.flash_attn_requires_value {
            push_value(
                &mut argv,
                caps,
                &[FlagName::Long("--flash-attn"), FlagName::Short("-fa")],
                "on".to_string(),
            );
        } else {
            push_switch(
                &mut argv,
                caps,
                &[FlagName::Long("--flash-attn"), FlagName::Short("-fa")],
            );
        }
    }
    if config.mlock && caps.mlock {
        push_switch(&mut argv, caps, &[FlagName::Long("--mlock")]);
    }
    if let Some(api_key) = config.api_key.as_ref().filter(|key| !key.is_empty()) {
        if caps.api_key {
            push_value(
                &mut argv,
                caps,
                &[FlagName::Long("--api-key")],
                api_key.clone(),
            );
        }
    }
    // llama-server accepts arbitrary template files only when --jinja appears
    // before --chat-template-file on the command line.
    if config.jinja && caps.jinja {
        push_switch(&mut argv, caps, &[FlagName::Long("--jinja")]);
    }
    if let Some(chat_template) = config
        .chat_template
        .as_ref()
        .filter(|template| !template.is_empty())
    {
        if caps.chat_template {
            push_value(
                &mut argv,
                caps,
                &[
                    FlagName::Long("--chat-template"),
                    FlagName::Long("--chat-template-file"),
                ],
                chat_template.clone(),
            );
        }
    }

    argv.extend(config.extra_args.iter().cloned());
    argv
}

/// Return warnings for requested config settings unsupported by the binary.
pub fn unsupported_warnings(
    config: &ServerConfig,
    caps: &LlamaBinaryCapabilities,
) -> Vec<DetectionWarning> {
    let mut warnings = Vec::new();
    if config.flash_attn && !caps.flash_attn {
        warnings.push(DetectionWarning::unsupported("--flash-attn"));
    }
    if config.mlock && !caps.mlock {
        warnings.push(DetectionWarning::unsupported("--mlock"));
    }
    if config.api_key.as_ref().is_some_and(|key| !key.is_empty()) && !caps.api_key {
        warnings.push(DetectionWarning::unsupported("--api-key"));
    }
    if config.ubatch_size > 0 && !caps.ubatch_size {
        warnings.push(DetectionWarning::unsupported("--ubatch-size"));
    }
    if config
        .chat_template
        .as_ref()
        .is_some_and(|template| !template.is_empty())
        && !caps.chat_template
    {
        warnings.push(DetectionWarning::unsupported("--chat-template"));
    }
    if config.jinja && !caps.jinja {
        warnings.push(DetectionWarning::unsupported("--jinja"));
    }
    if unsupported_extra_arg_present(
        &config.extra_args,
        caps,
        &["-md", "--model-draft", "--spec-draft-model"],
    ) {
        warnings.push(DetectionWarning::unsupported("-md/--model-draft"));
    }
    if unsupported_extra_arg_present(&config.extra_args, caps, &["--spec-type"]) {
        warnings.push(DetectionWarning::unsupported("--spec-type"));
    }
    if unsupported_extra_arg_present(&config.extra_args, caps, &["--temp", "--temperature"]) {
        warnings.push(DetectionWarning::unsupported("--temp/--temperature"));
    }
    if unsupported_extra_arg_present(&config.extra_args, caps, &["--top-k"]) {
        warnings.push(DetectionWarning::unsupported("--top-k"));
    }
    if unsupported_extra_arg_present(&config.extra_args, caps, &["--top-p"]) {
        warnings.push(DetectionWarning::unsupported("--top-p"));
    }
    if unsupported_extra_arg_present(&config.extra_args, caps, &["--min-p"]) {
        warnings.push(DetectionWarning::unsupported("--min-p"));
    }
    if unsupported_extra_arg_present(&config.extra_args, caps, &["--repeat-penalty"]) {
        warnings.push(DetectionWarning::unsupported("--repeat-penalty"));
    }
    if unsupported_extra_arg_present(&config.extra_args, caps, &["--reasoning-format"]) {
        warnings.push(DetectionWarning::unsupported("--reasoning-format"));
    }
    warnings
}

/// Warning surfaced when a requested setting is not available in the binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionWarning {
    /// Human-readable warning message.
    pub message: String,
}

impl DetectionWarning {
    fn unsupported(flag: &'static str) -> Self {
        Self {
            message: format!("{flag} not available in this llama-server build"),
        }
    }
}

/// Error returned while probing a llama-server binary.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum CompatError {
    /// `llama-server --help` failed, so capabilities could not be detected.
    #[error("failed to run {binary} --help: {stderr}")]
    HelpFailed {
        /// Binary path that was probed.
        binary: PathBuf,
        /// Captured stderr or fallback error text.
        stderr: String,
    },
    /// The executable could not be canonicalized or read for attestation.
    #[error("failed to read llama-server executable {binary}: {detail}")]
    ExecutableRead {
        /// Binary path involved in the failure.
        binary: PathBuf,
        /// Underlying filesystem error text.
        detail: String,
    },
    /// The executable changed since its attestation was recorded.
    #[error(
        "llama-server executable hash mismatch for {binary}: expected {expected}, got {actual}"
    )]
    ExecutableHashMismatch {
        /// Binary path involved in the mismatch.
        binary: PathBuf,
        /// Persisted expected digest.
        expected: String,
        /// Digest observed during this probe.
        actual: String,
    },
}

#[derive(Debug, Clone, Copy)]
enum FlagName {
    Short(&'static str),
    Long(&'static str),
}

impl FlagName {
    fn as_str(self) -> &'static str {
        match self {
            FlagName::Short(name) | FlagName::Long(name) => name,
        }
    }
}

#[cfg(test)]
fn capabilities_from_flags(version: Option<String>, flags: Vec<String>) -> LlamaBinaryCapabilities {
    capabilities_from_help(version, "", flags)
}

fn capabilities_from_help(
    version: Option<String>,
    help: &str,
    flags: Vec<String>,
) -> LlamaBinaryCapabilities {
    let mut caps = LlamaBinaryCapabilities {
        version,
        flash_attn: false,
        flash_attn_requires_value: flash_attn_help_requires_value(help),
        mlock: false,
        api_key: false,
        ubatch_size: false,
        chat_template: false,
        jinja: false,
        reranking: false,
        flags,
    };
    caps.flash_attn = caps.has_any(&["--flash-attn", "-fa"]);
    caps.mlock = caps.has_any(&["--mlock"]);
    caps.api_key = caps.has_any(&["--api-key"]);
    caps.ubatch_size = caps.has_any(&["--ubatch-size", "--micro-batch-size", "-ub"]);
    caps.chat_template = caps.has_any(&["--chat-template", "--chat-template-file"]);
    caps.jinja = caps.has_any(&["--jinja"]);
    caps.reranking = caps.has_any(&["--reranking", "--rerank"]);
    caps
}

fn flash_attn_help_requires_value(help: &str) -> bool {
    help.lines().any(|line| {
        line.contains("--flash-attn")
            && (line.contains("[on|off|auto]")
                || line.contains("<on|off|auto>")
                || line.contains("on|off|auto"))
    })
}

fn push_value(
    argv: &mut Vec<String>,
    caps: &LlamaBinaryCapabilities,
    candidates: &[FlagName],
    value: String,
) {
    if let Some(flag) = select_flag(caps, candidates) {
        argv.push(flag.to_string());
        argv.push(value);
    }
}

fn push_switch(argv: &mut Vec<String>, caps: &LlamaBinaryCapabilities, candidates: &[FlagName]) {
    if let Some(flag) = select_flag(caps, candidates) {
        argv.push(flag.to_string());
    }
}

fn select_flag(caps: &LlamaBinaryCapabilities, candidates: &[FlagName]) -> Option<&'static str> {
    candidates
        .iter()
        .map(|candidate| candidate.as_str())
        .find(|flag| caps.flags.iter().any(|available| available == flag))
}

fn unsupported_extra_arg_present(
    extra_args: &[String],
    caps: &LlamaBinaryCapabilities,
    candidates: &[&str],
) -> bool {
    candidates.iter().any(|candidate| {
        extra_args.iter().any(|arg| arg == candidate) && !caps.has_any(&[*candidate])
    })
}

fn parse_help_flags(help: &str) -> Vec<String> {
    let mut flags = BTreeSet::new();
    for raw in help.split_whitespace() {
        let token = raw.trim_matches(|ch: char| {
            matches!(
                ch,
                ',' | ';' | ':' | '[' | ']' | '(' | ')' | '{' | '}' | '<' | '>' | '='
            )
        });
        if is_flag_token(token) {
            let flag = token
                .split_once('=')
                .map_or(token, |(name, _)| name)
                .trim_end_matches(',');
            flags.insert(flag.to_string());
        }
    }
    flags.into_iter().collect()
}

fn is_flag_token(token: &str) -> bool {
    if token.len() < 2 || !token.starts_with('-') {
        return false;
    }
    token
        .chars()
        .find(|ch| *ch != '-')
        .is_some_and(|ch| ch.is_ascii_alphabetic())
}

fn parse_version_line(stdout: &str, stderr: &str) -> Option<String> {
    stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
}

fn non_empty_error(output: &CommandOutput) -> String {
    output
        .stderr
        .lines()
        .chain(output.stdout.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("unknown error")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct FakeRunner {
        outputs: Arc<Mutex<HashMap<String, CommandOutput>>>,
    }

    impl FakeRunner {
        fn with(self, program: &Path, args: &[&str], output: CommandOutput) -> Self {
            self.outputs
                .lock()
                .expect("lock outputs")
                .insert(Self::key(program, args), output);
            self
        }

        fn success(stdout: &str) -> CommandOutput {
            CommandOutput {
                success: true,
                stdout: stdout.to_string(),
                stderr: String::new(),
            }
        }

        fn failure(stderr: &str) -> CommandOutput {
            CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: stderr.to_string(),
            }
        }

        fn key(program: &Path, args: &[&str]) -> String {
            format!("{}\0{}", program.display(), args.join("\0"))
        }
    }

    impl CommandRunner for FakeRunner {
        async fn run(&self, program: &Path, args: &[&str]) -> CommandOutput {
            self.outputs
                .lock()
                .expect("lock outputs")
                .get(&Self::key(program, args))
                .cloned()
                .unwrap_or_else(|| FakeRunner::failure("not found"))
        }
    }

    #[test]
    fn parses_help_flags_and_capabilities() {
        let flags = parse_help_flags(
            r#"
            -m, --model FNAME
            --host HOST
            --port PORT
            -c, --ctx-size N
            -ngl, --n-gpu-layers N
            -b, --batch-size N
            -ub, --ubatch-size N
            -fa, --flash-attn
            --mlock
            --api-key KEY
            --chat-template TEMPLATE
            --jinja
            --reranking
            "#,
        );
        let caps = capabilities_from_flags(Some("version".to_string()), flags.clone());
        assert!(flags.contains(&"-ngl".to_string()));
        assert!(flags.contains(&"--n-gpu-layers".to_string()));
        assert!(caps.flash_attn);
        assert!(caps.mlock);
        assert!(caps.api_key);
        assert!(caps.ubatch_size);
        assert!(caps.chat_template);
        assert!(caps.jinja);
        assert!(caps.reranking);
    }

    #[tokio::test]
    async fn probes_binary_with_runner() {
        let binary = PathBuf::from("/tmp/llama-server");
        let runner = FakeRunner::default()
            .with(
                &binary,
                &["--version"],
                FakeRunner::success("llama build 123\n"),
            )
            .with(
                &binary,
                &["--help"],
                FakeRunner::success("--model FNAME --port PORT -ngl N --flash-attn\n"),
            );

        let caps = probe_with_runner(&runner, &binary)
            .await
            .expect("probe should succeed");
        assert_eq!(caps.version, Some("llama build 123".to_string()));
        assert!(caps.flash_attn);
        assert!(!caps.flash_attn_requires_value);
        assert!(caps.has_any(&["--model"]));
    }

    #[tokio::test]
    async fn attested_probe_rejects_changed_executable() {
        let path =
            std::env::temp_dir().join(format!("lmml-compat-attestation-{}", std::process::id()));
        std::fs::write(&path, b"server-bytes").expect("write test executable");
        let digest = format!("{:x}", Sha256::digest(b"different-bytes"));
        let runner = FakeRunner::default();

        let result = probe_attested_with_runner(&runner, &path, Some(&digest)).await;
        assert!(matches!(
            result,
            Err(CompatError::ExecutableHashMismatch { .. })
        ));
        std::fs::remove_file(path).expect("remove test executable");
    }

    #[tokio::test]
    async fn attested_probe_returns_canonical_path_and_hash() {
        let root = std::env::temp_dir().join(format!(
            "lmml-compat-attestation-success-{}",
            std::process::id()
        ));
        std::fs::write(&root, b"server-bytes").expect("write test executable");
        let digest = format!("{:x}", Sha256::digest(b"server-bytes"));
        let runner = FakeRunner::default()
            .with(&root, &["--version"], FakeRunner::success("build\n"))
            .with(
                &root,
                &["--help"],
                FakeRunner::success("--model --ctx-size\n"),
            );

        let evidence = probe_attested_with_runner(&runner, &root, Some(&digest))
            .await
            .expect("attested probe");
        assert_eq!(
            evidence.executable,
            std::fs::canonicalize(&root).expect("canonical path")
        );
        assert_eq!(evidence.executable_sha256, digest);
        assert!(evidence.capabilities.flags.contains(&"--model".to_string()));
        std::fs::remove_file(root).expect("remove test executable");
    }

    #[tokio::test]
    async fn probe_fails_when_help_fails() {
        let binary = PathBuf::from("/tmp/missing-server");
        let runner = FakeRunner::default()
            .with(&binary, &["--version"], FakeRunner::failure("missing"))
            .with(&binary, &["--help"], FakeRunner::failure("missing"));

        assert_eq!(
            probe_with_runner(&runner, &binary).await,
            Err(CompatError::HelpFailed {
                binary,
                stderr: "missing".to_string(),
            })
        );
    }

    #[test]
    fn builds_argv_with_new_flag_spellings() {
        let caps = capabilities_from_flags(
            Some("new".to_string()),
            parse_help_flags(
                "--model --host --port --ctx-size -ngl --batch-size --ubatch-size --threads --flash-attn --mlock --api-key --chat-template --jinja",
            ),
        );
        let config = full_config();
        assert_eq!(
            build_argv(&config, &caps),
            vec![
                "--model",
                "/models/mistral.gguf",
                "--host",
                "0.0.0.0",
                "--port",
                "8081",
                "--ctx-size",
                "8192",
                "-ngl",
                "35",
                "--batch-size",
                "256",
                "--ubatch-size",
                "128",
                "--threads",
                "12",
                "--flash-attn",
                "--mlock",
                "--api-key",
                "secret",
                "--jinja",
                "--chat-template",
                "chatml",
                "--verbose",
            ]
        );
    }

    #[test]
    fn builds_argv_with_value_flash_attn_spellings() {
        let help = r#"
            --model FNAME
            --host HOST
            --port PORT
            --ctx-size N
            -ngl N
            --batch-size N
            --ubatch-size N
            --threads N
            -fa, --flash-attn [on|off|auto]
            --jinja
        "#;
        let caps = capabilities_from_help(
            Some("value-flash-attn".to_string()),
            help,
            parse_help_flags(help),
        );
        let mut config = full_config();
        config.mlock = false;
        config.api_key = None;
        config.chat_template = None;
        config.extra_args.clear();

        assert!(caps.flash_attn_requires_value);
        assert_eq!(
            build_argv(&config, &caps),
            vec![
                "--model",
                "/models/mistral.gguf",
                "--host",
                "0.0.0.0",
                "--port",
                "8081",
                "--ctx-size",
                "8192",
                "-ngl",
                "35",
                "--batch-size",
                "256",
                "--ubatch-size",
                "128",
                "--threads",
                "12",
                "--flash-attn",
                "on",
                "--jinja",
            ]
        );
    }

    #[test]
    fn builds_argv_with_legacy_aliases() {
        let caps = capabilities_from_flags(
            Some("old".to_string()),
            parse_help_flags("-m --host --port -c --n-gpu-layers -b -t"),
        );
        let mut config = full_config();
        config.flash_attn = false;
        config.mlock = false;
        config.api_key = None;
        config.chat_template = None;
        config.jinja = false;
        config.extra_args.clear();

        assert_eq!(
            build_argv(&config, &caps),
            vec![
                "-m",
                "/models/mistral.gguf",
                "--host",
                "0.0.0.0",
                "--port",
                "8081",
                "-c",
                "8192",
                "--n-gpu-layers",
                "35",
                "-b",
                "256",
                "-t",
                "12",
            ]
        );
    }

    #[test]
    fn omits_unsupported_optional_flags_and_reports_warnings() {
        let caps = capabilities_from_flags(
            Some("minimal".to_string()),
            parse_help_flags("-m --port -c -ngl -b"),
        );
        let config = full_config();

        let argv = build_argv(&config, &caps);
        assert!(!argv.contains(&"--flash-attn".to_string()));
        assert!(!argv.contains(&"--api-key".to_string()));

        assert_eq!(
            unsupported_warnings(&config, &caps),
            vec![
                DetectionWarning::unsupported("--flash-attn"),
                DetectionWarning::unsupported("--mlock"),
                DetectionWarning::unsupported("--api-key"),
                DetectionWarning::unsupported("--ubatch-size"),
                DetectionWarning::unsupported("--chat-template"),
                DetectionWarning::unsupported("--jinja"),
            ]
        );
    }

    #[test]
    fn reports_unsupported_mtp_and_sampling_extra_args() {
        let caps = capabilities_from_flags(
            Some("no-mtp".to_string()),
            parse_help_flags("-m --port -c -ngl -b --flash-attn"),
        );
        let mut config = ServerConfig {
            flash_attn: false,
            mlock: false,
            api_key: None,
            chat_template: None,
            jinja: false,
            ubatch_size: 0,
            ..full_config()
        };
        config.extra_args = vec![
            "-md".to_string(),
            "/models/mtp-gemma-4-12B-it.gguf".to_string(),
            "--spec-type".to_string(),
            "draft-mtp".to_string(),
            "--temp".to_string(),
            "0.6".to_string(),
            "--top-k".to_string(),
            "64".to_string(),
            "--top-p".to_string(),
            "0.9".to_string(),
            "--min-p".to_string(),
            "0.05".to_string(),
            "--repeat-penalty".to_string(),
            "1.1".to_string(),
        ];

        assert_eq!(
            unsupported_warnings(&config, &caps),
            vec![
                DetectionWarning::unsupported("-md/--model-draft"),
                DetectionWarning::unsupported("--spec-type"),
                DetectionWarning::unsupported("--temp/--temperature"),
                DetectionWarning::unsupported("--top-k"),
                DetectionWarning::unsupported("--top-p"),
                DetectionWarning::unsupported("--min-p"),
                DetectionWarning::unsupported("--repeat-penalty"),
            ]
        );
    }

    #[test]
    fn accepts_supported_mtp_and_sampling_extra_args() {
        let caps = capabilities_from_flags(
            Some("mtp".to_string()),
            parse_help_flags(
                "-m --port -c -ngl -b -md --model-draft --spec-type --temp --temperature --top-k --top-p --min-p --repeat-penalty",
            ),
        );
        let mut config = ServerConfig {
            flash_attn: false,
            mlock: false,
            api_key: None,
            chat_template: None,
            jinja: false,
            ubatch_size: 0,
            ..full_config()
        };
        config.extra_args = vec![
            "-md".to_string(),
            "/models/mtp-gemma-4-12B-it.gguf".to_string(),
            "--spec-type".to_string(),
            "draft-mtp".to_string(),
            "--temp".to_string(),
            "0.6".to_string(),
            "--top-k".to_string(),
            "64".to_string(),
            "--top-p".to_string(),
            "0.9".to_string(),
            "--min-p".to_string(),
            "0.05".to_string(),
            "--repeat-penalty".to_string(),
            "1.1".to_string(),
        ];

        assert_eq!(unsupported_warnings(&config, &caps), Vec::new());
    }

    #[test]
    fn reports_unsupported_reasoning_format_extra_arg() {
        let caps = capabilities_from_flags(
            Some("no-reasoning-format".to_string()),
            parse_help_flags("-m --port -c -ngl -b"),
        );
        let mut config = ServerConfig {
            flash_attn: false,
            mlock: false,
            api_key: None,
            chat_template: None,
            jinja: false,
            ubatch_size: 0,
            ..full_config()
        };
        config.extra_args = vec!["--reasoning-format".to_string(), "none".to_string()];

        assert_eq!(
            unsupported_warnings(&config, &caps),
            vec![DetectionWarning::unsupported("--reasoning-format")]
        );
    }

    #[test]
    fn accepts_supported_reasoning_format_extra_arg() {
        let caps = capabilities_from_flags(
            Some("reasoning-format".to_string()),
            parse_help_flags("-m --port -c -ngl -b --reasoning-format"),
        );
        let mut config = ServerConfig {
            flash_attn: false,
            mlock: false,
            api_key: None,
            chat_template: None,
            jinja: false,
            ubatch_size: 0,
            ..full_config()
        };
        config.extra_args = vec!["--reasoning-format".to_string(), "none".to_string()];

        assert_eq!(unsupported_warnings(&config, &caps), Vec::new());
    }

    fn full_config() -> ServerConfig {
        ServerConfig {
            model: PathBuf::from("/models/mistral.gguf"),
            port: 8081,
            host: "0.0.0.0".to_string(),
            ctx_size: 8192,
            n_gpu_layers: 35,
            batch_size: 256,
            ubatch_size: 128,
            threads: 12,
            flash_attn: true,
            mlock: true,
            api_key: Some("secret".to_string()),
            chat_template: Some("chatml".to_string()),
            jinja: true,
            extra_args: vec!["--verbose".to_string()],
        }
    }
}
