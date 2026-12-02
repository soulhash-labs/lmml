//! Backend-neutral resource planning for LMML.
//!
//! CMIO describes placement intent, estimates resource requirements with
//! checked arithmetic, and atomically reserves capacity. Backend adapters own
//! command-line translation and effective-placement verification.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable identity of a physical host used by qualification and performance records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareFingerprint {
    /// Stable host identity supplied by LMML's hardware probe.
    pub host_id: String,
    /// CPU architecture, such as `x86_64`.
    pub architecture: String,
    /// CPU model when available.
    pub cpu_model: Option<String>,
    /// GPU/accelerator identities and driver versions.
    pub accelerators: Vec<String>,
    /// Physical NUMA node count when known.
    pub numa_nodes: Option<u32>,
    /// Hardware and driver evidence hash.
    pub evidence_hash: String,
}

/// Dynamic resources observed at one point in time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveResourceSnapshot {
    /// Snapshot timestamp in RFC3339 form.
    pub observed_at: String,
    /// Monotonic wall-clock sample time used for freshness checks when known.
    #[serde(default)]
    pub observed_epoch_seconds: Option<u64>,
    /// Total available RAM capacity for LMML reservations.
    pub ram_bytes: u64,
    /// Total available VRAM capacity for LMML reservations.
    pub vram_bytes: u64,
    /// CPU capacity represented in logical-thread milliseconds per second.
    pub cpu_millis: u64,
    /// Storage capacity available to managed artifacts.
    pub storage_bytes: u64,
    /// Optional I/O budget in bytes per second.
    pub io_bytes_per_second: Option<u64>,
    /// Dynamic pressure or telemetry evidence hash.
    pub evidence_hash: String,
}

/// Qualification evidence required by a placement plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationReference {
    /// Signed qualification receipt identifier.
    pub receipt_id: String,
    /// Scope covered by the receipt, such as model and runtime build.
    pub scope: String,
    /// Receipt freshness deadline in RFC3339 form.
    pub expires_at: String,
}

/// Workload requirements independent of a runtime's command syntax.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkloadRequirements {
    /// Model lineage requested by the workload.
    pub model_lineage_id: String,
    /// Required input context capacity.
    pub context_tokens: u32,
    /// Expected output token count for planning.
    pub output_tokens: u32,
    /// Maximum concurrent request count.
    pub concurrency: u16,
    /// Whether speculative or approximate execution is permitted.
    pub approximate_execution: bool,
}

/// Resource budget independent of backend placement controls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceBudget {
    /// Minimum RAM that must remain reserved for the workload.
    pub ram_bytes: u64,
    /// Minimum VRAM that must remain reserved for the workload.
    pub vram_bytes: u64,
    /// CPU share in logical-thread milliseconds per second.
    pub cpu_millis: u64,
    /// Storage required for model, cache, and temporary artifacts.
    pub storage_bytes: u64,
    /// Optional sustained I/O reservation.
    pub io_bytes_per_second: Option<u64>,
}

/// Requested weight and state residency intent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResidencyRequirements {
    /// Preferred execution tiers, from fastest to slowest.
    pub preferred_tiers: Vec<String>,
    /// Whether storage-backed execution is allowed.
    pub allow_storage_backing: bool,
    /// Required safety headroom in bytes.
    pub safety_headroom_bytes: u64,
}

/// Backend-independent placement topology.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionTopology {
    /// One host and one accelerator or CPU execution domain.
    SingleHost,
    /// Multiple accelerators in one host.
    MultiAcceleratorHost,
    /// Multiple approved hosts.
    MultiNode,
}

/// Backend-specific placement extension owned by an adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "backend", content = "placement", rename_all = "snake_case")]
pub enum BackendPlacement {
    /// llama.cpp-specific placement is interpreted only by its adapter.
    LlamaCpp(BTreeMap<String, String>),
    /// Colibri-specific residency settings.
    Colibri(BTreeMap<String, String>),
    /// OpenSet-specific CPU and cache settings.
    OpenSet(BTreeMap<String, String>),
    /// Kimi/WASTE-specific storage-backed settings.
    Kimi(BTreeMap<String, String>),
}

/// Complete backend-neutral placement intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementPlan {
    /// Stable plan identifier.
    pub plan_id: String,
    /// Model and workload requirements.
    pub workload: WorkloadRequirements,
    /// Resource budget used by admission.
    pub budget: ResourceBudget,
    /// Requested topology.
    pub topology: ExecutionTopology,
    /// Residency constraints.
    pub residency: ResidencyRequirements,
    /// Runtime qualification references.
    pub qualifications: Vec<QualificationReference>,
    /// Adapter-owned extension, never parsed by CMIO.
    pub backend_placement: BackendPlacement,
}

/// Resource terms used by the admission algebra.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceEstimate {
    /// Resident GPU weights.
    pub gpu_weights_bytes: u64,
    /// GPU attention cache.
    pub gpu_kv_bytes: u64,
    /// GPU recurrent state.
    pub gpu_recurrent_bytes: u64,
    /// GPU scratch and staging.
    pub gpu_scratch_bytes: u64,
    /// GPU expert cache.
    pub gpu_expert_cache_bytes: u64,
    /// GPU duplicated tensors and transfer buffers.
    pub gpu_duplicate_bytes: u64,
    /// GPU runtime overhead.
    pub gpu_overhead_bytes: u64,
    /// GPU safety headroom.
    pub gpu_headroom_bytes: u64,
    /// Corresponding RAM terms.
    pub cpu_weights_bytes: u64,
    /// Host attention cache.
    pub cpu_kv_bytes: u64,
    /// Host recurrent state.
    pub cpu_recurrent_bytes: u64,
    /// Host scratch and staging.
    pub cpu_scratch_bytes: u64,
    /// Host expert cache.
    pub cpu_expert_cache_bytes: u64,
    /// Host duplicated tensors and transfer buffers.
    pub cpu_duplicate_bytes: u64,
    /// Host runtime overhead.
    pub cpu_overhead_bytes: u64,
    /// Host safety headroom.
    pub cpu_headroom_bytes: u64,
    /// Storage-backed model and cache capacity.
    pub storage_bytes: u64,
    /// CPU share required by the candidate.
    pub cpu_millis: u64,
    /// Sustained I/O required by the candidate.
    pub io_bytes_per_second: u64,
}

/// Admission result for a placement candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdmissionStatus {
    /// The estimate fits the supplied, fresh resource evidence.
    Accepted,
    /// Evidence is incomplete or uncertain; automatic scheduling must not use it.
    Uncertain,
    /// The candidate must not be admitted under the supplied constraints.
    Rejected,
}

/// Explainable result from the CMIO admission simulator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionReport {
    /// Stable placement plan evaluated.
    pub plan_id: String,
    /// Admission state.
    pub status: AdmissionStatus,
    /// Human-readable reason for the state.
    pub reason: String,
    /// Checked resource amount when the estimate was finite.
    pub amount: Option<ReservationAmount>,
}

impl ResourceEstimate {
    /// Sum the checked VRAM terms.
    pub fn vram_bytes(&self) -> Result<u64, AdmissionError> {
        checked_sum([
            self.gpu_weights_bytes,
            self.gpu_kv_bytes,
            self.gpu_recurrent_bytes,
            self.gpu_scratch_bytes,
            self.gpu_expert_cache_bytes,
            self.gpu_duplicate_bytes,
            self.gpu_overhead_bytes,
            self.gpu_headroom_bytes,
        ])
    }

    /// Sum the checked RAM terms.
    pub fn ram_bytes(&self) -> Result<u64, AdmissionError> {
        checked_sum([
            self.cpu_weights_bytes,
            self.cpu_kv_bytes,
            self.cpu_recurrent_bytes,
            self.cpu_scratch_bytes,
            self.cpu_expert_cache_bytes,
            self.cpu_duplicate_bytes,
            self.cpu_overhead_bytes,
            self.cpu_headroom_bytes,
        ])
    }
}

/// Simulate admission without mutating reservations or launching a backend.
pub fn simulate_admission(
    plan: &PlacementPlan,
    estimate: &ResourceEstimate,
    snapshot: &LiveResourceSnapshot,
    artifact_lineage_id: Option<&str>,
    now_epoch_seconds: u64,
    max_snapshot_age_seconds: u64,
) -> Result<AdmissionReport, AdmissionError> {
    let amount = ReservationAmount::try_from(estimate)?;
    if artifact_lineage_id != Some(plan.workload.model_lineage_id.as_str()) {
        return Ok(AdmissionReport {
            plan_id: plan.plan_id.clone(),
            status: AdmissionStatus::Rejected,
            reason: "artifact lineage is missing or incompatible with the placement plan".into(),
            amount: Some(amount),
        });
    }
    if estimate.storage_bytes > 0 && !plan.residency.allow_storage_backing {
        return Ok(AdmissionReport {
            plan_id: plan.plan_id.clone(),
            status: AdmissionStatus::Rejected,
            reason: "candidate requires storage backing but the placement plan forbids it".into(),
            amount: Some(amount),
        });
    }
    if estimate.io_bytes_per_second > 0 && snapshot.io_bytes_per_second.is_none() {
        return Ok(AdmissionReport {
            plan_id: plan.plan_id.clone(),
            status: AdmissionStatus::Uncertain,
            reason: "I/O capacity is required but the live snapshot does not report it".into(),
            amount: Some(amount),
        });
    }
    let Some(observed) = snapshot.observed_epoch_seconds else {
        return Ok(AdmissionReport {
            plan_id: plan.plan_id.clone(),
            status: AdmissionStatus::Uncertain,
            reason: "live resource snapshot has no freshness timestamp".into(),
            amount: Some(amount),
        });
    };
    if now_epoch_seconds < observed
        || now_epoch_seconds.saturating_sub(observed) > max_snapshot_age_seconds
    {
        return Ok(AdmissionReport {
            plan_id: plan.plan_id.clone(),
            status: AdmissionStatus::Rejected,
            reason: "live resource snapshot is stale".into(),
            amount: Some(amount),
        });
    }
    let checks = [
        ("ram", amount.ram_bytes, snapshot.ram_bytes),
        ("vram", amount.vram_bytes, snapshot.vram_bytes),
        ("cpu", amount.cpu_millis, snapshot.cpu_millis),
        ("storage", amount.storage_bytes, snapshot.storage_bytes),
        (
            "io",
            amount.io_bytes_per_second,
            snapshot.io_bytes_per_second.unwrap_or(0),
        ),
    ];
    if let Some((resource, requested, available)) = checks
        .into_iter()
        .find(|(_, requested, available)| requested > available)
    {
        return Ok(AdmissionReport {
            plan_id: plan.plan_id.clone(),
            status: AdmissionStatus::Rejected,
            reason: format!(
                "insufficient {resource}: requested {requested}, available {available}"
            ),
            amount: Some(amount),
        });
    }
    Ok(AdmissionReport {
        plan_id: plan.plan_id.clone(),
        status: AdmissionStatus::Accepted,
        reason: "checked estimate fits fresh resource evidence".into(),
        amount: Some(amount),
    })
}

fn checked_sum<const N: usize>(terms: [u64; N]) -> Result<u64, AdmissionError> {
    terms.into_iter().try_fold(0_u64, |total, term| {
        total
            .checked_add(term)
            .ok_or(AdmissionError::ArithmeticOverflow)
    })
}

/// Reservation amount held atomically by the reservation manager.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservationAmount {
    /// RAM reservation.
    pub ram_bytes: u64,
    /// VRAM reservation.
    pub vram_bytes: u64,
    /// CPU reservation.
    pub cpu_millis: u64,
    /// Storage reservation.
    pub storage_bytes: u64,
    /// I/O reservation.
    pub io_bytes_per_second: u64,
}

impl TryFrom<&ResourceEstimate> for ReservationAmount {
    type Error = AdmissionError;

    fn try_from(estimate: &ResourceEstimate) -> Result<Self, Self::Error> {
        Ok(Self {
            ram_bytes: estimate.ram_bytes()?,
            vram_bytes: estimate.vram_bytes()?,
            cpu_millis: estimate.cpu_millis,
            storage_bytes: estimate.storage_bytes,
            io_bytes_per_second: estimate.io_bytes_per_second,
        })
    }
}

/// An active, expiring resource reservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    /// Unique reservation identity.
    pub reservation_id: String,
    /// Plan that produced the reservation.
    pub plan_id: String,
    /// Lease owner or request identity.
    pub owner_id: String,
    /// Reserved quantities.
    pub amount: ReservationAmount,
    /// Monotonic logical expiry supplied by the caller.
    pub expires_at: u64,
}

/// Admission failures. Unknown or overflowing estimates fail closed.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AdmissionError {
    /// Resource arithmetic overflowed.
    #[error("resource estimate overflowed checked arithmetic")]
    ArithmeticOverflow,
    /// The requested reservation exceeds currently available capacity.
    #[error("insufficient {resource}: requested {requested}, available {available}")]
    Insufficient {
        /// Resource name.
        resource: &'static str,
        /// Requested amount.
        requested: u64,
        /// Remaining amount.
        available: u64,
    },
    /// Reservation identity was not found.
    #[error("reservation {0} was not found")]
    ReservationNotFound(String),
    /// A malformed estimate cannot be admitted.
    #[error("resource estimate is not admissible: {0}")]
    InvalidEstimate(String),
    /// A live reservation already owns the requested identity.
    #[error("reservation {0} is already active")]
    ReservationConflict(String),
}

/// Thread-safe atomic reservation manager for one resource domain.
#[derive(Debug, Clone)]
pub struct ReservationManager {
    inner: Arc<Mutex<ReservationState>>,
}

/// Terminal state of a reservation owned by a runtime lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReservationStatus {
    /// The reservation is held by a live lease.
    Active,
    /// The lease stopped normally and released its reservation.
    Released,
    /// LMML revoked the lease because execution was no longer permitted.
    Revoked,
    /// The reservation expired before the lease completed.
    Expired,
}

/// A reservation-to-lease binding with explicit lifecycle ownership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseReservation {
    /// Runtime lease identity.
    pub lease_id: String,
    /// CMIO reservation identity.
    pub reservation_id: String,
    /// Placement plan identity.
    pub plan_id: String,
    /// Current lifecycle state.
    pub status: ReservationStatus,
}

/// Errors raised while binding or releasing lease-owned reservations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum LifecycleError {
    /// The reservation does not exist or no longer remains active.
    #[error("reservation {0} is not active")]
    ReservationNotActive(String),
    /// The reservation belongs to another placement plan.
    #[error("reservation {reservation_id} belongs to plan {actual_plan}, not {expected_plan}")]
    PlanMismatch {
        /// Reservation identity.
        reservation_id: String,
        /// Plan recorded by the reservation.
        actual_plan: String,
        /// Plan requested by the lease.
        expected_plan: String,
    },
    /// A lease already owns a reservation.
    #[error("lease {0} already has a reservation binding")]
    LeaseConflict(String),
    /// A reservation is already owned by another lease.
    #[error("reservation {0} already has a lease binding")]
    ReservationConflict(String),
    /// The lease has no active binding.
    #[error("lease {0} has no active reservation binding")]
    LeaseNotFound(String),
}

/// Owns reservation lifecycle transitions associated with runtime leases.
#[derive(Debug, Clone)]
pub struct ReservationLifecycle {
    manager: ReservationManager,
    bindings: Arc<Mutex<BTreeMap<String, LeaseReservation>>>,
}

#[derive(Debug, Default)]
struct ReservationState {
    capacity: ReservationAmount,
    active: BTreeMap<String, Reservation>,
}

impl ReservationManager {
    /// Create a manager with the capacity visible to this LMML node.
    pub fn new(capacity: ReservationAmount) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ReservationState {
                capacity,
                active: BTreeMap::new(),
            })),
        }
    }

    /// Atomically expire old reservations and reserve a new plan.
    pub fn reserve(
        &self,
        reservation_id: String,
        plan_id: String,
        owner_id: String,
        amount: ReservationAmount,
        now: u64,
        ttl: u64,
    ) -> Result<Reservation, AdmissionError> {
        let mut state = self
            .inner
            .lock()
            .expect("reservation manager mutex is not poisoned");
        state
            .active
            .retain(|_, reservation| reservation.expires_at > now);
        if state.active.contains_key(&reservation_id) {
            return Err(AdmissionError::ReservationConflict(reservation_id));
        }
        let used = state
            .active
            .values()
            .fold(ReservationAmount::default(), |mut used, item| {
                used.ram_bytes = used.ram_bytes.saturating_add(item.amount.ram_bytes);
                used.vram_bytes = used.vram_bytes.saturating_add(item.amount.vram_bytes);
                used.cpu_millis = used.cpu_millis.saturating_add(item.amount.cpu_millis);
                used.storage_bytes = used.storage_bytes.saturating_add(item.amount.storage_bytes);
                used.io_bytes_per_second = used
                    .io_bytes_per_second
                    .saturating_add(item.amount.io_bytes_per_second);
                used
            });
        ensure_capacity(
            "ram",
            amount.ram_bytes,
            state.capacity.ram_bytes.saturating_sub(used.ram_bytes),
        )?;
        ensure_capacity(
            "vram",
            amount.vram_bytes,
            state.capacity.vram_bytes.saturating_sub(used.vram_bytes),
        )?;
        ensure_capacity(
            "cpu",
            amount.cpu_millis,
            state.capacity.cpu_millis.saturating_sub(used.cpu_millis),
        )?;
        ensure_capacity(
            "storage",
            amount.storage_bytes,
            state
                .capacity
                .storage_bytes
                .saturating_sub(used.storage_bytes),
        )?;
        ensure_capacity(
            "io",
            amount.io_bytes_per_second,
            state
                .capacity
                .io_bytes_per_second
                .saturating_sub(used.io_bytes_per_second),
        )?;
        let reservation = Reservation {
            reservation_id: reservation_id.clone(),
            plan_id,
            owner_id,
            amount,
            expires_at: now
                .checked_add(ttl)
                .ok_or(AdmissionError::ArithmeticOverflow)?,
        };
        state.active.insert(reservation_id, reservation.clone());
        Ok(reservation)
    }

    /// Release a reservation during normal completion, cancellation, or rollback.
    pub fn release(&self, reservation_id: &str) -> Result<Reservation, AdmissionError> {
        self.inner
            .lock()
            .expect("reservation manager mutex is not poisoned")
            .active
            .remove(reservation_id)
            .ok_or_else(|| AdmissionError::ReservationNotFound(reservation_id.to_string()))
    }

    /// Return the currently active reservations after expiring old entries.
    pub fn active(&self, now: u64) -> Vec<Reservation> {
        let mut state = self
            .inner
            .lock()
            .expect("reservation manager mutex is not poisoned");
        state
            .active
            .retain(|_, reservation| reservation.expires_at > now);
        state.active.values().cloned().collect()
    }

    fn find_active(&self, reservation_id: &str, now: u64) -> Option<Reservation> {
        self.active(now)
            .into_iter()
            .find(|reservation| reservation.reservation_id == reservation_id)
    }
}

impl ReservationLifecycle {
    /// Create a lease-aware owner for an atomic reservation manager.
    pub fn new(manager: ReservationManager) -> Self {
        Self {
            manager,
            bindings: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Bind an active reservation to exactly one runtime lease.
    pub fn bind(
        &self,
        lease_id: String,
        reservation_id: String,
        plan_id: String,
        now: u64,
    ) -> Result<LeaseReservation, LifecycleError> {
        let reservation = self
            .manager
            .find_active(&reservation_id, now)
            .ok_or_else(|| LifecycleError::ReservationNotActive(reservation_id.clone()))?;
        if reservation.plan_id != plan_id {
            return Err(LifecycleError::PlanMismatch {
                reservation_id,
                actual_plan: reservation.plan_id,
                expected_plan: plan_id,
            });
        }
        let mut bindings = self
            .bindings
            .lock()
            .expect("reservation lifecycle mutex is not poisoned");
        if bindings.contains_key(&lease_id) {
            return Err(LifecycleError::LeaseConflict(lease_id));
        }
        if bindings
            .values()
            .any(|binding| binding.reservation_id == reservation_id)
        {
            return Err(LifecycleError::ReservationConflict(reservation_id));
        }
        let binding = LeaseReservation {
            lease_id: lease_id.clone(),
            reservation_id,
            plan_id,
            status: ReservationStatus::Active,
        };
        bindings.insert(lease_id, binding.clone());
        Ok(binding)
    }

    /// Release the reservation after a normal runtime stop.
    pub fn release(&self, lease_id: &str) -> Result<LeaseReservation, LifecycleError> {
        self.finish(lease_id, ReservationStatus::Released)
    }

    /// Revoke the reservation after drift, failure, or cancellation.
    pub fn revoke(&self, lease_id: &str) -> Result<LeaseReservation, LifecycleError> {
        self.finish(lease_id, ReservationStatus::Revoked)
    }

    /// Mark bindings whose reservations expired and return those lease IDs.
    pub fn reap_expired(&self, now: u64) -> Vec<String> {
        let active_ids: std::collections::BTreeSet<_> = self
            .manager
            .active(now)
            .into_iter()
            .map(|reservation| reservation.reservation_id)
            .collect();
        let mut bindings = self
            .bindings
            .lock()
            .expect("reservation lifecycle mutex is not poisoned");
        let mut expired = Vec::new();
        for binding in bindings.values_mut() {
            if binding.status == ReservationStatus::Active
                && !active_ids.contains(&binding.reservation_id)
            {
                binding.status = ReservationStatus::Expired;
                expired.push(binding.lease_id.clone());
            }
        }
        expired
    }

    /// Return a binding by lease ID without changing its lifecycle state.
    pub fn get(&self, lease_id: &str) -> Option<LeaseReservation> {
        self.bindings
            .lock()
            .expect("reservation lifecycle mutex is not poisoned")
            .get(lease_id)
            .cloned()
    }

    /// Remove an active binding without releasing its reservation.
    pub fn unbind(&self, lease_id: &str) -> Result<LeaseReservation, LifecycleError> {
        let mut bindings = self
            .bindings
            .lock()
            .expect("reservation lifecycle mutex is not poisoned");
        match bindings.get(lease_id) {
            Some(binding) if binding.status == ReservationStatus::Active => {
                Ok(bindings.remove(lease_id).expect("binding exists"))
            }
            Some(_) => Err(LifecycleError::LeaseNotFound(lease_id.to_string())),
            None => Err(LifecycleError::LeaseNotFound(lease_id.to_string())),
        }
    }

    fn finish(
        &self,
        lease_id: &str,
        status: ReservationStatus,
    ) -> Result<LeaseReservation, LifecycleError> {
        let mut bindings = self
            .bindings
            .lock()
            .expect("reservation lifecycle mutex is not poisoned");
        let binding = bindings
            .get_mut(lease_id)
            .ok_or_else(|| LifecycleError::LeaseNotFound(lease_id.to_string()))?;
        if binding.status != ReservationStatus::Active {
            return Ok(binding.clone());
        }
        self.manager
            .release(&binding.reservation_id)
            .map_err(|_| LifecycleError::ReservationNotActive(binding.reservation_id.clone()))?;
        binding.status = status;
        Ok(binding.clone())
    }
}

const RESERVATION_SCHEMA_VERSION: u32 = 1;

/// Durable event emitted when CMIO changes reservation ownership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservationReceipt {
    /// Monotonic store generation that produced this receipt.
    pub generation: u64,
    /// Deterministic receipt identity within the store.
    pub receipt_id: String,
    /// Reservation identity affected by the event.
    pub reservation_id: String,
    /// Lease identity affected by the event, when known.
    pub lease_id: Option<String>,
    /// Event kind.
    pub event: ReservationStatus,
    /// Caller-supplied event time.
    pub at_epoch_seconds: u64,
    /// Reason for release, revocation, or expiry.
    pub reason: String,
}

/// Versioned state written as one atomic reservation-store document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistentReservationState {
    /// Persistence schema version.
    pub schema_version: u32,
    /// Monotonic anti-rollback generation.
    pub generation: u64,
    /// Reservations still held by CMIO.
    pub reservations: Vec<Reservation>,
    /// Active and terminal lease bindings retained for audit.
    pub bindings: Vec<LeaseReservation>,
    /// Append-only lifecycle receipts.
    pub receipts: Vec<ReservationReceipt>,
}

/// Errors that prevent safe reservation recovery or persistence.
#[derive(Debug, Error)]
pub enum PersistenceError {
    /// The state file could not be read or atomically replaced.
    #[error("reservation store I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// The state file is malformed or violates its schema.
    #[error("reservation store is corrupt: {0}")]
    Corrupt(String),
    /// The state file is older than the caller's rollback floor.
    #[error("reservation store generation {actual} is below rollback floor {minimum}")]
    Rollback { actual: u64, minimum: u64 },
    /// An in-memory admission operation failed.
    #[error(transparent)]
    Admission(#[from] AdmissionError),
    /// A lease binding operation failed.
    #[error(transparent)]
    Lifecycle(#[from] LifecycleError),
    /// JSON encoding or decoding failed.
    #[error("reservation store JSON failed: {0}")]
    Json(#[from] serde_json::Error),
}

/// Persistent owner for reservation recovery and auditable lifecycle changes.
#[derive(Debug)]
pub struct PersistentReservationStore {
    path: PathBuf,
    manager: ReservationManager,
    lifecycle: ReservationLifecycle,
    state: PersistentReservationState,
}

impl PersistentReservationStore {
    /// Open and recover a store, expiring reservations whose lease deadline passed.
    pub fn open(
        path: impl AsRef<Path>,
        capacity: ReservationAmount,
        now_epoch_seconds: u64,
        minimum_generation: u64,
    ) -> Result<Self, PersistenceError> {
        let path = path.as_ref().to_path_buf();
        let mut state = if path.exists() {
            serde_json::from_slice::<PersistentReservationState>(&fs::read(&path)?)?
        } else {
            PersistentReservationState {
                schema_version: RESERVATION_SCHEMA_VERSION,
                generation: 0,
                reservations: Vec::new(),
                bindings: Vec::new(),
                receipts: Vec::new(),
            }
        };
        if state.schema_version != RESERVATION_SCHEMA_VERSION {
            return Err(PersistenceError::Corrupt(format!(
                "unsupported schema version {}",
                state.schema_version
            )));
        }
        if state.generation < minimum_generation {
            return Err(PersistenceError::Rollback {
                actual: state.generation,
                minimum: minimum_generation,
            });
        }
        let manager = ReservationManager::new(capacity);
        let lifecycle = ReservationLifecycle::new(manager.clone());
        let mut recovered = Vec::new();
        let mut changed = false;
        let recovery_generation = state
            .generation
            .checked_add(1)
            .ok_or(AdmissionError::ArithmeticOverflow)?;
        for reservation in state.reservations.drain(..) {
            if reservation.expires_at <= now_epoch_seconds {
                let lease_id = state
                    .bindings
                    .iter_mut()
                    .find(|binding| binding.reservation_id == reservation.reservation_id)
                    .map(|binding| {
                        binding.status = ReservationStatus::Expired;
                        binding.lease_id.clone()
                    });
                state.receipts.push(ReservationReceipt {
                    generation: recovery_generation,
                    receipt_id: format!(
                        "expiry-{}-{recovery_generation}",
                        reservation.reservation_id
                    ),
                    reservation_id: reservation.reservation_id,
                    lease_id,
                    event: ReservationStatus::Expired,
                    at_epoch_seconds: now_epoch_seconds,
                    reason: "reservation expired during recovery".into(),
                });
                changed = true;
                continue;
            }
            manager.reserve(
                reservation.reservation_id.clone(),
                reservation.plan_id.clone(),
                reservation.owner_id.clone(),
                reservation.amount.clone(),
                now_epoch_seconds,
                reservation.expires_at - now_epoch_seconds,
            )?;
            recovered.push(reservation);
        }
        state.reservations = recovered;
        for binding in state
            .bindings
            .iter()
            .filter(|binding| binding.status == ReservationStatus::Active)
        {
            lifecycle.bind(
                binding.lease_id.clone(),
                binding.reservation_id.clone(),
                binding.plan_id.clone(),
                now_epoch_seconds,
            )?;
        }
        if changed {
            state.generation = recovery_generation;
        }
        let store = Self {
            path,
            manager,
            lifecycle,
            state,
        };
        if changed {
            store.persist()?;
        }
        Ok(store)
    }

    /// Reserve capacity and persist the reservation before returning it.
    pub fn reserve(
        &mut self,
        reservation_id: String,
        plan_id: String,
        owner_id: String,
        amount: ReservationAmount,
        now: u64,
        ttl: u64,
    ) -> Result<Reservation, PersistenceError> {
        let reservation =
            self.manager
                .reserve(reservation_id, plan_id, owner_id, amount, now, ttl)?;
        self.state.reservations.push(reservation.clone());
        self.bump_and_persist()?;
        Ok(reservation)
    }

    /// Bind a persisted reservation to a lease and emit an active receipt.
    pub fn bind(
        &mut self,
        lease_id: String,
        reservation_id: String,
        plan_id: String,
        now: u64,
    ) -> Result<LeaseReservation, PersistenceError> {
        let binding = self
            .lifecycle
            .bind(lease_id, reservation_id, plan_id, now)?;
        self.state.bindings.push(binding.clone());
        self.bump_and_persist()?;
        Ok(binding)
    }

    /// Release or revoke a lease and persist an auditable receipt.
    pub fn finish(
        &mut self,
        lease_id: &str,
        status: ReservationStatus,
        now: u64,
        reason: String,
    ) -> Result<LeaseReservation, PersistenceError> {
        let binding = match status {
            ReservationStatus::Released => self.lifecycle.release(lease_id)?,
            ReservationStatus::Revoked => self.lifecycle.revoke(lease_id)?,
            ReservationStatus::Active | ReservationStatus::Expired => {
                return Err(PersistenceError::Corrupt(
                    "finish requires release or revoke".into(),
                ))
            }
        };
        if let Some(stored) = self
            .state
            .bindings
            .iter_mut()
            .find(|stored| stored.lease_id == lease_id)
        {
            stored.status = status;
        }
        self.state
            .reservations
            .retain(|reservation| reservation.reservation_id != binding.reservation_id);
        self.state.receipts.push(ReservationReceipt {
            generation: self.state.generation + 1,
            receipt_id: format!(
                "{:?}-{}-{}",
                status,
                binding.reservation_id,
                self.state.generation + 1
            ),
            reservation_id: binding.reservation_id.clone(),
            lease_id: Some(lease_id.into()),
            event: status,
            at_epoch_seconds: now,
            reason,
        });
        self.bump_and_persist()?;
        Ok(binding)
    }

    /// Return the recovered state for inspection and audit export.
    pub fn state(&self) -> &PersistentReservationState {
        &self.state
    }

    fn bump_and_persist(&mut self) -> Result<(), PersistenceError> {
        self.state.generation = self
            .state
            .generation
            .checked_add(1)
            .ok_or(AdmissionError::ArithmeticOverflow)?;
        self.persist()
    }

    fn persist(&self) -> Result<(), PersistenceError> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| PersistenceError::Corrupt("reservation path has no parent".into()))?;
        fs::create_dir_all(parent)?;
        let temporary = self.path.with_extension("json.tmp");
        let payload = serde_json::to_vec_pretty(&self.state)?;
        let mut file = fs::File::create(&temporary)?;
        use std::io::Write;
        file.write_all(&payload)?;
        file.sync_all()?;
        fs::rename(&temporary, &self.path)?;
        Ok(())
    }
}

fn ensure_capacity(
    resource: &'static str,
    requested: u64,
    available: u64,
) -> Result<(), AdmissionError> {
    if requested > available {
        return Err(AdmissionError::Insufficient {
            resource,
            requested,
            available,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn capacity() -> ReservationAmount {
        ReservationAmount {
            ram_bytes: 100,
            vram_bytes: 100,
            cpu_millis: 100,
            storage_bytes: 100,
            io_bytes_per_second: 100,
        }
    }

    #[test]
    fn resource_terms_use_checked_sums() {
        let estimate = ResourceEstimate {
            gpu_weights_bytes: u64::MAX,
            gpu_kv_bytes: 1,
            ..ResourceEstimate::default()
        };
        assert_eq!(
            estimate.vram_bytes(),
            Err(AdmissionError::ArithmeticOverflow)
        );
    }

    #[test]
    fn reservation_is_atomic_and_released() {
        let manager = ReservationManager::new(capacity());
        let first = manager
            .reserve(
                "r1".into(),
                "p1".into(),
                "o1".into(),
                ReservationAmount {
                    ram_bytes: 60,
                    ..Default::default()
                },
                10,
                30,
            )
            .expect("first reservation");
        assert_eq!(first.expires_at, 40);
        assert!(matches!(
            manager.reserve(
                "r2".into(),
                "p2".into(),
                "o2".into(),
                ReservationAmount {
                    ram_bytes: 50,
                    ..Default::default()
                },
                10,
                30
            ),
            Err(AdmissionError::Insufficient {
                resource: "ram",
                ..
            })
        ));
        manager.release("r1").expect("release");
        assert_eq!(manager.active(10), Vec::new());
    }

    #[test]
    fn overflowing_estimate_cannot_be_converted_or_reserved() {
        let estimate = ResourceEstimate {
            cpu_weights_bytes: u64::MAX,
            cpu_kv_bytes: 1,
            ..ResourceEstimate::default()
        };
        assert_eq!(
            ReservationAmount::try_from(&estimate),
            Err(AdmissionError::ArithmeticOverflow)
        );
    }

    #[test]
    fn active_reservation_id_cannot_be_overwritten() {
        let manager = ReservationManager::new(capacity());
        manager
            .reserve(
                "same".into(),
                "p1".into(),
                "o1".into(),
                Default::default(),
                1,
                10,
            )
            .expect("first reservation");
        assert_eq!(
            manager.reserve(
                "same".into(),
                "p2".into(),
                "o2".into(),
                Default::default(),
                1,
                10
            ),
            Err(AdmissionError::ReservationConflict("same".into()))
        );
        assert_eq!(manager.active(1)[0].plan_id, "p1");
    }

    #[test]
    fn lease_binding_releases_on_normal_stop_and_revokes_on_drift() {
        let manager = ReservationManager::new(capacity());
        let lifecycle = ReservationLifecycle::new(manager.clone());
        manager
            .reserve(
                "r1".into(),
                "p1".into(),
                "lease-1".into(),
                Default::default(),
                1,
                10,
            )
            .expect("reserve");
        lifecycle
            .bind("lease-1".into(), "r1".into(), "p1".into(), 1)
            .expect("bind");
        assert_eq!(
            lifecycle.release("lease-1").expect("release").status,
            ReservationStatus::Released
        );
        assert!(manager.active(1).is_empty());

        manager
            .reserve(
                "r2".into(),
                "p1".into(),
                "lease-2".into(),
                Default::default(),
                1,
                10,
            )
            .expect("reserve");
        lifecycle
            .bind("lease-2".into(), "r2".into(), "p1".into(), 1)
            .expect("bind");
        assert_eq!(
            lifecycle.revoke("lease-2").expect("revoke").status,
            ReservationStatus::Revoked
        );
        assert!(manager.active(1).is_empty());
    }

    #[test]
    fn expired_reservation_marks_bound_lease_expired() {
        let manager = ReservationManager::new(capacity());
        let lifecycle = ReservationLifecycle::new(manager);
        lifecycle
            .manager
            .reserve(
                "r1".into(),
                "p1".into(),
                "lease-1".into(),
                Default::default(),
                1,
                1,
            )
            .expect("reserve");
        lifecycle
            .bind("lease-1".into(), "r1".into(), "p1".into(), 1)
            .expect("bind");
        assert_eq!(lifecycle.reap_expired(2), vec!["lease-1"]);
        assert_eq!(
            lifecycle.get("lease-1").expect("binding").status,
            ReservationStatus::Expired
        );
    }

    #[test]
    fn binding_rejects_plan_mismatch_and_double_ownership() {
        let manager = ReservationManager::new(capacity());
        let lifecycle = ReservationLifecycle::new(manager.clone());
        manager
            .reserve(
                "r1".into(),
                "p1".into(),
                "owner".into(),
                Default::default(),
                1,
                10,
            )
            .expect("reserve");
        assert!(matches!(
            lifecycle.bind("lease-1".into(), "r1".into(), "p2".into(), 1),
            Err(LifecycleError::PlanMismatch { .. })
        ));
        lifecycle
            .bind("lease-1".into(), "r1".into(), "p1".into(), 1)
            .expect("bind");
        assert!(matches!(
            lifecycle.bind("lease-2".into(), "r1".into(), "p1".into(), 1),
            Err(LifecycleError::ReservationConflict(_))
        ));
    }

    #[test]
    fn expired_reservation_is_reclaimed() {
        let manager = ReservationManager::new(capacity());
        manager
            .reserve(
                "r1".into(),
                "p1".into(),
                "o1".into(),
                ReservationAmount {
                    ram_bytes: 100,
                    ..Default::default()
                },
                10,
                1,
            )
            .expect("reserve");
        assert!(manager
            .reserve(
                "r2".into(),
                "p2".into(),
                "o2".into(),
                ReservationAmount {
                    ram_bytes: 100,
                    ..Default::default()
                },
                12,
                1
            )
            .is_ok());
    }

    #[test]
    fn concurrent_reservations_cannot_overlap_capacity() {
        let manager = ReservationManager::new(ReservationAmount {
            ram_bytes: 100,
            ..Default::default()
        });
        let mut workers = Vec::new();
        for index in 0..4 {
            let manager = manager.clone();
            workers.push(thread::spawn(move || {
                manager
                    .reserve(
                        format!("r{index}"),
                        "p".into(),
                        format!("o{index}"),
                        ReservationAmount {
                            ram_bytes: 60,
                            ..Default::default()
                        },
                        1,
                        10,
                    )
                    .is_ok()
            }));
        }
        let successes = workers
            .into_iter()
            .filter_map(|worker| worker.join().ok())
            .filter(|success| *success)
            .count();
        assert_eq!(successes, 1);
        assert_eq!(manager.active(1).len(), 1);
    }

    #[test]
    fn placement_contract_is_backend_neutral() {
        let plan = PlacementPlan {
            plan_id: "plan-1".into(),
            workload: WorkloadRequirements {
                model_lineage_id: "model-1".into(),
                context_tokens: 8192,
                output_tokens: 256,
                concurrency: 1,
                approximate_execution: false,
            },
            budget: ResourceBudget {
                ram_bytes: 8,
                ..Default::default()
            },
            topology: ExecutionTopology::SingleHost,
            residency: ResidencyRequirements::default(),
            qualifications: Vec::new(),
            backend_placement: BackendPlacement::Colibri(BTreeMap::from([(
                "cache".into(),
                "1024".into(),
            )])),
        };
        let json = serde_json::to_string(&plan).expect("serialize plan");
        assert!(json.contains("colibri"));
        assert!(json.contains("cache"));
    }

    #[test]
    fn admission_simulator_distinguishes_acceptance_uncertainty_and_rejection() {
        let plan = PlacementPlan {
            plan_id: "plan-1".into(),
            workload: WorkloadRequirements {
                model_lineage_id: "model-1".into(),
                context_tokens: 8192,
                output_tokens: 256,
                concurrency: 1,
                approximate_execution: false,
            },
            budget: ResourceBudget::default(),
            topology: ExecutionTopology::SingleHost,
            residency: ResidencyRequirements {
                allow_storage_backing: true,
                ..Default::default()
            },
            qualifications: Vec::new(),
            backend_placement: BackendPlacement::LlamaCpp(BTreeMap::new()),
        };
        let snapshot = LiveResourceSnapshot {
            observed_at: "2026-12-02T00:00:00Z".into(),
            observed_epoch_seconds: Some(100),
            ram_bytes: 100,
            vram_bytes: 100,
            cpu_millis: 100,
            storage_bytes: 100,
            io_bytes_per_second: Some(100),
            evidence_hash: "snapshot".into(),
        };
        let estimate = ResourceEstimate {
            cpu_weights_bytes: 20,
            io_bytes_per_second: 10,
            ..Default::default()
        };
        assert_eq!(
            simulate_admission(&plan, &estimate, &snapshot, Some("model-1"), 101, 10)
                .expect("accepted")
                .status,
            AdmissionStatus::Accepted
        );
        assert_eq!(
            simulate_admission(&plan, &estimate, &snapshot, None, 101, 10)
                .expect("uncertain")
                .status,
            AdmissionStatus::Rejected
        );
        assert_eq!(
            simulate_admission(&plan, &estimate, &snapshot, Some("model-1"), 200, 10)
                .expect("stale")
                .status,
            AdmissionStatus::Rejected
        );
        let mut unknown = snapshot;
        unknown.observed_epoch_seconds = None;
        assert_eq!(
            simulate_admission(&plan, &estimate, &unknown, Some("model-1"), 101, 10)
                .expect("unknown")
                .status,
            AdmissionStatus::Uncertain
        );
    }

    fn store_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("lmml-cmio-{name}-{}", std::process::id()))
    }

    #[test]
    fn persistent_store_recovers_active_binding_and_receipts() {
        let path = store_path("recover");
        let _ = std::fs::remove_file(&path);
        let mut store = PersistentReservationStore::open(&path, capacity(), 1, 0).expect("open");
        store
            .reserve(
                "r1".into(),
                "p1".into(),
                "owner".into(),
                Default::default(),
                1,
                100,
            )
            .expect("reserve");
        store
            .bind("lease-1".into(), "r1".into(), "p1".into(), 1)
            .expect("bind");
        drop(store);
        let recovered = PersistentReservationStore::open(&path, capacity(), 2, 2).expect("recover");
        assert_eq!(recovered.state().reservations.len(), 1);
        assert_eq!(
            recovered.state().bindings[0].status,
            ReservationStatus::Active
        );
        assert_eq!(recovered.state().generation, 2);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn persistent_recovery_expires_orphans_and_records_receipt() {
        let path = store_path("expiry");
        let _ = std::fs::remove_file(&path);
        let mut store = PersistentReservationStore::open(&path, capacity(), 1, 0).expect("open");
        store
            .reserve(
                "r1".into(),
                "p1".into(),
                "owner".into(),
                Default::default(),
                1,
                1,
            )
            .expect("reserve");
        store
            .bind("lease-1".into(), "r1".into(), "p1".into(), 1)
            .expect("bind");
        drop(store);
        let recovered = PersistentReservationStore::open(&path, capacity(), 2, 2).expect("recover");
        assert!(recovered.state().reservations.is_empty());
        assert_eq!(
            recovered.state().bindings[0].status,
            ReservationStatus::Expired
        );
        assert_eq!(
            recovered.state().receipts[0].event,
            ReservationStatus::Expired
        );
        assert_eq!(
            recovered.state().receipts[0].lease_id.as_deref(),
            Some("lease-1")
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn persistent_store_rejects_corruption_and_rollback() {
        let path = store_path("reject");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, b"not-json").expect("write corruption");
        assert!(matches!(
            PersistentReservationStore::open(&path, capacity(), 1, 0),
            Err(PersistenceError::Json(_))
        ));
        let state = PersistentReservationState {
            schema_version: RESERVATION_SCHEMA_VERSION,
            generation: 3,
            reservations: Vec::new(),
            bindings: Vec::new(),
            receipts: Vec::new(),
        };
        std::fs::write(&path, serde_json::to_vec(&state).expect("state JSON"))
            .expect("write state");
        assert!(matches!(
            PersistentReservationStore::open(&path, capacity(), 1, 4),
            Err(PersistenceError::Rollback {
                actual: 3,
                minimum: 4
            })
        ));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn concurrent_recovery_reads_only_complete_atomic_state() {
        let path = store_path("concurrent");
        let _ = std::fs::remove_file(&path);
        let store = PersistentReservationStore::open(&path, capacity(), 1, 0).expect("open");
        drop(store);
        let mut workers = Vec::new();
        for _ in 0..4 {
            let path = path.clone();
            workers.push(std::thread::spawn(move || {
                PersistentReservationStore::open(path, capacity(), 2, 0).is_ok()
            }));
        }
        assert!(workers
            .into_iter()
            .all(|worker| worker.join().expect("join")));
        let _ = std::fs::remove_file(path);
    }
}
