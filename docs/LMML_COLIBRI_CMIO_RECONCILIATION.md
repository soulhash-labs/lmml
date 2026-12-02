# LMML / Colibri CMIO Reconciliation Plan

## Status

Planning and read-only discovery only. This document does not enable Colibri,
OpenSet, Kimi, remote RPC, or experimental scheduling. It does not claim that
the published Qwen3.8 benchmark has been reproduced on Orion or any other local
node.

## Objective

Make LMML the authority for model identity, resource admission, runtime leases,
placement decisions, lifecycle, and evidence while allowing specialised engines
to execute inference. CMIO is the backend-neutral planning component inside
LMML. It must not become a second gateway, scheduler, policy authority, or
inference engine.

The execution boundary remains:

```text
LMML / CMIO
  model identity -> capability matching -> memory admission
  -> placement candidates -> qualified benchmark ranking -> lease

llama.cpp / Colibri / OpenSet / future engines
  model execution, kernels, cache implementation, and backend metrics

AgentQ / CROWN11
  workload intent, semantic coordination, and governance
```

## Existing Evidence

### Implemented or present

- LMML has backend-neutral runtime capability types in `crates/lmml-api`.
- LMML has model and artifact lineage in `lmml-substrate`.
- Runtime leases and gateway approval paths bind execution to model/artifact
  identity.
- llama.cpp and Prism remain separate llama-specific runtime paths.
- Live CUDA/ROCm capability probing and Prism binary/library attestation exist.
- LAN node and router capability contracts preserve legacy nodes.
- OpenSet has an inspection-only source audit and a supervised sidecar
  foundation. It is not qualified or routable.
- `docs/LMML_Unified_Engineering_Blueprint.md` defines runtime classes,
  orthogonal execution properties, and a future Colibri adapter boundary.
- `docs/lmml-fleet-profiles.md` defines proposed deep-context, fanout, and
  headless worker profiles with validation labels.
- `docs/lmml-waste-plan.md` defines a separate out-of-core/WASTE integration
  direction with memory-floor and expert-cache planning concepts.

### Partial or planned

- No CMIO planner currently searches placement configurations.
- No node performance registry binds benchmark evidence to hardware, model,
  runtime build, and workload profile.
- No Colibri adapter or native Colibri process lifecycle exists in LMML.
- No generic placement receipt represents a selected CPU/GPU/RAM/NVMe plan.
- Existing llama.cpp profile settings are not yet normalized into a capability-
  driven optimizer input.
- The runtime capability list is descriptive for the inspection-only slice;
  future advertisements must be derived from verified runtime state and signed
  qualification evidence.

### Missing

- Read-only Colibri source/release audit and pinned compatibility record.
- Exact llama.cpp flag availability matrix for the pinned LMML build.
- Memory admission simulator for model weights, KV cache, recurrent state,
  scratch, staging buffers, and concurrency.
- Reproducible Orion benchmark receipt.
- Correctness gates that distinguish numerical/task equivalence from throughput.

## Architectural Decisions

1. **LMML remains authoritative.** Engines cannot issue leases, advertise
   production capability, mutate model identity, or bypass the gateway.
2. **CMIO is backend-neutral.** Do not add Colibri or OpenSet to
   `LlamaRuntimeFlavor`, `ServerConfig`, or llama.cpp argv construction.
3. **Execution and planning stay separate.** CMIO produces a candidate plan;
   the selected adapter resolves backend-specific arguments and verifies them.
4. **Evidence is mandatory.** A configuration is routable only when its model,
   runtime binary/source, hardware, and benchmark receipt match the request.
5. **Experimental remains explicit.** New engines, RPC, remote execution,
   automatic expert placement, and large checkpoint downloads remain disabled
   until qualification passes.
6. **No hidden CROWN policy.** CMIO may enforce technical resource and safety
   gates, but it must not duplicate CROWN11 governance or semantic logic.

## Runtime Capability Contract

Extend the existing backend-neutral contract only when a real consumer needs
the field. The target shape is:

```rust
struct RuntimeCapabilityProfile {
    schema_version: u32,
    backend: RuntimeBackendId,
    protocol: RuntimeProtocol,
    execution_topology: ExecutionTopology,
    cpu: CpuCapabilityProfile,
    memory: MemoryCapabilityProfile,
    storage: StorageCapabilityProfile,
    accelerator: Vec<AcceleratorCapability>,
    models: Vec<RuntimeModelCompatibility>,
    placement: PlacementCapability,
    qualification: RuntimeQualification,
    qualification_receipt: Option<String>,
}
```

The contract should capture, where available:

- CPU model, ISA, physical/logical cores, NUMA topology, and microcode.
- Total and available RAM, memory pressure, and model-specific minimums.
- GPU/accelerator memory, backend, architecture, and live availability.
- NVMe/storage throughput and space for streamed or prepared artifacts.
- Supported context, batch, KV-cache, flash-attention, MoE, RPC, and NUMA
  options for the exact runtime build.
- Whether the runtime supports CPU MoE placement, GPU expert cache, tensor
  overrides, automatic fitting, speculative decoding, streaming, and context
  resume.
- Qualification state and receipt identity.

Unknown capability must remain unknown. It must not be treated as supported
because an upstream README or command-line help page mentions a flag.

## CMIO Planning Model

Represent a candidate execution configuration as a typed plan rather than an
unvalidated argument list:

```text
theta = (gpu_layers, cpu_moe_layers, tensor_overrides,
         kv_k, kv_v, context, batch, ubatch, cpu_threads,
         numa_policy, expert_cache, rpc, concurrency)
```

CMIO may rank only candidates in the admissible set:

```text
A = memory-safe
  ∩ model-compatible
  ∩ backend-qualified
  ∩ operator-permitted
  ∩ artifact-approved
```

The initial objective is a reported multi-metric score, not a black-box claim
of optimality:

- time to first token;
- prefill throughput;
- decode throughput and p95 latency;
- peak VRAM and RAM;
- energy per token when measurable;
- concurrent request throughput;
- task-quality and numerical correctness gates.

The planner must preserve the full candidate set, constraints, measurements,
and selected result in a deterministic planning receipt. A failed or stale
receipt cannot drive routing.

## llama.cpp Capability Qualification

Controlled qualification now has a signed authorization boundary in
`lmml-substrate`. An authorization names one exact artifact, its canonical
manifest and tokenizer hashes, the attested runtime executable hash, backend
revision, reviewer, trust-root key, and the four required evidence classes:
configuration, correctness, memory, and performance. The authorization is
evidence-run permission only; it does not mark a runtime production-qualified,
enable CMIO scheduling, or enable Colibri.

The validator rejects lineage, artifact, canonical-manifest, tokenizer, and
derived-source mismatches. Signature verification requires the configured
operator trust root. No authorization has been issued for a real model in the
current environment.

For the pinned LMML llama.cpp build, inspect and test support for:

| Capability | Candidate flags | Qualification requirement |
|---|---|---|
| CPU expert placement | `--n-cpu-moe` | Help output plus model-load evidence |
| GPU expert cache | `--moe-cache-mib`, `--moe-cache-cpu-share` | Exact build/backend test |
| Tensor placement | `--override-tensor` | Parse and verify resolved placement |
| Memory fitting | `--fit`, `--fit-target` | Load test with measured headroom |
| NUMA | `--numa` | Linux topology and placement receipt |
| Remote execution | `--rpc` | Explicitly disabled until security and failure tests pass |
| KV cache | `--cache-type-k`, `--cache-type-v` | Model/context correctness and memory test |
| Flash Attention | `--flash-attn` | Backend support plus quality/performance test |

The adapter must reject unsupported flags instead of silently dropping or
substituting them. Existing llama.cpp behavior and mmap defaults remain
unchanged unless a verified profile selects an explicit alternative.

## Colibri Workstream

Colibri is a specialist backend candidate for managed residency, expert
streaming, and out-of-core execution. It is not assumed compatible from its
name or public description.

### Read-only discovery first

1. Pin the repository commit or release.
2. Inspect license, dependencies, build scripts, model preparation, network
   behavior, cache paths, launcher options, API, and update mechanisms.
3. Record source and release hashes without downloading a large checkpoint.
4. Identify model formats, supported architectures, CPU/GPU backends, and
   whether the runtime mutates or derives model artifacts.
5. Classify each capability as `IMPLEMENTED`, `VERIFIED`, `PARTIAL`, `PLANNED`,
   `MISSING`, or `UNSUPPORTED`.
6. Write a separate audit receipt before any adapter code.

The first Colibri vertical slice is a controlled sidecar smoke test with a
synthetic or operator-provided small artifact. It must verify lifecycle,
loopback binding, health, shutdown, logs, model identity, and gateway isolation.
It must not enter scheduler selection.

## Orion Qualification Experiment

Target hardware: Orion RTX 5060 Ti 16 GB, subject to live detection and
operator confirmation. Candidate model: Empero Qwen3.8-35B-A3B Distill
Q4_K_M GGUF. The model repository and file revision must be pinned before
download. No large checkpoint is downloaded by this plan.

Initial experimental profile, subject to flag qualification:

```text
gpu_layers = all
cpu_moe_layers = 26
context = 8192
kv_k = q8_0
kv_v = q8_0
flash_attention = on
parallel = 1
host = 127.0.0.1
```

The first run establishes a baseline. It does not claim that 262K context or
50 tokens/sec is achievable. CMIO should later sweep only after the baseline
loads and passes correctness:

| Dimension | Candidates |
|---|---|
| CPU MoE placement | 8, 16, 24, 26, 32 layers, where supported |
| Context | 8K, 32K, 64K, 128K, 262K |
| Expert cache | disabled, 512 MiB, 1 GiB, 2 GiB |
| KV precision | F16, Q8_0, Q4_0, where supported |
| Concurrency | 1, 2, 4 |
| Flash Attention | on and supported baseline |
| NUMA/RPC | only on hardware where the capability is verified |
| Fit target | bounded headroom values, not zero-reserve loading |

Each run records model hash, tokenizer/template identity, llama.cpp commit,
binary/library hashes, hardware probe, command, resolved server properties,
context/concurrency, peak memory, prefill, decode, errors, and correctness
results. Third-party numbers remain external reference data.

## Memory Admission Simulator

Before launching a large sweep, implement a conservative estimator using
inspected model metadata and runtime properties:

```text
required_vram = resident_gpu_weights
              + gpu_kv_cache(context, slots, kv_types)
              + recurrent_state
              + scratch_and_staging
              + runtime_reserve

required_ram  = cpu_weights
              + host_kv_and_recurrent_state
              + expert_cache
              + process_and_runtime_overhead
```

The estimator must label estimates as estimates. It must reject or require
operator confirmation when discrete tensor placement, duplicated buffers,
backend staging, or unknown architecture details make the result uncertain.
It should consume existing model metadata and, where relevant, WASTE-style
`info`/`plan` facts rather than duplicating engine-specific parsing.

## Performance Registry

Add a content-addressed performance record only after a benchmark completes:

```text
hardware_fingerprint
model_artifact_hash
runtime_backend_and_version
runtime_binary_hashes
configuration_hash
workload_profile
measurement_series
correctness_receipt
created_at
```

A record expires or becomes ineligible when the hardware, model, runtime
binary, driver, or configuration changes. The scheduler may use only records
whose qualification and freshness policy pass.

## Correctness and Security Gates

- Verify model, tokenizer/template, runtime, and accelerator identities before
  launch.
- Keep original model artifacts immutable; derived prepared artifacts get new
  lineage records.
- Use loopback or a verified private transport; no direct engine client access.
- Keep secrets out of commands, logs, benchmark receipts, and sidecar
  environments.
- Revoke leases on process exit, failed health checks, artifact drift, or
  resource-policy violation.
- Compare greedy outputs/logits under fixed settings for reproducibility tests.
- Use task-level equivalence and configured tolerances for kernels or
  speculative decoding that can produce valid output variance.
- Keep performance results separate from correctness admission.
- Do not enable automatic scheduling for an experimental backend without a
  signed qualification receipt.

## Review Amendments

This section records the mandatory reconciliation review. It authorizes Phase 0
discovery and documentation only. Shared runtime contracts, model downloads,
engine launches, scheduler changes, and production activation remain blocked.

### AM-01: Atomic resource reservations

Admission and reservation are separate operations. A successful estimate does
not grant a workload the right to launch.

```text
discover -> plan -> qualify -> atomically reserve -> issue lease -> launch
  -> verify actual allocation -> monitor -> release
```

The reservation service must provide:

- a unique reservation ID and owner/lease ID;
- RAM, VRAM, CPU, storage, and enforceable I/O reservations in explicit units;
- an expiry and renewal policy;
- atomic conflict detection across concurrent requests;
- rollback when lease issuance or launch fails;
- cleanup on process exit, cancellation, revocation, and node loss;
- an auditable reservation receipt bound to the placement plan and artifact.

Concurrent admission tests must prove that two requests cannot reserve the
same capacity. Reservation state must not be inferred from a stale capability
advertisement or a prior benchmark.

### AM-02: Complete memory and storage accounting

The simulator must account for both device classes without double-counting
shared or reclaimable allocations:

```text
M_vram = W_g + K_g + R_g + S_g + E_g + D_g + O_g + H_g
M_ram  = W_c + K_c + R_c + S_c + E_c + D_c + O_c + H_c

S_disk = S_model + S_derived + S_cache + S_temp + S_reserve
```

Where `W` is resident weights, `K` attention KV, `R` recurrent state, `S`
scratch/staging, `E` expert cache, `D` duplicated tensors and transfer
buffers, `O` runtime/process overhead, and `H` safety headroom. Disk terms
cover source models, derived artifacts, caches, temporary preparation space,
and an operator-defined reserve.

The implementation must use checked arithmetic and explicit byte units. Each
term must declare ownership, whether it is committed or reclaimable, and
whether it is shared between concurrent requests. Unknown terms produce an
uncertain admission result. Operator approval may authorize isolated
qualification, but it cannot convert an unknown estimate into an automatically
schedulable configuration.

### AM-03: Separate runtime knowledge contracts

Do not use one mutable capability object for all forms of runtime knowledge:

| Contract | Contents | Change trigger |
|---|---|---|
| `HardwareFingerprint` | CPU/GPU identity, ISA, topology, drivers, RAM size | Hardware or configuration change |
| `LiveResourceSnapshot` | Free RAM/VRAM, active workloads, reservations, pressure | Runtime observation |
| `RuntimeQualification` | Verified backend/model features and scope | Qualification event or revocation |
| `PerformanceReceipt` | Measured workload and configuration results | Benchmark event |

Qualification may remain valid while a machine is temporarily full. A live
resource snapshot may reject a request without invalidating the hardware or
backend qualification. Each contract needs schema version, freshness, signer
where applicable, and explicit invalidation rules.

### AM-04: Backend-neutral placement intent

CMIO must reason about intent and budgets, not llama.cpp command-line flags:

```text
PlacementPlan
  model_identity
  workload_requirements
  resource_budget
  execution_topology
  residency_requirements
  context_requirements
  qualification_references
  backend_placement
    LlamaCppPlacement
    ColibriPlacement
    OpenSetPlacement
    KimiPlacement
```

The adapter owns backend-specific argument resolution and effective-placement
verification. Unsupported options are rejected, never silently substituted.
The generic contract must not require `gpu_layers`, `n_cpu_moe`, or any other
llama.cpp-specific field.

### AM-05: Preserve the Kimi-K3 campaign

The repository search found no checked-in `LMML-K3-001` implementation or
dedicated Kimi runtime module. Kimi work therefore remains an external campaign
requirement, not silently completed work. Before implementation, Agent 1 must
locate its source repository, commits, fixtures, and prior receipts.

The reconciliation classification is:

| Kimi slice | Current disposition |
|---|---|
| Strict checkpoint and shard validation | Retain; reuse `lmml-substrate` lineage gates |
| Missing-expert rejection | Retain; implement in the Kimi/WASTE adapter, not CMIO |
| Numerical reference fixtures | Retain; required before qualification |
| Isolated native execution | Retain; use the supervised sidecar boundary where applicable |
| Storage-backed MoE residency | Reuse through WASTE/Colibri-compatible placement intent |
| Kimi native worker | Deferred until source audit and artifact availability |
| Duplicate expert manager in LMML | Superseded; LMML plans and leases, backend executes |

No Kimi checkpoint is downloaded by this plan. Missing-expert, corruption,
lineage, numerical, and fail-closed requirements remain acceptance gates.

### AM-06: Bounded performance qualification

The benchmark registry must add prompt fixture hash, actual occupied context,
output token count, warm/cold state, repetition count, median, p95,
measurement methodology, quality-policy version, qualification scope, and
effective placement. Configured context is not occupied context.

CMIO must not execute the full Cartesian matrix. The campaign uses a fixed
budget and deterministic stages:

1. Run one cold and one warm baseline.
2. Eliminate candidates that fail memory, correctness, or capability gates.
3. Vary one major dimension at a time.
4. Retain the best bounded set by the declared objective.
5. Refine only retained candidates and repeat correctness checks.

The receipt records the search budget, eliminated candidates, ranking policy,
and confidence. Experimental, verified, and production-qualified states remain
distinct.

### AM-07: Security and qualification authority

Loopback binding alone is insufficient. A qualified adapter must enforce:

- least-privilege supervised workers and private authenticated transport;
- restricted model, artifact, and cache filesystem access;
- deny-by-default outbound network policy;
- principal-scoped session and prompt-cache isolation;
- output suppression at the gateway after lease revocation;
- cancellation and bounded termination for stalled workers;
- OS-level resource limits where the platform supports them;
- qualification signatures issued only by the existing authorized trust root;
- receipt verification for signer, scope, identity, freshness, and revocation.

No backend, worker, or benchmark process may grant itself qualification or
promote an experimental receipt into production scope.

### AM-08: CMIO performance intelligence

CMIO may accumulate empirical evidence and propose future candidates:

```text
hardware -> qualification -> bounded benchmark -> correctness
  -> evidence -> ranking -> lease -> observed performance -> proposal
```

Observed performance may update a proposal or trigger a new bounded benchmark.
It must not alter model identity, bypass admission, change operator permissions,
or promote an unqualified configuration. A future estimate may use:

```text
T_hat = queue_time + load_time
      + input_tokens / measured_prefill_rate
      + output_tokens / measured_decode_rate
```

Only measurements with matching hardware, model, runtime, context, and
effective placement scope may contribute to that estimate.

## Phase 0 Exit Deliverables

Phase 0 is complete only when the following read-only evidence exists:

1. A pinned Colibri source audit and compatibility record.
2. A static llama.cpp capability matrix for the exact LMML build, with each
   flag marked available, unavailable, or unverified.
3. A file-backed overlap assessment for WASTE, OpenSet, Kimi, Colibri, and the
   existing runtime contracts.
4. A proposed shared contract specification for placement, reservations,
   snapshots, qualification, and performance receipts.
5. A two-agent file-ownership matrix and common baseline commit.
6. A deterministic acceptance-test matrix, including concurrent reservations
   and fail-closed Kimi artifact handling.
7. Reservation, invalidation, freshness, signing, and rollback policies.
8. A list of blockers and unresolved source-level questions.

## Two-Agent Ownership

Before implementation, both agents must record the same baseline commit and use
separate worktrees. Neither agent may unilaterally modify shared authority
contracts.

| Agent | Owns | Does not own |
|---|---|---|
| Agent 1 | Colibri/Kimi/native runtime discovery, llama.cpp capability evidence, benchmark methodology, execution correctness | CMIO authority contracts, reservations, scheduler activation |
| Agent 2 | CMIO placement intent, admission/reservations, performance registry, LMML integration | Engine kernels, native runtime semantics, backend self-qualification |

Shared interfaces require joint review: `lmml-api` runtime capabilities,
artifact/lease bindings, qualification receipts, and gateway enforcement.

## Acceptance Gates

| Gate | Deliverable | Status |
|---|---|---|
| G0 | Reconciliation plan | Pass |
| G1 | Amendments incorporated | Pass after this revision |
| G2 | File-backed repository discovery | Pending |
| G3 | Contracts and ownership frozen | Pending |
| G4 | Memory admission and atomic reservation tests | Not run |
| G5 | llama.cpp capability qualification | Not run |
| G6 | Colibri isolated sidecar qualification | Not run |
| G7 | Orion baseline benchmark | Not run |
| G8 | Performance registry qualification | Not run |
| G9 | AgentQ compatibility verification | Not run |
| G10 | Controlled scheduler selection | Blocked |
| G11 | Production activation | Disabled |

## Revised Two-Agent Campaign

### Agent 1: engine qualification

1. Perform read-only Colibri source audit.
2. Build a small controlled Colibri sidecar only after the audit.
3. Qualify llama.cpp hybrid MoE flags on the pinned build.
4. Reproduce the Orion baseline only after hardware/model approval.
5. Measure prefill, decode, memory, and correctness separately.
6. Compare Colibri, llama.cpp, WASTE, OpenSet, and Prism only where model
   compatibility and evidence permit.

### Agent 2: LMML / CMIO

1. Reconcile existing blueprint, fleet profiles, WASTE plan, API contracts, and
   runtime adapters.
2. Define typed placement plans, admission reports, and planning receipts.
3. Extend live hardware capability discovery only for fields required by a
   real planner.
4. Implement the conservative memory admission simulator.
5. Add a content-addressed performance registry.
6. Expose approved workload profiles through existing runtime lease contracts.
7. Keep scheduler selection disabled until signed qualification evidence exists.

## Incremental Implementation Sequence

### Phase 0: discovery and freeze

- Create the Colibri audit receipt.
- Confirm current llama.cpp flag availability from the pinned build.
- Inventory overlap with the unified blueprint, WASTE plan, OpenSet sidecar,
  and current runtime contracts.
- No model download, engine launch, scheduler change, or production contract
  mutation.

### Phase 1: contracts

- Add placement-plan and admission-report types behind the existing backend-
  neutral runtime boundary.
- Add serialization fixtures and legacy-default tests.
- Define receipt hashes and invalidation rules.

### Phase 2: simulation

- Implement model metadata-to-memory estimates.
- Add explicit unknown/uncertain outcomes.
- Test context, KV, concurrency, MoE, and reserve calculations.

### Phase 3: llama.cpp qualification

- Add an adapter-owned capability probe for the exact binary.
- Run controlled local smoke tests without changing default profiles.
- Persist benchmark and correctness receipts.

### Phase 4: Colibri sidecar

- Use the generic supervised sidecar boundary.
- Verify effective binding, model identity, health, cancellation, and cleanup.
- Keep qualification `inspection_only` until all gates pass.

### Phase 5: Orion experiment

- Obtain operator approval for the pinned model artifact.
- Run the 8K baseline first.
- Sweep only within measured memory limits.
- Publish a proposed profile, never a validated profile, until evidence is
  complete.

### Phase 6: controlled scheduling

- Allow CMIO to select among qualified profiles only.
- Issue a normal LMML lease containing the exact placement and artifact hashes.
- Revoke on drift or process failure.
- Keep Colibri, OpenSet, RPC, and distributed expert scheduling opt-in.

## Definition of Done

This plan is complete only when:

- Existing CMIO-related work has been inventoried with file-backed evidence.
- Colibri has a pinned audit and compatibility record.
- llama.cpp capabilities are verified against the exact LMML build.
- A deterministic admission simulator rejects unsafe configurations.
- Orion has a reproducible baseline receipt, including correctness and memory.
- Performance records bind hardware, model, runtime, and configuration hashes.
- Placement plans and leases are artifact-bound and revocable.
- Experimental engines remain disabled unless explicitly qualified.
- No CROWN11 policy semantics or inference kernels were duplicated in LMML.

## Execution Status: 2026-12-02

The following safe implementation slice is now present:

- `crates/lmml-cmio` defines backend-neutral placement intent, separated
  hardware/live-resource evidence, resource estimates, and atomic reservations.
- Resource accounting covers weights, KV cache, recurrent state, scratch and
  staging, expert cache, duplicated/transfer buffers, runtime overhead,
  headroom, storage, CPU share, and I/O budget.
- Reservation lifecycle ownership covers lease binding, plan matching, single
  ownership, normal release, revocation, and expiry detection.
- The admission simulator returns explicit `Accepted`, `Uncertain`, and
  `Rejected` results for lineage mismatch, missing freshness/I/O evidence,
  stale snapshots, insufficient resources, and checked arithmetic failures.
- Reservation tests cover checked overflow, duplicate identities, expiry,
  release, revocation, concurrent admission, lifecycle binding, and
  backend-neutral serialization.
- `docs/colibri-audit-e479104.md` records the pinned Colibri source audit at
  `e479104ae01bdc40ce81e675299b1d230891b321`.

The following gates remain deliberately disabled because they require approved
artifacts or live execution evidence:

- llama.cpp capability qualification against the exact deployment binary;
- Colibri sidecar build, API conformance, and effective-socket verification;
- Kimi and Orion model execution;
- performance receipts, baseline correctness fixtures, and measured memory;
- scheduler selection, production leases, and automatic CMIO optimization.

Runtime lease requests now carry optional CMIO placement-plan and reservation
identifiers, and issued leases preserve those bindings. The binding is
backward-compatible for legacy requests, but partial bindings fail closed.
Persistent reservation creation/release around the detached runtime process
still requires the next lifecycle integration slice.

No model was downloaded, no inference engine was launched, and no experimental
backend was enabled during this slice. The CMIO crate is a planning/admission
boundary, not a scheduler or inference implementation.

## Explicit Non-Claims

- The published 50 tokens/sec and 550 tokens/sec figures are not local results.
- A configured 262K context is not evidence that a full 262K request fits or is
  fast.
- `--n-cpu-moe`, expert caches, `--fit`, NUMA, RPC, and tensor overrides are
  not supported by LMML until the pinned binary proves them.
- Colibri is not currently integrated or qualified by this document.
- CMIO is a plan and contract boundary here, not an existing optimizer.
