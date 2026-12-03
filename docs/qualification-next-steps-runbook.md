# Qualification Next-Steps Runbook

This runbook starts with a real signed `QualificationPackage`. It does not
authorize production scheduling, Colibri, OpenSet, RPC, or automatic profile
promotion.

## Phase 1: Operator package preparation

Collect these immutable inputs:

1. Approved GGUF and managed artifact manifest.
2. Canonical Safetensors lineage and tokenizer identity.
3. Attested llama.cpp executable, runtime revision, argv, loader closure, and
   policy manifests.
4. Signed public trust root, authorization anchor, revocation anchor, and
   activation anchor.
5. CMIO placement plan, active reservation, resource snapshot, expiry, and
   signed admission receipt.
6. Operator activation record signed against the final package hash.

Do not use the schema-v1 candidate manifest as a substitute. Runtime
authorization and operator activation use separate signer key IDs and scopes.
CLI operations accept only a protected `--signing-key-ref` resolved by a
keyring, TPM, signing agent, or protected file descriptor. They never accept
private-key material or a private-key path through arguments, environment,
package, or logs.

The package builder must:

- Rehash every artifact and runtime input.
- Publish one immutable deployment snapshot before runtime attestation.
- Attest the executable, libraries, argv, and policies from that final
  snapshot; never attest source paths and then substitute a snapshot.
- Compute the package hash from the canonical unsigned envelope with package
  hash, signatures, and signature metadata excluded.
- Sign runtime authorization and operator activation with their distinct
  domain-separated payloads.
- Store the package under its content-addressed hash.
- Reopen the stored package and verify it byte-for-byte.
- Allocate activation sequences atomically from the external activation
  anchor. Callers cannot supply sequence numbers.
- Generate activation timestamps inside LMML or the protected signing
  service, recording the trusted time source and clock-skew policy.
- Initialize an activation anchor only through exclusive creation of a signed
  initialization record; an existing anchor cannot be reinitialized.

Sign and activate through protected signer references:

```bash
lmml model qualification-package-sign \
  --package /absolute/path/to/unsigned-package.json \
  --trust-root /absolute/path/to/trust-root.json \
  --signing-key-ref fd:3 \
  --store-dir /absolute/path/to/package-store

lmml model qualification-package-activate \
  --package /absolute/path/to/package-store/<package-hash>/package.json \
  --trust-root /absolute/path/to/trust-root.json \
  --operator-trust-root /absolute/path/to/operator-trust-root.json \
  --signing-key-ref fd:4 \
  --activation-id controlled-run-001 \
  --operator-id operator-1 \
  --activation-anchor /absolute/path/to/activation-anchor.json \
  --output /absolute/path/to/activated-package.json
```

`fd:<n>` is the preferred reference. The explicit `file:<path>` form is
available only for a configured protected-file signer backend; a bare path,
raw key, or caller-supplied activation sequence is rejected. LMML allocates
the next activation sequence while holding the anchor lock and generates the
activation timestamp itself.

## Phase 2: Static preflight

Run the exact installed command:

```bash
lmml model qualification-preflight \
  --package /absolute/path/to/package.json \
  --authority /protected/operator/qualification-authority.json \
  --evidence /protected/operator/qualification-evidence.json \
  --require-activation \
  --activation-anchor /absolute/path/to/activation-anchor.json \
  --json
```

Static preflight must verify:

- Package schema and non-self-referential hash.
- Runtime authorization signature and trust-root fingerprint.
- Authorization sequence, revocation epoch, journal anchor, receipt anchor,
  and activation sequence.
- Artifact, lineage, tokenizer, architecture, and snapshot identity.
- Runtime executable, library closure, argv, and policy identity.
- Secret exclusion from argv, templates, environment, and snapshot metadata.
- CMIO reservation ownership, expiry, and exact artifact/runtime bindings.
- Operator activation package and authorization binding.

`--authority` is independently provisioned operator state, never an authority
exported by the package submitter. It pins the runtime, operator, and CMIO public
roots, the current authorization/revocation anchor, the operator revocation hash,
the signed activation-initialization hash, and the latest committed activation
state hash. Protect this store independently from the mutable activation anchor;
restoring both together defeats any local anti-rollback comparison.

`--evidence` uses `QualificationStaticEvidence`: the canonical content-addressed
snapshot root and deployment inventory, relative artifact/executable paths, and
current CMIO state exported from trusted admission/resource stores. Preflight
reopens and hashes the entire inventory and declared loader closure. A signed
receipt alone is not evidence that the reservation is still active. Do not copy
the package's own CMIO claims into this current-state evidence.

Package signing now includes a separate `LMML/QUALIFICATION-PACKAGE/v1`
signature over the complete unsigned package identity. Old packages lacking it
must be reviewed and signed again; recomputing the package hash is insufficient.
Legacy unsigned activation-anchor files are rejected and must not be upgraded by
inventing an initialization signature. Provision a reviewed signed initialization
and retain its public root and signature in the anchor document.

Activation allocates, signs, and commits under one OS lock. Its output reports
`activation_state_hash`; explicitly commit that value to the independently
protected authority store before preflight. A crash before that operator commit
blocks preflight. Only the exact current activation is accepted. Runtime and
operator key epochs and revocation identities are independent.

Recovery writes an immutable recovery plan and durable journal intent before
moving any receipt. Each quarantined file is hash-checked and published without
overwriting another file. Restart reconciles interrupted copy/removal and terminal
state publication. A quarantine conflict retains the plan and source paths,
records `quarantine_failed`, and requires operator review rather than silent retry.
- CMIO admission signer, verification key, schema, placement-plan hash,
  reservation-state hash, resource-snapshot hash, expiry, artifact hash, and
  runtime hash.

Static preflight must not probe hardware, open sockets, contact a gateway, or
start a process. A failure stops the workflow without changing the runtime
state. The output should identify the typed failed gate and no secret values.

## Phase 3: Live target verification

Only after static preflight passes:

1. Load the package from the content-addressed store.
2. Revalidate authorization, revocation, package-store generation, activation
   sequence, reservation state, and snapshot hash immediately before probing.
3. Probe the current CPU/GPU, target, driver/runtime, RAM, VRAM, and resource
   headroom.
4. Compare live evidence against the signed hardware target constraints.
5. Persist live hardware evidence separately from the package.

Any mismatch invalidates the package and revokes the reservation. It requires
a newly assembled and signed package; it must not be repaired in place.

## Phase 4: Controlled runtime launch

Use the exact package snapshot. Do not create a replacement snapshot during
handoff.

1. Persist a launch intent and bind the CMIO reservation.
2. Start the attested llama.cpp process behind a blocked gateway.
3. Record launch nonce, PID, process start time, executable hash, package hash,
   and transaction ID.
4. Verify process identity, model identity, readiness, and runtime loader
   closure, including post-start dynamic library observation.
5. Prove direct backend access fails from a separate local client.
6. Verify authentication, cancellation, timeout, shutdown, and mandatory
   redacting log/crash sinks.
7. Persist `gateway_activation_intent`.
8. Activate the gateway and bind the lease using the same package hash,
   gateway ID, lease ID, activation epoch, and authorization sequence.
9. Persist `activation_committed` only after both surfaces agree.

If any check fails, keep the gateway blocked, terminate the full process tree,
release or revoke the reservation according to the failure policy, quarantine
redacted evidence, and write a signed failure record. The failure record must
bind the transaction, package, authorization sequence, reservation, and
failure reason.

## Phase 5: Evidence run

Run only the approved fixture policy. Generate separate signed receipts for:

- Configuration and deployment.
- Correctness and output/logit evidence.
- Memory and resource measurements.
- Performance, including warm/cold state, actual context, TTFT, prefill,
  decode, repetitions, and variance.

Unsupported metrics must produce signed `unsupported` results with provider and
reason. Required unsupported metrics fail automatic acceptance; optional ones
remain reviewable and cannot be treated as passes.

Persist only redacted logs and crash output. Quarantine only redacted data.

## Phase 6: Independent review

The reviewer checks:

- Every receipt binds to the package, authorization, artifact, runtime,
  hardware, loader, reservation, and activation sequence.
- Correctness meets the declared policy.
- Resource and performance evidence covers the approved workload.
- Unsupported metrics are permitted by policy.
- No direct backend exposure or secret persistence occurred.
- Gateway, lease, journal, and CMIO state agree.

Rejection revokes authorization and reservation, stops the runtime, blocks the
gateway, quarantines redacted evidence, and records the failure. Quarantine
failure leaves the reservation revoked and marks `quarantine_failed`.

## Phase 7: Explicit profile activation

Passing receipts do not enable scheduling. A separate operator action must
activate the exact qualified tuple:

```text
package hash
artifact hash
runtime and loader hashes
hardware evidence hash
receipt set
review decision
trust/revocation epochs
CMIO placement policy
```

Until this action succeeds, CMIO scheduling, Colibri, OpenSet, RPC, and
distributed execution remain disabled.

## Stop conditions

Stop and require package regeneration on:

- Any hash, target, driver, library, snapshot, policy, or reservation drift.
- Stale or rolled-back trust, revocation, journal, receipt, or activation
  anchors.
- Missing operator activation.
- Direct backend access.
- Gateway/lease disagreement.
- Process identity or loader closure uncertainty.
- Secret scan or redaction failure.
- Required evidence unavailable or unsupported.

## Implementation checkpoint and broader roadmap

This checkpoint distinguishes library implementation from operational proof.
The command surface in `crates/lmml-tui/src/model_cli.rs` provides package
assembly, signing, activation, static preflight, simulation, and recovery. It
does not yet provide a controlled live qualification runner. The phases above
are a runbook, not a claim that supplying a package completes that integration.

`lmml_gateway::verify_qualification_backend_access` is an explicit live helper,
not part of static preflight. It checks anonymous and gateway-client access to
`/v1/models`, `/v1/chat/completions`, and `/v1/completions`, then verifies private
authenticated model discovery. It sends no inference prompt and never changes
admission state. Its fixture tests do not attest a real backend's process,
socket ownership, other endpoints, or resistance to a same-user process reading
credentials. Those remain separate isolation and deployment checks.

`lmml_sidecar::QualificationLifecycle` checks complete process identity and
bounded readiness/recovery through an ownership-provider interface. It has no
production process adapter and cannot adopt a journal PID. Its mock tests are
not evidence of OS process-tree isolation. Unsupported or timed-out cleanup
remains unresolved rather than being reported as completed.

`crates/lmml-substrate/src/qualification_results` provides signed result
envelopes, bounded verification/loading, and no-clobber Unix persistence.
Bindings include the run nonce, package/configuration/snapshot, observed live
hardware and loader hashes, and applicable CMIO reservation state. Signing does
not establish that the observations were made or passed correctness policy.
This initial API supports an explicitly authorized result signer sharing the
runtime authorization root; separate result roots are rejected. External
receipt-anchor commits, evidence collection, redaction and review remain the
orchestrator's responsibility. Non-Unix result publication is rejected before
writes; that is not a claim of cross-platform durability support.

Before claiming the four remaining qualification slices complete:

1. Obtain real operator-selected package, authority, evidence, and activation
   anchor paths. Candidate GGUF records are not qualification authorization.
2. Implement the live orchestrator connecting preflight, fresh hardware and
   loader evidence, owned process supervision, CMIO state, blocked gateway,
   and durable activation. The simulation/rehearsal path cannot substitute.
3. Exercise the approved workload and failure cases; persist measured signed
   result receipts. A signing API or synthetic fixture is not run evidence.
4. Obtain independent evidence review and explicit exact-profile activation.
   Do not manufacture review decisions or enable scheduling from test success.

### Colibri and CMIO

Existing evidence: `docs/colibri-audit-e479104.md`, backend-neutral resource
accounting, admission simulation, reservations, and persistent recovery in
`crates/lmml-cmio/src/lib.rs`. The source audit is pinned; it is not a local
backend qualification. There is no dedicated Colibri adapter in the current
crate tree.

Next work: supervised adapter with effective transport/model verification;
API, streaming, cancellation and cache-isolation conformance; CPU reference
versus mixed-placement correctness; one approved host/model benchmark. Reuse
CMIO and the sidecar rather than adding another scheduler. Orion profiling,
automatic selection, Kimi missing-expert checks, and distributed execution
remain distinct uncompleted gates. Do not infer them from the Colibri audit.

### OpenSet

Existing evidence: `docs/openset-audit-d47281c.md`, the API's OpenSet identity and
inspection-only classification, and the generic `lmml-sidecar` supervisor.
There is no dedicated OpenSet adapter in the current crate tree.

Next work: immutable preparation lineage retaining original and MTP inputs;
pinned backend build; isolated launcher/cache integration; endpoint and SSE
conformance; cancellation and cross-principal cache tests; real CPU/RAM/ISA
qualification on the approved Lenovo node. Do not run the upstream installer
as a substitute for managed preparation or advertise an unqualified profile.

### Successor training

This is not a blank implementation: `model_cli/successor.rs` implements
authorization and report registration/admission, substrate
`lifecycle/successor.rs` checks parent/structure/provenance/baseline bindings,
and `scripts/qlora_lifecycle.py` plus `scripts/merge_lora.py` implement training
evidence and explicit-dtype merge/equivalence support. See
`docs/qwen38-model-lifecycle.md` for the workflow.

Next work: review these existing paths against the integration prompt, run a
frozen baseline and an authorized training/merge/regression campaign, and
retain its actual evidence before admitting a successor. In particular, audit
the distinction between declared reports and independently measured tensor
changes/equivalence. Reuse the existing gates, preserve the pristine base, and
do not call a successor qualified merely because report fixtures pass.
