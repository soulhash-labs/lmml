# OpenSet-LLM Integration Plan

## Status

Planning only. No OpenSet runtime code, model preparation, scheduler selection,
or production enablement is included in this plan.

OpenSet-LLM is a candidate CPU inference backend for the Bonsai-2/Qwen3.8
model family. Its published performance figures are external evidence, not LMML
qualification results. LMML must reproduce them on target hardware before
OpenSet can receive production traffic.

Primary source: <https://github.com/opensetlabs/openset-llm>

## Architectural Boundary

LMML remains the authority for model identity, artifact lineage, process
lifecycle, gateway access, leases, revocation, routing, and qualification.
OpenSet remains an isolated inference process.

`LlamaRuntimeFlavor` remains limited to llama.cpp-compatible build flavors:

```rust
enum LlamaRuntimeFlavor {
    Upstream,
    Prism,
}
```

OpenSet must not be added to `LlamaRuntimeFlavor`, `ServerConfig`, or the
llama.cpp argument builder. Add a backend-neutral runtime identity and
capability contract in `lmml-api` or a shared runtime crate:

```rust
enum RuntimeBackendId {
    LlamaCpp,
    Prism,
    OpenSet,
}

struct RuntimeCapabilityProfile {
    backend: RuntimeBackendId,
    protocol: ProtocolProfile,
    cpu: CpuCapabilityProfile,
    memory: MemoryCapabilityProfile,
    models: Vec<ModelCompatibility>,
    qualification: QualificationState,
}
```

Existing node clients must continue to work when the new capability fields are
absent. Serialization must provide backward-compatible defaults.

## Phase 0: Pin and Audit

Before changing LMML runtime code:

1. Pin an OpenSet release and source commit.
2. Mirror the source into a managed external source directory.
3. Audit the license, NOTICE files, dependencies, patches, installer, update
   behavior, network access, model preparation scripts, cache paths, and
   launcher arguments.
4. Record hashes for the source, release artifact, dependencies, preparation
   scripts, model inputs, and model outputs.
5. Reject the upstream `curl | bash` installer for managed deployment.

The audit must establish whether OpenSet's preparation step is reproducible,
reversible, network-dependent, or destructive. The original model file must
remain untouched.

## Phase 1: Model and Artifact Lineage

OpenSet model preparation creates derived artifacts. It must not mutate or
replace the original Bonsai GGUF.

Required lineage:

```text
Original Bonsai GGUF
  -> OpenSet-prepared GGUF
  -> OpenSet deployment artifact
  -> optional separate MTP/draft artifact
```

The preparation manifest must record:

- Original model hash and model identity
- Every preparation input hash
- Every preparation output hash
- OpenSet source and release commit
- Preparation script hash
- Toolchain and dependency versions
- Draft/MTP artifact hash, if separate
- Exact preparation command
- Exact runtime command
- Managed model directory
- Whether preparation is reproducible
- Whether preparation is reversible
- Effective tensor types and GGUF metadata

LMML must distinguish the original GGUF, the prepared GGUF, and any draft
artifact as separate `ArtifactIdentity` records. A prepared file cannot become
the canonical model identity.

Compatibility must be based on inspected GGUF metadata and an explicit,
reviewed OpenSet compatibility record. Filename matching is insufficient.
`PTQ1_0`, `PQ2_0`, and `Q2_0` must not be treated as interchangeable without
backend evidence.

## Phase 2: Generic Supervised Sidecar Boundary

`lmml-server::ServerManager` is llama.cpp-specific and must remain so. It
currently constructs llama.cpp argv and assumes llama-server readiness and
model semantics. OpenSet requires a separate supervised process boundary.

The generic boundary should own lifecycle mechanics while the backend adapter
owns command semantics:

```text
SupervisedRuntime
  start()
  wait_ready()
  health()
  model_identity()
  capabilities()
  metrics()
  stop()
```

The OpenSet adapter owns:

- Launcher and argv construction
- Environment and working directory
- Model-preparation selection
- Readiness endpoint
- Model identity verification
- OpenSet-specific metrics
- Speculation and resume settings
- Graceful shutdown

Use Tokio subprocesses with streamed stdout and stderr. The adapter must await
child termination after shutdown.

## Phase 3: OpenSet Adapter

The first implementation target is a sidecar smoke test, not scheduler
integration.

The adapter must:

- Bind only to a random loopback port, or a Unix socket if supported.
- Use a private credential when the engine supports authentication.
- Use a private working and cache directory.
- Enforce explicit RAM, context, thread, and concurrency limits.
- Verify the child's effective socket after startup.
- Reject launcher options that bind to LAN or wildcard addresses.
- Expose the sidecar only through LMML's gateway and lease path.
- Report exact source, engine, model, and artifact identities.
- Stop and clean up the sidecar on failure or cancellation.

A configured loopback address is not sufficient. LMML must verify the effective
listener after the process starts.

## Phase 4: API Conformance

OpenAI compatibility must be demonstrated, not inferred from an endpoint name.
Add conformance tests against a controlled OpenSet process for:

- `/v1/models`
- Non-streaming chat completions
- Streaming chat completions
- Correct SSE framing and termination
- Usage fields and token counts
- Authentication failures
- Malformed requests and structured errors
- Model identifiers
- Tool calls and tool results
- Context-limit failures
- Request cancellation
- Stalled-stream cancellation
- Concurrent requests

The adapter must normalize only documented differences. It must not silently
rewrite unsupported features into a successful-looking response.

## Phase 5: Cache and Session Isolation

OpenSet resume state is prompt-derived state and must be treated as sensitive.

Required controls:

- Cache root per LMML principal and session
- Restrictive filesystem permissions
- Content-addressed cache records
- Explicit retention and deletion policy
- No cross-user cache reuse by default
- Cache disabled in the first qualification build
- Resume enabled only after isolation tests pass
- Lease revocation invalidates future cache access
- Session deletion removes or quarantines associated state

Tests must prove that one principal cannot read, resume, or influence another
principal's context.

## Phase 6: CPU and Memory Qualification

The first target is one Lenovo M920s node. Capture:

- CPU model and microcode
- AVX2, AVX-VNNI, and AVX-512 features
- Physical and logical cores
- RAM and available RAM
- NUMA topology
- Kernel and libc versions
- Storage location and throughput
- Thermal and power data where available

OpenSet documents AVX2 support and reports stronger results on Ice Lake-class
systems. Ninth-generation Intel Core performance is unknown until measured on
the actual node.

Qualification must separate correctness from performance.

Correctness gates:

- Fixed greedy settings produce the expected reference output.
- Sampling tests use configured tolerances rather than token identity.
- Functional tests cover tool calls, errors, streaming, cancellation, and
  context limits.
- Model identity and artifact hashes match the approved manifest.
- RAM limits and cache isolation hold under load.

Performance reports:

- Model load time
- Time to first token
- Prompt processing tokens/sec
- Decode tokens/sec
- Peak RSS and available RAM
- Single-request latency
- Two- and four-request throughput
- Speculation enabled and disabled
- Resume enabled and disabled
- Energy per token where available

Every result must record the exact node, commit, artifact, settings, and test
revision. OpenSet developer benchmarks remain external references until this
report exists.

## Phase 7: Gateway and Lease Integration

After sidecar and conformance tests pass, connect OpenSet to the existing LMML
gateway and lease mechanisms.

The gateway must bind approval to:

- OpenSet source and engine hash
- Prepared model artifact hash
- Model lineage
- Runtime configuration
- CPU capability profile
- Qualification receipt
- Cache and session policy

The backend remains inaccessible to direct LAN clients. Revocation must stop
new requests and cancel active streams according to the existing gateway
contract.

## Phase 8: Capability Advertisement and Scheduling

Add a versioned `RuntimeCapabilityProfile` to node advertisements. Preserve
existing `BackendKind` and old clients.

OpenSet selection requires all of:

1. Compatible model artifact.
2. Qualified CPU instruction path.
3. Sufficient available RAM.
4. Context and concurrency within the qualification envelope.
5. Valid qualification receipt.
6. Valid approval and runtime lease.
7. Operator policy permitting OpenSet.

Suggested policy:

```text
Bonsai artifact + qualified CPU + sufficient RAM -> OpenSet
PQ2/PTQ1 requiring Prism kernels -> Prism
Standard GGUF -> llama.cpp
Unknown format -> reject or require explicit operator override
```

The scheduler must not select OpenSet from a filename, model family label, or
OpenAI protocol support alone.

## Repository Placement

Use existing workspace boundaries:

```text
crates/lmml-api/          backend-neutral contracts
crates/lmml-state/        persisted qualification and profile state
crates/lmml-models/       model compatibility and artifact rules
crates/lmml-server/       existing llama.cpp lifecycle only
crates/lmml-node/         capability advertisement and sidecar proxying
crates/lmml-router/       backend-aware discovery and routing
crates/lmml-tui/          operator selection and status
docs/                     audit, qualification, and deployment evidence
```

Do not create a parallel backend tree until real module boundaries require it.

## Definition of Done

OpenSet remains `inspection_only` and disabled until:

- Source and release artifacts are pinned and audited.
- Model preparation is immutable and reproducible, or explicitly marked
  non-reproducible and rejected for production.
- Original and prepared artifacts have separate identities and hashes.
- Sidecar binding is verified after startup.
- API, SSE, cancellation, and error conformance passes.
- Cache and session isolation passes.
- CPU, RAM, context, and concurrency qualification passes on a Lenovo M920s.
- A signed qualification receipt exists.
- Gateway and lease enforcement passes.
- llama.cpp fallback remains operational.
- Scheduler selection is disabled unless the compatibility and qualification
  records are valid.

The first accepted deliverable is an isolated sidecar smoke-test report. It is
not a production backend and it does not change default LMML routing.

## Rollback and Removal

OpenSet must be removable without affecting llama.cpp or Prism runtimes.
Rollback is an operator-authorized transaction recorded in the LMML evidence
ledger.

1. Stop OpenSet sidecars and wait for their child processes to exit.
2. Revoke active OpenSet leases and mark OpenSet deployments blocked.
3. Remove OpenSet from scheduler eligibility and LAN capability advertisements.
4. Preserve the qualification report and approval receipt as historical
   evidence, but mark both revoked with the reason and operator identity.
5. Quarantine, then remove prepared GGUF and draft/MTP artifacts according to
   the artifact-retention policy. Never delete the original model artifact as
   part of backend rollback.
6. Delete OpenSet session and resume caches after applying the retention and
   legal-hold policy.
7. Remove the mirrored OpenSet source, build outputs, containers, patches, and
   managed dependencies only after the evidence-retention check passes.
8. Remove OpenSet-specific runtime profiles, environment entries, service
   units, and gateway routes.
9. Verify that llama.cpp fallback remains routable and that existing node
   clients still deserialize capability advertisements.
10. Record hashes of the removed or quarantined artifacts and the final
    capability state in the rollback receipt.

Rollback must fail closed if a sidecar cannot be stopped, a lease cannot be
revoked, or cache deletion cannot be verified. In that case the backend remains
blocked and no new OpenSet request may be admitted.
