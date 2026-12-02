# Controlled Qualification Operational Plan

This plan begins after static `QualificationPackage` preflight exists. It
defines the first live qualification run without enabling automatic scheduling,
Colibri, OpenSet, RPC, or distributed execution.

## Gate 0: Provision the package

An operator supplies, through a protected workflow:

- Content-addressed GGUF artifact and managed manifest.
- Canonical model lineage, Safetensors manifest, tokenizer, special-token,
  architecture, and context-limit evidence.
- Public trust root, fingerprint, epoch, authorization sequence, and current
  revocation anchor.
- Attested llama.cpp executable, backend libraries, loader closure, runtime
  manifest, argv, and policy hashes.
- CMIO placement plan, reservation, resource snapshot, expiry, and signed
  admission receipt.
- Signed operator activation record bound to the package hash.

The private signing key remains outside LMML. The package is copied into an
immutable content-addressed store, hashed again, and loaded from that stored
copy for all later steps.

## Gate 1: Static preflight

Run:

```text
lmml model qualification-preflight \
  --package <managed-package.json> \
  --require-activation \
  --json
```

Require:

- Package hash and schema match.
- Authorization signature, trust-root fingerprint, sequence, and revocation
  state match external anchors.
- Artifact, snapshot, loader, secret, CMIO, and receipt identities match.
- Operator activation matches package, authorization, and sequence.
- No secret appears in argv, template, environment, or persisted metadata.

This command must not probe hardware or start a process. A failure leaves the
reservation unchanged unless the operator explicitly invokes recovery.

## Gate 2: Live hardware verification

Only after Gate 1 succeeds, the orchestration layer performs the current
hardware probe. It must verify:

- Hardware fingerprint and device identity.
- CPU ISA, RAM, GPU/VRAM, backend target, and driver/runtime versions.
- Freshness policy and maximum age.
- Runtime target and accelerator-library attestation.
- CMIO reservation ownership, expiry, and available headroom.

The probe result is signed or bound to a signed evidence record. Any hardware,
driver, target, library, or resource mismatch revokes the reservation and
invalidates the package before process creation.

## Gate 3: Deployment snapshot

Create a private immutable run snapshot containing only approved content:

- GGUF and required projector/tokenizer assets.
- Attested llama-server executable.
- Declared loader dependencies within the approved namespace.
- Redacted environment policy and resolved argv.

Hash before copy, after publication, and immediately before launch. Refuse
symlink escapes, mutation, path substitution, and hash drift.

## Gate 4: Journal transaction

Persist the transaction in this order:

```text
reserved
authorization_bound
launch_pending
operator_activated
process_started
runtime_verified
gateway_activation_intent
gateway_activated
lease_bound
activation_committed
```

Every transition has a durable operation ID, idempotency key, payload hash,
compare-and-swap generation, and journal result. The gateway and lease must
share package hash, gateway ID, lease ID, activation epoch, and authorization
sequence.

Recovery keeps the gateway blocked unless both durable surfaces agree. A
process start marker must include launch nonce, PID, process start time,
executable hash, package hash, and transaction ID.

## Gate 5: Controlled launch

1. Start the attested llama-server from the private snapshot.
2. Keep the gateway blocked.
3. Verify process identity and effective executable.
4. Verify runtime loader closure, including post-start dynamic libraries using
   the declared observation mechanism.
5. Verify model/metadata identity and readiness.
6. Verify the backend cannot be reached by a separate local client except via
   the authenticated gateway transport.
7. Verify cancellation, timeout, shutdown, and redacting log sinks.
8. Activate the gateway only after all checks pass.
9. Bind the runtime lease and commit activation.

Any failure terminates the complete process tree, blocks the gateway, and
releases or revokes the CMIO reservation according to the failure policy.

## Gate 6: Evidence run

Run the approved deterministic fixture set only. Produce separate signed
receipts for:

- Configuration and deployment.
- Correctness outputs, token boundaries, and logits where supported.
- RAM, VRAM, and process-resource measurements.
- TTFT, prefill, decode, warm/cold, repetition, and context metrics.

Unsupported metrics produce signed `unsupported` evidence with provider and
reason. Required unsupported metrics fail automatic acceptance and require
review; optional unsupported metrics remain visible and cannot become an
implicit pass.

All runtime logs and crash output pass through redaction before persistence.
Raw output is never retained in the receipt store.

## Gate 7: Review and rollback

An independent reviewer compares all receipts with the authorization policy.
Review must confirm:

- Exact artifact/runtime/hardware/package identity.
- No drift or direct backend exposure.
- Correctness policy passed.
- Required resource and performance evidence exists.
- Unsupported metrics are policy-acceptable.
- Reservation, gateway, lease, and receipt anchors are consistent.

On rejection, revoke the authorization and reservation, stop the process tree,
quarantine redacted evidence, and mark the transaction terminal. A quarantine
failure leaves the reservation revoked and marks `quarantine_failed`.

## Gate 8: Explicit profile activation

Passing receipts never enables scheduling automatically. The operator must
issue a separate qualified-profile activation bound to:

- Package hash.
- Artifact, runtime, hardware, and loader hashes.
- Receipt set and review decision.
- Trust-root epoch and revocation state.
- CMIO placement plan and reservation policy.

Only this final operation may mark the exact artifact/runtime/hardware tuple
eligible for controlled CMIO selection. Colibri and all other experimental
backends remain inspection-only.

## Acceptance matrix

| Gate | Required evidence | Failure action |
|---|---|---|
| Package | Complete signed package | Refuse preflight |
| Static preflight | Hash and policy agreement | Refuse launch |
| Hardware | Fresh target/resource match | Revoke reservation |
| Snapshot | Immutable hash agreement | Quarantine snapshot |
| Process | Strong identity and loader closure | Kill process tree |
| Gateway | Authenticated private transport | Keep blocked |
| Lease | Shared activation binding | Do not issue lease |
| Receipts | Signed policy-bound evidence | Reject review |
| Profile | Explicit operator activation | Keep scheduling disabled |

## Stop conditions

Stop without retry when any of these occur:

- Missing or stale trust/revocation anchor.
- Artifact, runtime, loader, target, driver, or package drift.
- Expired or mismatched CMIO reservation.
- Missing operator activation.
- Direct backend access is possible.
- Gateway and lease disagree.
- Process identity cannot be proven.
- Required evidence is unsupported or missing.
- Secret redaction fails.

Until every gate passes and the final profile activation is separately signed,
LMML remains launch-capable only through its existing non-qualified paths and
must not claim production qualification.
