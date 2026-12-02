# Controlled Qualification Transaction Orchestration

Status: planned, launch-free, scheduler-disabled

This slice makes controlled qualification state durable and recoverable. It
does not start a model, probe live hardware, activate a gateway, issue a
production lease, generate signed result receipts, enable scheduling, or
qualify Colibri.

## Scope

The transaction coordinates four independent durable surfaces:

```text
authorization anchor
CMIO reservation store
qualification transaction store
receipt and quarantine store
```

These stores cannot provide a single database transaction. LMML therefore
uses a durable operation journal and idempotent reconciliation rather than
claiming atomicity across stores.

## State model

The persisted transaction state is:

```text
created
reserved
authorization_bound
launch_pending
simulation_verified
simulation_lease_bound
released
revoked
expired
quarantine_failed
```

`simulation_verified` means that contracts and supplied evidence passed in a
launch-free test path. It must never be reported as `runtime_verified`.
`simulation_lease_bound` is a non-authoritative simulated binding and can never
be consumed by runtime routing.
`runtime_verified` is reserved for evidence produced by an actually launched
and measured process in a later slice.

Recovery must treat `launch_pending` as simulated state. It must never assume
that a process exists. It must roll back the reservation. A future serving
implementation will require a durable process identity and start marker before
it can attempt process recovery.

## Operation journal

Every cross-store operation receives a unique `operation_id` and idempotency
key. Journal entries are written before external state changes and contain:

- transaction ID and compare-and-swap generation;
- operation type: reserve, bind, release, revoke, quarantine, or lease_bind;
- authorization sequence and revocation epoch;
- CMIO reservation state hash;
- receipt-store anchor and transaction-store generation;
- artifact, runtime, deployment, snapshot, argv, and loader identities;
- intended terminal result and retry status.

Operations are applied through an idempotent adapter. Repeating an operation
with the same key returns the original result. Reusing a key with different
payloads fails closed. The journal has its own monotonic generation, previous
entry hash, current state hash, and external anchor binding. Appends flush the
temporary record, sync the journal and parent directory, and persist the result
before completion. A started operation without a result is replayed by key;
conflicting payloads, corrupt chains, and older anchored generations block
recovery. Recovery replays pending entries and reconciles each store from the
journal rather than guessing from one store.

## Identity and anti-rollback binding

Persist these fields separately and derive a canonical deployment identity from
them:

- deployment manifest hash;
- artifact hash;
- executable hash;
- argv hash;
- loader-closure hash;
- environment-policy hash;
- snapshot generation;
- transaction generation;
- authorization sequence;
- revocation epoch;
- CMIO reservation state hash;
- receipt-store anchor.

Recovery rejects a transaction if any store is older than the recorded
authorization sequence, revocation epoch, transaction generation, or receipt
anchor. A snapshot hash does not replace these individual bindings.

## Typed transition matrix

Every transition uses compare-and-swap on the current transaction generation.
Stale writers receive a typed conflict and cannot advance or roll back state.

| From | To | Required evidence |
| --- | --- | --- |
| created | reserved | CMIO reservation operation result |
| reserved | authorization_bound | verified authorization and replay anchor |
| authorization_bound | launch_pending | snapshot, loader, secret, and drift checks |
| launch_pending | simulation_verified | supplied evidence contracts only; no process |
| simulation_verified | simulation_lease_bound | simulated binding and matching hashes; never a production lease |
| created | revoked | reservation creation failed or authorization was rejected |
| reserved/authorization_bound/launch_pending/simulation_verified | revoked | drift, authorization failure, evidence failure, or suspected compromise |
| reserved | expired | reservation/transaction TTL elapsed without compromise |
| simulation_verified/simulation_lease_bound | released | clean simulated completion or operator cancellation |
| any non-terminal state | quarantine_failed | receipt quarantine failed; original paths retained |

`released`, `revoked`, `expired`, and `quarantine_failed` are terminal. Repeated
cleanup returns the original terminal result and does not append a second
semantic cleanup event.

Release is used only for clean completion or operator cancellation. Expiry is
used only for a TTL elapsed without compromise. Revocation is used for drift,
authorization failure, failed evidence, or suspected compromise. Reservation
creation failure before a reservation exists performs a journaled no-op cleanup
and ends in `revoked`. The reason is persisted in every terminal record.

## Rollback and quarantine

Rollback proceeds through journaled operations in this order:

1. Write and sync the rollback intent.
2. Revoke for drift or compromise; otherwise release the reservation.
3. Quarantine partial receipts using an idempotency key.
4. Persist the terminal transaction state and failure record.

If quarantine fails, retain the original paths, persist `quarantine_failed`,
keep the reservation revoked until an operator resolves the evidence failure,
block reuse and retry, and emit an operator-visible failure record. Successful
CMIO cleanup does not permit the transaction to claim completed rollback.

## Recovery outcomes

Recovery must expose one of these operator-visible outcomes:

- `recovered_and_rolled_back`;
- `expired`;
- `corrupt`;
- `quarantine_failed`;
- `blocked_by_revocation`.

Recovery preserves the original failure and never silently creates a retry.
Any retry requires a new transaction ID and a new authorization sequence.
Terminal cleanup replay with the same idempotency key returns the original
terminal result. A different cleanup operation on an already-terminal
transaction is an idempotent no-op and never changes its terminal state.

## Implementation order

1. Add versioned transaction and journal schemas with canonical hashes and an
   external journal anti-rollback anchor.
2. Add compare-and-swap persistence and atomic journal publication.
3. Add CMIO operation adapters with idempotency-key replay.
4. Add receipt quarantine adapter and failure records.
5. Add recovery reconciliation across all four stores.
6. Replace `verified` terminology with `simulation_verified` in this path.
7. Add concurrent, restart, expiry, corruption, revocation, and crash-window tests.
8. Expose inspection-only JSON diagnostics; do not add scheduler selection.

## Acceptance tests

The test matrix must cover crashes between every journal and store update:

- reserve intent before CMIO commit;
- CMIO commit before transaction commit;
- authorization bind before transaction update;
- launch-pending persistence before simulated verification;
- quarantine before CMIO cleanup and the reverse order;
- lease-bind intent before transaction update;
- release, revoke, and expiry replay;
- stale writer compare-and-swap rejection;
- restored transaction store older than authorization or revocation state;
- receipt quarantine failure with original paths retained;
- concurrent recovery of the same transaction.

Also test journal corruption, journal rollback, started operations without
results, partial journal rename, file/parent-directory sync, and cleanup
replay after every terminal state.

No test in this slice may bind a network socket, launch a model process, probe
live hardware, activate a gateway, select a scheduler profile, or qualify
Colibri.

## Exit gate

The slice is complete when a transaction can be recovered deterministically
from any crash window, all cleanup operations are idempotent and auditable,
and no state can be described as runtime-qualified without evidence from an
actual launched process.
