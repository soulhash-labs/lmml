# Controlled Qualification Package Plan

This plan defines how LMML assembles and activates one controlled runtime
qualification package. It does not authorize production scheduling, Colibri
activation, or automatic promotion. A process may launch only after every
preflight gate and explicit operator activation succeeds.

## 1. Package boundary

The package is an immutable, versioned authorization bundle. It binds:

```text
artifact identity
  + trust root and replay/revocation state
  + attested runtime and loader closure
  + live launch-time hardware evidence
  + CMIO placement and reservation evidence
  + operator authorization
  -> one controlled qualification run
```

The private signing key never enters LMML state, the bundle, logs, snapshots,
argv, or receipts. LMML receives signing through a protected signing operation
or a detached signature.

## 2. Required inputs

### Artifact identity

- Absolute GGUF path inside an approved immutable snapshot.
- Managed artifact manifest ID and content hash.
- GGUF payload SHA-256 and metadata hash.
- Model lineage ID and canonical Safetensors manifest hash.
- Architecture fingerprint, tokenizer hash, special-token hash, and measured
  context-limit source.
- Snapshot identity with source, publication, launch, executable, argv,
  loader-closure, environment-policy, and generation hashes.

LMML must rehash the source before snapshot publication, the published
snapshot after publication, and all launch inputs immediately before use.
Absolute paths are diagnostic fields only. Snapshot ID, managed manifest hash,
and artifact hash are the portable identities used after restart or migration.

### Trust and replay state

- Public trust-root ID, key fingerprint, and epoch.
- Signed authorization sequence.
- External authorization sequence anchor.
- Signed revocation-state hash and external revocation epoch.
- Journal generation/hash-chain anchor.
- Receipt-store anti-rollback anchor.

Every anchor must be loaded from its protected store and compared with the
package. A package copied from an older store must fail closed.

### Runtime attestation

- Backend identity and exact runtime commit.
- Canonical llama-server executable path and SHA-256.
- Complete supported loader namespace, including resolved accelerator
  libraries and SHA-256 values.
- Capability receipt and runtime-manifest hash.
- Canonical argv and argv hash.
- Explicit mmap, mlock, context, batch, KV-cache, attention, MoE, fitting,
  authentication, cancellation, shutdown, and private-port policies.
- Secret-free environment-policy hash.

LMML must verify the executable, every loader-library identity, argv, and
policy before launch. A changed binary, library, target, driver, or policy
invalidates the authorization.

### CMIO admission

- Placement-plan ID and immutable plan hash.
- Reservation ID and reservation-state hash.
- Resource snapshot hash and expiry.
- Signed resource-admission receipt.
- Exact artifact and runtime hashes bound to the reservation.

The reservation must be acquired before binding the authorization. It must be
released on clean cancellation and revoked on drift, expiry, failed evidence,
or suspected compromise.

### Operator activation

Activation must be a separate, explicit operation after package validation.
It records operator identity, activation time, authorization ID, sequence,
package hash, and reason. No passing preflight or signed authorization may
activate a run by itself.

## 3. Assembly workflow

1. Import and verify the selected GGUF through LMML’s managed artifact store.
2. Resolve the canonical model lineage and tokenizer identity.
3. Create a private immutable deployment snapshot.
4. Attest the exact llama.cpp executable, backend libraries, argv, policies,
   and loader closure.
5. Obtain a fresh resource snapshot and create an atomic CMIO reservation.
6. Create the unsigned authorization payload from the exact identities and
   hashes above.
7. Verify the payload against the current trust root, sequence anchor, and
   revocation state.
8. Sign the canonical domain-separated payload in the protected signing
   environment.
9. Store the signed package atomically with a content hash and immutable
   receipt path.
10. Run package preflight again from the stored package. Do not trust assembly
    results held only in memory.

## 4. Preflight gates

Preflight is ordered and fail-closed:

1. Parse and validate schema versions and required fields.
2. Verify the trust-root fingerprint and authorization signature.
3. Check authorization sequence, revocation epoch, journal generation, and
   receipt-store anchors for rollback.
4. Rehash the managed artifact, snapshot, executable, libraries, argv, and
   policy inputs.
5. Validate model, tokenizer, special-token, architecture, and context
   compatibility.
6. Validate the declared loader closure and reject namespace escapes.
7. Run secret scans over argv, templates, environment, logs, crash-output
   capture, and snapshot metadata. Persist only redacted values and hashes.
8. Validate CMIO reservation ownership, expiry, state, resource snapshot, and
   exact artifact/runtime bindings.
9. Perform the required live launch-time hardware probe and compare it with
   the attested target. This is the first step that may inspect current
   hardware; it must occur after all static checks pass.
10. Verify the approved private transport, unused endpoint, gateway policy,
    authentication policy, and cancellation/shutdown policy. Loopback binding
    alone is insufficient: prefer a private Unix socket; otherwise use an
    isolated network namespace or independently authenticated backend transport.
11. Require the separate operator activation record.

Failure before activation must not launch a process. It must release or
revoke the reservation according to the failure class, quarantine partial
evidence, persist an auditable failure record, and leave the package inactive.

## 5. Activation and launch transaction

Use the existing qualification transaction and journal with durable operation
IDs and compare-and-swap generations:

```text
created
  -> reserved
  -> authorization_bound
  -> launch_pending
  -> operator_activated
  -> process_started
  -> runtime_verified
  -> gateway_activation_intent
  -> gateway_activated
  -> lease_bound
  -> activation_committed
```

The current launch-free states remain distinct from these serving states:
`simulation_verified` and `simulation_lease_bound` must never be consumed by
runtime routing.

The serving states require a schema migration with an explicit version. The
migration must reject `simulation_lease_bound` anywhere a serving lease,
gateway attestation, or routing decision is expected. Existing simulation
transactions remain launch-free and can only recover to a terminal simulation
outcome.

Activation sequence:

1. Persist launch intent and bind the reservation.
2. Recheck all hashes and hardware evidence immediately before spawning.
3. Start llama-server behind a blocked gateway using only snapshot inputs.
4. Verify child identity, loader closure, model identity, private socket, and
   readiness while the gateway remains blocked.
5. Verify the backend cannot be reached from a separate local client except
   through the authenticated gateway transport.
6. Generate configuration/deployment evidence.
7. Persist `gateway_activation_intent` with an activation operation ID and
   epoch.
8. Activate the gateway, then bind the lease using the same package hash,
   gateway ID, lease ID, authorization sequence, and activation epoch.
9. Persist `activation_committed` only after both surfaces agree. Recovery
   leaves the gateway blocked unless the complete agreement is durable.
10. Permit the controlled qualification fixtures only.

No direct backend endpoint may be returned to clients. The lease must contain
the package hash, artifact hash, runtime hash, reservation ID, gateway ID, and
authorization sequence.

### Runtime identity and loader evidence

The process-start marker must contain a launch nonce, PID, process start time,
executable hash, package hash, and transaction ID. Recovery may associate a
process with a transaction only when every field matches; PID alone is never
sufficient.

Static `ldd` resolution is preflight evidence, not the complete runtime
closure. The selected backend must use one declared runtime mechanism, such as
the dynamic-loader audit interface or `/proc/<pid>/maps` inspection after
startup. The observed library paths and hashes must be namespace-checked,
redacted where necessary, and bound into the runtime configuration receipt.

### Runtime output handling

Preflight scans only argv, templates, environment policy, and snapshot
metadata. A mandatory redacting log/crash sink handles output created after
launch. Raw logs and crash output must not enter durable state; quarantine may
contain only the redacted output and its hash.

## 6. Result receipts

Generate separate signed receipts for configuration, correctness, memory, and
performance. Each receipt must contain:

- Authorization ID and sequence.
- Package, artifact, runtime, loader, hardware, and reservation hashes.
- Fixture/policy hash and measurement provider.
- Warm/cold state, repetitions, actual context, and output lengths.
- Explicit `unsupported` results where the backend cannot provide logits,
  VRAM, or memory measurements.
- Signer key ID, schema version, canonical domain, immutable storage path,
  and receipt anti-rollback sequence.

Receipt generation does not qualify the runtime automatically. A reviewer must
compare the receipts with the policy and then issue a separate activation of
the qualified profile.

An unsupported measurement still produces a signed receipt containing
`status: unsupported`, provider identity, reason, schema version, and all
available measurements. The receipt policy declares whether that metric is
required for automatic acceptance. A required unsupported result forces review
rejection; an optional unsupported result remains reviewable but never becomes
an implicit pass.

## 7. Failure and rollback

Preferred rollback order:

1. Persist rollback intent.
2. Revoke the reservation for drift, expiry, failed evidence, or compromise;
   release it for clean cancellation or successful completion.
3. Stop the full process tree and keep the gateway blocked.
4. Quarantine partial receipts and logs after secret redaction.
5. Persist the terminal state and failure record.

If quarantine fails, retain the reservation as revoked, mark the transaction
`quarantine_failed`, preserve original paths, and block retry/reuse. Repeated
cleanup with the same operation key returns the original durable result.

## 8. Acceptance tests

- Valid package reaches preflight without starting a process.
- Missing or mismatched artifact/manifest/tokenizer identity is rejected.
- Trust-root, sequence, revocation, journal, and receipt rollback is rejected.
- Binary, library, argv, loader, target, driver, or policy drift is rejected.
- Loader namespace escape and secret material are rejected.
- Expired or mismatched CMIO reservations are rejected.
- Operator activation is required and cannot be replayed.
- Gateway remains blocked until runtime verification succeeds.
- Backend direct access from a separate local client is rejected, including
  attempts against loopback addresses and exposed ports.
- Gateway activation and lease binding recover to blocked unless their package,
  gateway, lease, epoch, and authorization identities all agree.
- Runtime loader evidence includes libraries loaded after startup through the
  declared observation mechanism.
- PID reuse with a mismatched start marker cannot recover a serving process.
- Child crash, readiness failure, cancellation, and timeout revoke or release
  exactly once.
- Partial receipt quarantine failure produces `quarantine_failed`.
- Restart recovery never assumes a process exists without a persisted process
  start marker.
- Result receipts bind to the exact package and cannot be replayed under a
  different authorization sequence.
- Passing receipts does not enable scheduler selection automatically.

## 9. Activation gate

The controlled run is complete only when:

```text
package assembled and hash-pinned
  + preflight passed
  + operator activation recorded
  + attested process verified
  + gateway activated
  + four signed result receipts stored
  + independent review passed
  -> explicit qualified-profile activation
```

Until the final review and explicit profile activation, CMIO scheduling,
Colibri, OpenSet, RPC, and distributed execution remain disabled.
