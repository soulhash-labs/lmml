//! Generic supervised process boundary for non-llama.cpp runtime adapters.
//!
//! This crate owns child-process lifecycle, streamed logs, readiness polling,
//! process-tree shutdown, and lifecycle events. Runtime adapters retain
//! ownership of command construction, endpoint verification, model identity,
//! and backend-specific metrics.

mod qualification;

pub use qualification::{
    QualificationLifecycle, QualificationLifecycleError, QualificationProcess,
    QualificationProcessObservation,
};

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc, Mutex};

/// A fully resolved sidecar command before process creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarCommand {
    /// Executable to run.
    pub program: PathBuf,
    /// Backend-specific arguments.
    pub args: Vec<String>,
    /// Explicit child environment. The parent environment is never inherited.
    pub environment: BTreeMap<String, String>,
    /// Optional private working directory.
    pub working_directory: Option<PathBuf>,
}

/// Lifecycle events emitted by a supervised sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarEvent {
    /// The backend readiness probe succeeded.
    Ready,
    /// The child or its process group exited unexpectedly.
    Exited { status: String },
    /// The sidecar failed before reaching readiness.
    Failed { reason: String },
    /// LMML intentionally stopped the sidecar.
    Stopped,
}

/// Authoritative terminal and readiness state for a sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarStatus {
    /// The child exists but readiness has not completed.
    Starting,
    /// The readiness probe completed and the child is still alive.
    Ready,
    /// The child exited without an intentional stop.
    Exited { status: String },
    /// Startup failed before readiness.
    Failed { reason: String },
    /// LMML intentionally stopped the child.
    Stopped,
}

/// Lifecycle errors from the generic sidecar boundary.
#[derive(Debug, Error)]
pub enum SidecarError {
    /// Child process creation failed.
    #[error("failed to start sidecar {program}: {source}")]
    Spawn {
        /// Program that could not be started.
        program: PathBuf,
        /// Underlying process error.
        #[source]
        source: std::io::Error,
    },
    /// The child exited before readiness.
    #[error("sidecar exited before readiness with status {status}")]
    ExitedBeforeReady {
        /// Child exit status, if available.
        status: String,
    },
    /// Readiness did not complete before the deadline.
    #[error("sidecar readiness timed out after {timeout:?}")]
    ReadinessTimeout {
        /// Configured readiness timeout.
        timeout: Duration,
    },
    /// Child shutdown failed.
    #[error("failed to stop sidecar: {0}")]
    Stop(#[source] std::io::Error),
    /// Child wait failed.
    #[error("failed waiting for sidecar: {0}")]
    Wait(#[source] std::io::Error),
}

/// A running sidecar child owned by LMML.
#[derive(Debug, Clone)]
pub struct SidecarHandle {
    child: Arc<Mutex<Option<Child>>>,
    owner: Arc<()>,
    stopping: Arc<std::sync::atomic::AtomicBool>,
    events: broadcast::Sender<SidecarEvent>,
    status: Arc<Mutex<SidecarStatus>>,
}

impl SidecarHandle {
    /// Subscribe to lifecycle transitions for gateway and lease management.
    pub fn subscribe(&self) -> broadcast::Receiver<SidecarEvent> {
        self.events.subscribe()
    }

    /// Return the authoritative lifecycle state, including terminal states.
    pub async fn status(&self) -> SidecarStatus {
        self.status.lock().await.clone()
    }

    /// Return the child PID while the process is alive.
    pub async fn pid(&self) -> Option<u32> {
        self.child.lock().await.as_ref().and_then(Child::id)
    }

    /// Poll a backend-owned readiness probe until it succeeds or the child exits.
    pub async fn wait_until_ready<F, Fut>(
        &self,
        timeout: Duration,
        mut probe: F,
    ) -> Result<(), SidecarError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let started = Instant::now();
        while started.elapsed() < timeout {
            if let Some(status) = self.try_wait().await? {
                let status = status.to_string();
                self.set_status(SidecarStatus::Failed {
                    reason: format!("exited before readiness with status {status}"),
                })
                .await;
                let _ = self.events.send(SidecarEvent::Failed {
                    reason: format!("exited before readiness with status {status}"),
                });
                return Err(SidecarError::ExitedBeforeReady { status });
            }
            if probe().await {
                if let Some(status) = self.try_wait().await? {
                    let status = status.to_string();
                    self.set_status(SidecarStatus::Failed {
                        reason: format!("exited during readiness with status {status}"),
                    })
                    .await;
                    let _ = self.events.send(SidecarEvent::Failed {
                        reason: format!("exited during readiness with status {status}"),
                    });
                    return Err(SidecarError::ExitedBeforeReady { status });
                }
                self.set_status(SidecarStatus::Ready).await;
                let _ = self.events.send(SidecarEvent::Ready);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.set_status(SidecarStatus::Failed {
            reason: format!("readiness timed out after {timeout:?}"),
        })
        .await;
        let _ = self.events.send(SidecarEvent::Failed {
            reason: format!("readiness timed out after {timeout:?}"),
        });
        Err(SidecarError::ReadinessTimeout { timeout })
    }

    /// Terminate the complete process group and wait for the direct child.
    pub async fn stop(&self) -> Result<(), SidecarError> {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(pid) = self.pid().await {
            terminate_process_group(pid, KillSignal::Term).map_err(SidecarError::Stop)?;
        }
        let mut child = self.child.lock().await.take();
        if let Some(child) = child.as_mut() {
            let result = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            if result.is_err() {
                if let Some(pid) = child.id() {
                    terminate_process_group(pid, KillSignal::Kill).map_err(SidecarError::Stop)?;
                }
                child.kill().await.map_err(SidecarError::Stop)?;
                child.wait().await.map_err(SidecarError::Wait)?;
            } else if let Ok(wait_result) = result {
                wait_result.map_err(SidecarError::Wait)?;
            }
        }
        *self.status.lock().await = SidecarStatus::Stopped;
        let _ = self.events.send(SidecarEvent::Stopped);
        Ok(())
    }

    async fn set_status(&self, status: SidecarStatus) {
        *self.status.lock().await = status;
    }

    async fn try_wait(&self) -> Result<Option<std::process::ExitStatus>, SidecarError> {
        self.child
            .lock()
            .await
            .as_mut()
            .and_then(|child| child.try_wait().transpose())
            .transpose()
            .map_err(SidecarError::Wait)
    }
}

impl Drop for SidecarHandle {
    fn drop(&mut self) {
        if Arc::strong_count(&self.owner) != 1 {
            return;
        }
        if let Ok(mut child) = self.child.try_lock() {
            if let Some(child) = child.as_mut() {
                if let Some(pid) = child.id() {
                    let _ = terminate_process_group(pid, KillSignal::Kill);
                }
                let _ = child.start_kill();
            }
        }
    }
}

/// Spawn a sidecar with an explicit environment and process-group boundary.
pub fn spawn_sidecar(
    command: &SidecarCommand,
    log_tx: mpsc::Sender<String>,
) -> Result<SidecarHandle, SidecarError> {
    let mut process = Command::new(&command.program);
    process
        .args(&command.args)
        .env_clear()
        .env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        )
        .envs(&command.environment)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(directory) = &command.working_directory {
        process.current_dir(directory);
    }
    configure_process_group(&mut process);
    let mut child = process.spawn().map_err(|source| SidecarError::Spawn {
        program: command.program.clone(),
        source,
    })?;
    if let Some(stdout) = child.stdout.take() {
        spawn_log_reader(stdout, log_tx.clone(), "stdout");
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_log_reader(stderr, log_tx, "stderr");
    }
    let (events, _) = broadcast::channel(16);
    let handle = SidecarHandle {
        child: Arc::new(Mutex::new(Some(child))),
        owner: Arc::new(()),
        stopping: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        events,
        status: Arc::new(Mutex::new(SidecarStatus::Starting)),
    };
    spawn_exit_monitor(
        handle.child.clone(),
        handle.stopping.clone(),
        handle.events.clone(),
        handle.status.clone(),
    );
    Ok(handle)
}

fn spawn_exit_monitor(
    child: Arc<Mutex<Option<Child>>>,
    stopping: Arc<std::sync::atomic::AtomicBool>,
    events: broadcast::Sender<SidecarEvent>,
    status: Arc<Mutex<SidecarStatus>>,
) {
    tokio::spawn(async move {
        loop {
            let result = child
                .lock()
                .await
                .as_mut()
                .and_then(|child| child.try_wait().transpose())
                .transpose();
            match result {
                Ok(Some(exit_status)) => {
                    if !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                        *status.lock().await = SidecarStatus::Exited {
                            status: exit_status.to_string(),
                        };
                        let _ = events.send(SidecarEvent::Exited {
                            status: exit_status.to_string(),
                        });
                    }
                    break;
                }
                Ok(None) => tokio::time::sleep(Duration::from_millis(100)).await,
                Err(error) => {
                    *status.lock().await = SidecarStatus::Exited {
                        status: error.to_string(),
                    };
                    let _ = events.send(SidecarEvent::Exited {
                        status: error.to_string(),
                    });
                    break;
                }
            }
        }
    });
}

#[derive(Debug, Clone, Copy)]
enum KillSignal {
    Term,
    Kill,
}

#[cfg(unix)]
fn terminate_process_group(pid: u32, signal: KillSignal) -> std::io::Result<()> {
    let result = unsafe {
        libc::kill(
            -(pid as libc::pid_t),
            match signal {
                KillSignal::Term => libc::SIGTERM,
                KillSignal::Kill => libc::SIGKILL,
            },
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(error)
}

#[cfg(not(unix))]
fn terminate_process_group(pid: u32, signal: KillSignal) -> std::io::Result<()> {
    // Process groups are unavailable here; callers continue with Child::kill().
    let _ = (pid, signal);
    Ok(())
}

#[cfg(unix)]
fn configure_process_group(process: &mut Command) {
    unsafe {
        process.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn configure_process_group(_process: &mut Command) {}

fn spawn_log_reader<R>(reader: R, log_tx: mpsc::Sender<String>, stream: &'static str)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if log_tx.send(format!("[{stream}] {line}")).await.is_err() {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(script: &str) -> SidecarCommand {
        SidecarCommand {
            program: PathBuf::from("sh"),
            args: vec!["-c".into(), script.into()],
            environment: BTreeMap::new(),
            working_directory: None,
        }
    }

    #[tokio::test]
    async fn supervises_a_child_and_streams_logs() {
        let (log_tx, mut log_rx) = mpsc::channel(8);
        let handle = spawn_sidecar(&command("echo ready; sleep 10"), log_tx).expect("spawn");
        let mut events = handle.subscribe();
        handle
            .wait_until_ready(Duration::from_secs(1), || async { true })
            .await
            .expect("ready");
        assert!(matches!(
            events.recv().await.expect("event"),
            SidecarEvent::Ready
        ));
        assert_eq!(handle.status().await, SidecarStatus::Ready);
        let line = tokio::time::timeout(Duration::from_secs(1), log_rx.recv())
            .await
            .expect("log timeout")
            .expect("log line");
        assert!(line.contains("ready"));
        handle.stop().await.expect("stop");
        assert!(handle.pid().await.is_none());
    }

    #[tokio::test]
    async fn dropping_a_clone_does_not_kill_the_owner() {
        let (log_tx, _) = mpsc::channel(8);
        let handle = spawn_sidecar(&command("sleep 10"), log_tx).expect("spawn");
        let clone = handle.clone();
        drop(clone);
        assert!(handle.pid().await.is_some());
        handle.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn emits_exit_after_ready() {
        let (log_tx, _) = mpsc::channel(8);
        let handle = spawn_sidecar(&command("sleep 0.1"), log_tx).expect("spawn");
        let mut events = handle.subscribe();
        handle
            .wait_until_ready(Duration::from_secs(1), || async { true })
            .await
            .expect("ready");
        assert!(matches!(
            events.recv().await.expect("ready event"),
            SidecarEvent::Ready
        ));
        assert!(matches!(
            events.recv().await.expect("exit event"),
            SidecarEvent::Exited { .. }
        ));
        assert!(matches!(
            handle.status().await,
            SidecarStatus::Exited { .. }
        ));
    }

    #[tokio::test]
    async fn does_not_inherit_parent_environment() {
        let (log_tx, mut log_rx) = mpsc::channel(8);
        let handle = spawn_sidecar(
            &command("printf '%s' \"${LMML_SIDEcar_SECRET-unset}\""),
            log_tx,
        )
        .expect("spawn");
        let output = tokio::time::timeout(Duration::from_secs(1), log_rx.recv())
            .await
            .expect("log timeout")
            .expect("log line");
        assert!(output.ends_with("unset"));
        handle.stop().await.expect("stop");
    }
}
