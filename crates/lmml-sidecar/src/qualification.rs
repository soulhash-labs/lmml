//! Bounded, opt-in lifecycle coordination for controlled qualification.
//!
//! [`QualificationLifecycle`] reuses substrate process identity and serving
//! transitions, and [`crate::SidecarStatus`] for authoritative child status.
//! It cannot launch, authorize, activate a gateway, issue a lease, or sign a
//! result. It intentionally has no production [`QualificationProcess`] adapter.
//!
//! Integration must verify operator/package authority before launch, durably
//! journal ownership before serving, and implement a pinned OS process
//! capability. In particular, comparing `/proc` data and subsequently signaling
//! a numeric PID is NOT sufficient: exit/PID reuse can race those operations.
//! Recovery may only stop the pinned process after checking all identity fields;
//! it must never adopt a PID found in a journal as an owned child.

use std::future::Future;
use std::time::Duration;

use lmml_substrate::{
    validate_qualification_process_identity, validate_qualification_transition,
    QualificationProcessIdentity, QualificationTransactionState, SubstrateError,
};
use thiserror::Error;

use crate::SidecarStatus;

/// One coherent observation of a pinned process, not a copy of journal claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualificationProcessObservation {
    /// Independently observed identity including nonce and immutable package binding.
    /// Start time must include a boot identity to distinguish host reboots.
    pub identity: QualificationProcessIdentity,
    /// Authoritative supervised child state.
    pub status: SidecarStatus,
}

/// Backend contract for an owned, pinned qualification process capability.
///
/// Implementations must independently observe the executable bytes, boot-scoped
/// OS start time, and trusted launch nonce/package/transaction binding. An
/// endpoint's self-reported identity or persisted PID alone is not evidence.
/// No implementation is supplied for raw PIDs or the generic sidecar handle.
///
/// Both operations must be cancellation-safe: a dropped future retains process
/// ownership and must not detach cleanup work. `stop_verified` must recheck the
/// complete identity at the destructive boundary, signal only the pinned owned
/// process/tree, and return success only once termination and reaping are
/// confirmed. A timeout does not prove termination and must permit safe retry.
pub trait QualificationProcess: Send {
    /// Read current evidence from the pinned process capability.
    fn observe(
        &mut self,
    ) -> impl Future<Output = Result<QualificationProcessObservation, QualificationLifecycleError>> + Send;

    /// Compare all fields again and terminate/reap only the matching owned process.
    /// The default refuses signaling when no safe ownership adapter is available.
    fn stop_verified(
        &mut self,
        _expected: &QualificationProcessIdentity,
    ) -> impl Future<Output = Result<(), QualificationLifecycleError>> + Send {
        async { Err(QualificationLifecycleError::UnsupportedRecovery) }
    }
}

/// Fail-closed lifecycle errors; errors never imply cleanup has completed.
#[derive(Debug, Error)]
pub enum QualificationLifecycleError {
    /// The substrate rejected evidence or a serving-state transition.
    #[error("invalid qualification contract: {0}")]
    Contract(#[from] SubstrateError),
    /// The deadline must be finite, positive, and within the controller bound.
    #[error("qualification operation timeout must be greater than zero and at most 30 seconds")]
    InvalidTimeout,
    /// A pinned process does not match the complete recorded ownership identity.
    #[error("qualification process ownership mismatch; do not signal the recorded PID")]
    OwnershipMismatch,
    /// The platform cannot provide a pinned process ownership capability.
    #[error(
        "verified recovery signaling is unsupported; retain ownership evidence for reconciliation"
    )]
    UnsupportedRecovery,
    /// Readiness alone cannot substitute for independent runtime verification.
    #[error("qualification process is not ready; retain ownership and recover it")]
    NotReady,
    /// Cleanup is not an admissible transition for this state.
    #[error("qualification recovery is not permitted from this state")]
    InvalidRecoveryState,
    /// The backend did not complete in the bounded interval.
    #[error("qualification operation timed out; ownership and cleanup remain unresolved")]
    Timeout,
    /// OS evidence or process control failed.
    #[error("qualification process backend failed: {0}")]
    Backend(#[source] std::io::Error),
}

/// Non-serving controller bound to one complete process identity.
///
/// Construction records expectations only, not authority or observed ownership.
/// `verify_ready` checks supervision but does not advance to `RuntimeVerified`:
/// endpoint, model, and runtime evidence remain the adapter's responsibility.
/// Recovery only revokes after verified termination and never resumes serving.
///
/// ```ignore
/// let mut lifecycle = QualificationLifecycle::new(recorded_identity, state, timeout)?;
/// // `pinned` comes from a trusted OS ownership adapter, never a PID lookup.
/// lifecycle.recover(&mut pinned).await?;
/// assert_eq!(lifecycle.state(), QualificationTransactionState::Revoked);
/// ```
#[derive(Debug)]
pub struct QualificationLifecycle {
    identity: QualificationProcessIdentity,
    state: QualificationTransactionState,
    timeout: Duration,
    cleanup_confirmed: bool,
}

impl QualificationLifecycle {
    /// Bind expected ownership and a persisted serving state without launching.
    /// Persisted `Revoked` is not proof of cleanup: recovery still checks it.
    pub fn new(
        identity: QualificationProcessIdentity,
        state: QualificationTransactionState,
        timeout: Duration,
    ) -> Result<Self, QualificationLifecycleError> {
        validate_qualification_process_identity(&identity)?;
        if timeout.is_zero() || timeout > Duration::from_secs(30) {
            return Err(QualificationLifecycleError::InvalidTimeout);
        }
        Ok(Self {
            identity,
            state,
            timeout,
            cleanup_confirmed: false,
        })
    }

    /// Return the current substrate state; this controller never grants serving.
    pub fn state(&self) -> QualificationTransactionState {
        self.state
    }

    /// Return the immutable expected process evidence for durable journaling.
    pub fn identity(&self) -> &QualificationProcessIdentity {
        &self.identity
    }

    /// Whether this controller has confirmed termination, not merely revocation.
    pub fn cleanup_confirmed(&self) -> bool {
        self.cleanup_confirmed
    }

    /// Bind observed process ownership using the existing serving transition.
    /// The caller must have independently validated operator activation.
    pub async fn record_started(
        &mut self,
        process: &mut impl QualificationProcess,
    ) -> Result<(), QualificationLifecycleError> {
        validate_qualification_transition(
            Some(self.state),
            QualificationTransactionState::ProcessStarted,
        )?;
        let observed = self.observe_matching(process).await?;
        if !matches!(
            observed.status,
            SidecarStatus::Starting | SidecarStatus::Ready
        ) {
            return Err(QualificationLifecycleError::NotReady);
        }
        self.state = QualificationTransactionState::ProcessStarted;
        Ok(())
    }

    /// Check exact ownership and supervised readiness without asserting runtime verification.
    pub async fn verify_ready(
        &self,
        process: &mut impl QualificationProcess,
    ) -> Result<(), QualificationLifecycleError> {
        validate_qualification_transition(
            Some(self.state),
            QualificationTransactionState::RuntimeVerified,
        )?;
        if self.observe_matching(process).await?.status != SidecarStatus::Ready {
            return Err(QualificationLifecycleError::NotReady);
        }
        Ok(())
    }

    /// Stop only verified ownership and revoke; a successful repeat is a no-op.
    ///
    /// Even a terminal observation requires backend termination confirmation:
    /// direct-child exit does not prove that its owned descendants have exited.
    /// Observation and shutdown share a single deadline. On any error the state
    /// and ownership expectation remain unchanged for explicit reconciliation.
    pub async fn recover(
        &mut self,
        process: &mut impl QualificationProcess,
    ) -> Result<(), QualificationLifecycleError> {
        if self.cleanup_confirmed {
            return Ok(());
        }
        if !matches!(
            self.state,
            QualificationTransactionState::OperatorActivated
                | QualificationTransactionState::ProcessStarted
                | QualificationTransactionState::RuntimeVerified
                | QualificationTransactionState::GatewayActivationIntent
                | QualificationTransactionState::GatewayActivated
                | QualificationTransactionState::LeaseBound
                | QualificationTransactionState::ActivationCommitted
                | QualificationTransactionState::Revoked
        ) {
            return Err(QualificationLifecycleError::InvalidRecoveryState);
        }
        if self.state != QualificationTransactionState::Revoked {
            validate_qualification_transition(
                Some(self.state),
                QualificationTransactionState::Revoked,
            )?;
        }
        tokio::time::timeout(self.timeout, async {
            self.observe_matching(process).await?;
            process.stop_verified(&self.identity).await
        })
        .await
        .map_err(|_| QualificationLifecycleError::Timeout)??;
        self.state = QualificationTransactionState::Revoked;
        self.cleanup_confirmed = true;
        Ok(())
    }

    async fn observe_matching(
        &self,
        process: &mut impl QualificationProcess,
    ) -> Result<QualificationProcessObservation, QualificationLifecycleError> {
        let observed = tokio::time::timeout(self.timeout, process.observe())
            .await
            .map_err(|_| QualificationLifecycleError::Timeout)??;
        validate_qualification_process_identity(&observed.identity)?;
        if observed.identity != self.identity {
            return Err(QualificationLifecycleError::OwnershipMismatch);
        }
        Ok(observed)
    }
}

#[cfg(test)]
mod tests;
