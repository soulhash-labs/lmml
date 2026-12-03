# Signed QualificationPackage Plan

This plan defines the signed package required before LMML may perform live
hardware verification or a controlled runtime launch. The package authorizes
one exact artifact, runtime, host target, reservation, and operator decision.
It does not qualify a runtime for production scheduling by itself.

## 1. Package contents

The canonical package contains:

```text
QualificationPackage
├── schema_version
├── package_id
├── package_hash
├── authorization
├── trust_root_reference
├── authorization_anchor
├── revocation_anchor
├── artifact_binding
├── runtime_binding
├── hardware_target
├── cmio_binding
├── receipt_policy
└── operator_activation
```

The existing `QualificationTransactionInput` remains the internal validation
input, but the persisted package should expose these bindings explicitly so an
operator can review them without interpreting nested implementation data.

### Artifact binding

Required fields:

- Managed artifact manifest ID and immutable manifest hash.
- GGUF payload SHA-256 and GGUF metadata hash.
- Model lineage ID and canonical Safetensors manifest hash.
- Architecture fingerprint hash.
- Tokenizer and special-token identity hashes.
- Content-addressed snapshot ID and snapshot manifest hash.
- Absolute paths only as local diagnostics, never as identity.

The package builder must reject schema-v1 candidate manifests, unregistered
artifacts, stale candidates, and artifacts whose source lineage does not match
the authorization.

### Runtime binding

Required fields:

- Backend identity and exact source revision.
- Canonical llama-server executable hash.
- Complete declared loader closure with canonical paths and hashes.
- Runtime capability receipt and manifest hash.
- Fully resolved argv and argv hash.
- Environment-policy hash with no secret values.
- Context, batch, KV-cache, attention, MoE, mmap, mlock, authentication,
  cancellation, shutdown, and private-transport policies.

The runtime binding must identify whether the backend uses a Unix socket,
isolated network namespace, or independently authenticated transport. Loopback
alone is not sufficient.

### Hardware target

Required fields:

- Hardware fingerprint hash.
- Backend and target family.
- Device identity or CPU identity.
- Driver and ROCm/CUDA/runtime version hash.
- RAM and VRAM evidence source.
- Probe freshness policy and `max_age_seconds`.

The package records the approved target. The launch path must still perform a
fresh live probe and compare it with this binding before process creation.

### CMIO binding

Required fields:

- Placement-plan ID and hash.
- Reservation ID and state hash.
- Signed resource-admission receipt ID and hash.
- Resource snapshot hash and expiry.
- Exact artifact, runtime, and hardware hashes covered by the reservation.

The reservation must be valid and owned by the transaction. A missing,
expired, or differently bound reservation blocks package assembly.

## 2. Canonical authorization payload

The package must use deterministic serialization:

1. Serialize a fixed-schema unsigned payload with sorted map keys and explicit
   field ordering.
2. Exclude the signature, package hash, and signature metadata from the hash
   preimage where defined by the schema.
3. Prefix the payload with a domain separator such as
   `lmml/qualification-package/v1`.
4. Hash the canonical bytes with SHA-256.
5. Sign the domain-separated digest with Ed25519.
6. Store the payload hash, signature algorithm, signer key ID, and public-key
   fingerprint.

The private key must remain in a protected signing environment. LMML may load
the public trust root and verify signatures, but must never persist or log the
private key.

## 3. Authorization layers

Use separate signatures for separate decisions:

### Runtime authorization

The runtime authorization signs the artifact, runtime, target, policies,
sequence, and revocation state. It answers: “Which exact execution may be
qualified?”

### Operator activation

The activation record signs:

- Activation ID and timestamp.
- Operator identity.
- Package hash.
- Authorization ID and sequence.
- Trust-root epoch and revocation-state hash.
- Activation purpose and expiry.

It answers: “May this already-reviewed package cross into the live controlled
run?” It must not be inferred from the runtime authorization.

### CMIO admission

The resource-admission receipt signs the reservation and placement decision.
It answers: “Does the selected host have an approved reservation for this exact
run?”

## 4. Package assembly workflow

1. Resolve the managed artifact and verify its immutable manifest.
2. Resolve the canonical Safetensors lineage and tokenizer identity.
3. Create and hash a private deployment snapshot.
4. Attest the exact runtime binary, libraries, argv, and policies.
5. Obtain the current trust root, authorization anchor, and revocation state.
6. Obtain a CMIO admission reservation for the exact artifact/runtime/target.
7. Build the unsigned canonical package payload.
8. Compute the package hash and compare every nested identity.
9. Sign the runtime authorization in the protected signing environment.
10. Have the operator review the resulting package and sign the activation
    record separately.
11. Store the signed package atomically in a content-addressed package store.
12. Reopen the stored package and verify it byte-for-byte before use.

No model process or hardware probe is needed for package assembly. Hardware
verification is a later live gate.

## 5. Validation rules

`qualification-preflight --require-activation` must reject the package when:

- Any schema, identity, signature, or required field is missing.
- The package hash does not match its canonical payload.
- The trust-root fingerprint is not computed from the loaded public key.
- The authorization sequence, trust-root epoch, revocation epoch, journal
  anchor, or receipt anchor is stale.
- The artifact is a candidate manifest or has changed since registration.
- Tokenizer, special tokens, architecture, or context evidence differs.
- Runtime binary, library, loader closure, argv, policy, or snapshot hashes
  differ.
- Secrets appear in argv, templates, environments, logs, or snapshot metadata.
- Hardware evidence is stale or the target is not explicitly bound.
- CMIO reservation identity, expiry, or artifact/runtime binding differs.
- Operator activation is absent, unsigned, expired, or bound to another
  package/authorization sequence.

The validator must report a typed failure and must not probe hardware or launch
a process on static validation failure.

## 6. Storage and anti-rollback

Store the package under a content-addressed root:

```text
<LMML_STATE>/qualification/packages/<package_hash>/package.json
<LMML_STATE>/qualification/packages/<package_hash>/authorization.sig
<LMML_STATE>/qualification/packages/<package_hash>/activation.sig
```

Maintain protected external anchors for:

- Highest authorization sequence.
- Trust-root epoch.
- Revocation epoch and state hash.
- Package-store generation.
- Qualification journal generation.
- Receipt-store generation.

Package publication must flush the file and parent directory, use exclusive
creation, and reject replacement at an existing content address. Recovery must
reject a package store restored from before a newer revocation or activation
decision.

## 7. CLI and API work

Add scriptable operations:

```text
qualification package inspect --package <path> --json
qualification package verify --package <path> --trust-root <path> --json
qualification package assemble --manifest <path> --runtime <path> --cmio <path>
qualification package activate --package <path> --operator-key-ref <protected-ref>
qualification-preflight --package <path> --require-activation --json
```

`assemble` may create an unsigned review package. `activate` must require a
protected signing reference and must never accept a private key as a normal
CLI argument. Both commands must be non-interactive in automation mode and
must emit only redacted diagnostics.

## 8. Required tests

- Canonical payload hash is stable across serialization order.
- Changing any artifact, runtime, hardware, CMIO, policy, or snapshot field
  changes the package hash.
- Runtime authorization signature rejects payload mutation.
- Activation signature rejects package, sequence, epoch, or operator changes.
- Public-key fingerprint is recomputed and cannot be supplied as an arbitrary
  label.
- Candidate/schema-v1 manifests cannot assemble a package.
- Expired, mismatched, or replayed CMIO reservations fail.
- Loader closure, executable, library, argv, and snapshot drift fail.
- Secret material is rejected from all persisted surfaces.
- A package store rollback is rejected by external anchors.
- Missing activation passes inspection-only validation but fails
  `--require-activation`.
- A valid package passes static preflight without probing hardware.
- Static preflight never starts a process.
- Activation cannot enable scheduling or Colibri by itself.

## 9. Handoff to live qualification

After a signed package passes static preflight:

1. Perform the fresh hardware probe.
2. Revalidate CMIO reservation and resource headroom.
3. Create the immutable launch snapshot.
4. Start the attested runtime behind a blocked, authenticated gateway.
5. Verify process identity, runtime loader closure, model identity, and direct
   backend isolation.
6. Activate the gateway and bind the lease through the journal.
7. Generate signed configuration, correctness, memory, and performance
   receipts.
8. Review receipts independently.
9. Activate a qualified profile separately if review passes.

Until step 9, no scheduler or Colibri capability may be promoted. A signed
`QualificationPackage` authorizes a controlled run; it is not evidence that the
run passed.
