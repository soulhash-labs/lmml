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
