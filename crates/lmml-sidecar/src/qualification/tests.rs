use super::*;
use lmml_substrate::sha256_data;
use pretty_assertions::assert_eq;

fn identity() -> QualificationProcessIdentity {
    QualificationProcessIdentity {
        launch_nonce: "test-launch-nonce".into(),
        pid: 42,
        process_start_time: "test-boot-id:12345".into(),
        executable_hash: sha256_data(b"test executable"),
        package_hash: sha256_data(b"test package"),
        transaction_id: "test-transaction".into(),
    }
}

struct FakeProcess {
    observation: QualificationProcessObservation,
    stop_identity: QualificationProcessIdentity,
    observations: usize,
    stops: usize,
    signals: usize,
    hang_observation: bool,
    hang_stop: bool,
    unsupported: bool,
}

impl FakeProcess {
    fn ready() -> Self {
        Self {
            observation: QualificationProcessObservation {
                identity: identity(),
                status: SidecarStatus::Ready,
            },
            stop_identity: identity(),
            observations: 0,
            stops: 0,
            signals: 0,
            hang_observation: false,
            hang_stop: false,
            unsupported: false,
        }
    }
}

impl QualificationProcess for FakeProcess {
    async fn observe(
        &mut self,
    ) -> Result<QualificationProcessObservation, QualificationLifecycleError> {
        self.observations += 1;
        if self.hang_observation {
            std::future::pending::<()>().await;
        }
        Ok(self.observation.clone())
    }

    async fn stop_verified(
        &mut self,
        expected: &QualificationProcessIdentity,
    ) -> Result<(), QualificationLifecycleError> {
        self.stops += 1;
        if self.unsupported {
            return Err(QualificationLifecycleError::UnsupportedRecovery);
        }
        if &self.stop_identity != expected {
            return Err(QualificationLifecycleError::OwnershipMismatch);
        }
        if self.hang_stop {
            std::future::pending::<()>().await;
        }
        self.signals += 1;
        Ok(())
    }
}

fn lifecycle(state: QualificationTransactionState) -> QualificationLifecycle {
    QualificationLifecycle::new(identity(), state, Duration::from_millis(10))
        .expect("test contract")
}

fn mutations() -> [fn(&mut QualificationProcessIdentity); 6] {
    [
        |i| i.launch_nonce.push_str("-other"),
        |i| i.pid += 1,
        |i| i.process_start_time.push_str("-other-boot"),
        |i| i.executable_hash = sha256_data(b"other executable"),
        |i| i.package_hash = sha256_data(b"other package"),
        |i| i.transaction_id.push_str("-other"),
    ]
}

#[tokio::test]
async fn readiness_does_not_authorize_runtime_or_serving() {
    let mut lifecycle = lifecycle(QualificationTransactionState::OperatorActivated);
    let mut process = FakeProcess::ready();
    lifecycle
        .record_started(&mut process)
        .await
        .expect("started");
    lifecycle.verify_ready(&mut process).await.expect("ready");
    assert_eq!(
        lifecycle.state(),
        QualificationTransactionState::ProcessStarted
    );
    assert_eq!(lifecycle.identity(), &identity());
    assert!(!lifecycle.cleanup_confirmed());
    lifecycle.recover(&mut process).await.expect("recover");
    lifecycle.recover(&mut process).await.expect("idempotent");
    assert_eq!(lifecycle.state(), QualificationTransactionState::Revoked);
    assert!(lifecycle.cleanup_confirmed());
    assert_eq!(
        (process.observations, process.stops, process.signals),
        (3, 1, 1)
    );
}

#[tokio::test]
async fn every_identity_field_is_required_before_start_readiness_and_stop() {
    for mutate in mutations() {
        let mut process = FakeProcess::ready();
        mutate(&mut process.observation.identity);
        let mut starting = lifecycle(QualificationTransactionState::OperatorActivated);
        assert!(matches!(
            starting.record_started(&mut process).await,
            Err(QualificationLifecycleError::OwnershipMismatch)
        ));
        assert_eq!(
            starting.state(),
            QualificationTransactionState::OperatorActivated
        );
        let mut running = lifecycle(QualificationTransactionState::ProcessStarted);
        assert!(matches!(
            running.verify_ready(&mut process).await,
            Err(QualificationLifecycleError::OwnershipMismatch)
        ));
        assert!(matches!(
            running.recover(&mut process).await,
            Err(QualificationLifecycleError::OwnershipMismatch)
        ));
        assert_eq!(
            running.state(),
            QualificationTransactionState::ProcessStarted
        );
        assert!(!running.cleanup_confirmed());
        assert_eq!((process.stops, process.signals), (0, 0));
    }
}

#[tokio::test]
async fn stale_observation_cannot_authorize_signal_at_stop_boundary() {
    for mutate in mutations() {
        let mut process = FakeProcess::ready();
        mutate(&mut process.stop_identity);
        let mut lifecycle = lifecycle(QualificationTransactionState::ActivationCommitted);
        assert!(matches!(
            lifecycle.recover(&mut process).await,
            Err(QualificationLifecycleError::OwnershipMismatch)
        ));
        assert_eq!((process.stops, process.signals), (1, 0));
        assert!(!lifecycle.cleanup_confirmed());
        assert_eq!(
            lifecycle.state(),
            QualificationTransactionState::ActivationCommitted
        );
    }
}

#[tokio::test]
async fn deadlines_preserve_ownership_and_allow_retry() {
    for hang_observation in [true, false] {
        let mut process = FakeProcess::ready();
        process.hang_observation = hang_observation;
        process.hang_stop = !hang_observation;
        let mut lifecycle = lifecycle(QualificationTransactionState::ProcessStarted);
        assert!(matches!(
            lifecycle.recover(&mut process).await,
            Err(QualificationLifecycleError::Timeout)
        ));
        assert_eq!(
            lifecycle.state(),
            QualificationTransactionState::ProcessStarted
        );
        assert!(!lifecycle.cleanup_confirmed());
        assert_eq!(process.signals, 0);
        process.hang_observation = false;
        process.hang_stop = false;
        lifecycle.recover(&mut process).await.expect("retry");
        assert!(lifecycle.cleanup_confirmed());
    }
}

#[tokio::test]
async fn observation_only_adapter_defaults_to_unsupported_signaling() {
    struct ObservationOnly;
    impl QualificationProcess for ObservationOnly {
        async fn observe(
            &mut self,
        ) -> Result<QualificationProcessObservation, QualificationLifecycleError> {
            Ok(FakeProcess::ready().observation)
        }
    }
    let mut lifecycle = lifecycle(QualificationTransactionState::ProcessStarted);
    assert!(matches!(
        lifecycle.recover(&mut ObservationOnly).await,
        Err(QualificationLifecycleError::UnsupportedRecovery)
    ));
    assert!(!lifecycle.cleanup_confirmed());
}

#[tokio::test]
async fn serving_states_recover_only_to_revoked() {
    for state in [
        QualificationTransactionState::OperatorActivated,
        QualificationTransactionState::ProcessStarted,
        QualificationTransactionState::RuntimeVerified,
        QualificationTransactionState::GatewayActivationIntent,
        QualificationTransactionState::GatewayActivated,
        QualificationTransactionState::LeaseBound,
        QualificationTransactionState::ActivationCommitted,
    ] {
        let mut lifecycle = lifecycle(state);
        let mut process = FakeProcess::ready();
        lifecycle.recover(&mut process).await.expect("recover");
        assert_eq!(lifecycle.state(), QualificationTransactionState::Revoked);
        assert!(lifecycle.cleanup_confirmed());
        assert_eq!((process.stops, process.signals), (1, 1));
    }
}

#[tokio::test]
async fn unsupported_recovery_never_reports_cleanup_or_signals() {
    let mut process = FakeProcess::ready();
    process.unsupported = true;
    let mut lifecycle = lifecycle(QualificationTransactionState::Revoked);
    assert!(matches!(
        lifecycle.recover(&mut process).await,
        Err(QualificationLifecycleError::UnsupportedRecovery)
    ));
    assert!(!lifecycle.cleanup_confirmed());
    assert_eq!(process.signals, 0);
}

#[tokio::test]
async fn persisted_revocation_and_child_exit_are_not_cleanup_proofs() {
    for status in [
        SidecarStatus::Starting,
        SidecarStatus::Ready,
        SidecarStatus::Exited { status: "0".into() },
        SidecarStatus::Failed {
            reason: "readiness".into(),
        },
        SidecarStatus::Stopped,
    ] {
        let mut process = FakeProcess::ready();
        process.observation.status = status;
        let mut lifecycle = lifecycle(QualificationTransactionState::Revoked);
        assert!(!lifecycle.cleanup_confirmed());
        lifecycle
            .recover(&mut process)
            .await
            .expect("verified stop");
        assert_eq!((process.stops, process.signals), (1, 1));
        assert!(lifecycle.cleanup_confirmed());
    }
}

#[tokio::test]
async fn recovery_rejects_simulation_and_unowned_states_without_observation() {
    for state in [
        QualificationTransactionState::Created,
        QualificationTransactionState::Reserved,
        QualificationTransactionState::AuthorizationBound,
        QualificationTransactionState::LaunchPending,
        QualificationTransactionState::SimulationVerified,
        QualificationTransactionState::SimulationLeaseBound,
        QualificationTransactionState::Released,
        QualificationTransactionState::Expired,
        QualificationTransactionState::QuarantineFailed,
    ] {
        let mut process = FakeProcess::ready();
        let mut lifecycle = lifecycle(state);
        assert!(matches!(
            lifecycle.recover(&mut process).await,
            Err(QualificationLifecycleError::InvalidRecoveryState)
        ));
        assert!(lifecycle.record_started(&mut process).await.is_err());
        assert!(lifecycle.verify_ready(&mut process).await.is_err());
        assert_eq!(
            (process.observations, process.stops, process.signals),
            (0, 0, 0)
        );
        assert_eq!(lifecycle.state(), state);
    }
}

#[tokio::test]
async fn non_ready_status_cannot_pass_readiness() {
    for status in [
        SidecarStatus::Starting,
        SidecarStatus::Exited { status: "0".into() },
        SidecarStatus::Failed {
            reason: "failed".into(),
        },
        SidecarStatus::Stopped,
    ] {
        let mut process = FakeProcess::ready();
        process.observation.status = status;
        let lifecycle = lifecycle(QualificationTransactionState::ProcessStarted);
        assert!(matches!(
            lifecycle.verify_ready(&mut process).await,
            Err(QualificationLifecycleError::NotReady)
        ));
    }
}

#[test]
fn rejects_missing_identity_and_unbounded_deadlines() {
    let state = QualificationTransactionState::OperatorActivated;
    for timeout in [Duration::ZERO, Duration::from_secs(31), Duration::MAX] {
        assert!(matches!(
            QualificationLifecycle::new(identity(), state, timeout),
            Err(QualificationLifecycleError::InvalidTimeout)
        ));
    }
    for mutate in [
        (|i: &mut QualificationProcessIdentity| i.launch_nonce.clear())
            as fn(&mut QualificationProcessIdentity),
        |i| i.pid = 0,
        |i| i.process_start_time.clear(),
        |i| i.executable_hash = lmml_substrate::Hash256::parse("0".repeat(64)).expect("hash"),
        |i| i.package_hash = lmml_substrate::Hash256::parse("0".repeat(64)).expect("hash"),
        |i| i.transaction_id.clear(),
    ] {
        let mut identity = identity();
        mutate(&mut identity);
        assert!(QualificationLifecycle::new(identity, state, Duration::from_secs(1)).is_err());
    }
}
