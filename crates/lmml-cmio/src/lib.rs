//! Backend-neutral resource planning for LMML.
//!
//! CMIO describes placement intent, estimates resource requirements with
//! checked arithmetic, and atomically reserves capacity. Backend adapters own
//! command-line translation and effective-placement verification.

use std::collections::BTreeMap;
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
}
