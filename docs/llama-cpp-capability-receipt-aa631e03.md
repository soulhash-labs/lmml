# llama.cpp Capability Receipt

Status: static capability evidence only. No model was loaded and no inference
server was started.

## Binary identity

- Path: `/home/angelo/.local/share/lmml/llama.cpp/build/bin/llama-server`
- Version: `1.1.0-dev`
- Build: `3364`
- Commit: `aa631e03`
- SHA-256:
  `71412ece00ea9c39d6f4388229b3c9dff275fe997bc6b20c19342cbb33ab504c`
- Probe: `llama-server --help`, exit code `0`

LMML now performs this probe through `lmml-compat`'s
`probe_attested_with_runner` contract. The probe canonicalizes the executable,
computes SHA-256 before reading capabilities, and rejects a supplied digest
when the executable bytes differ. The adapter never starts a model as part of
this operation.

## Observed controls

The exact binary advertises the following controls required by the CMIO
qualification plan:

| Capability area | Observed flags |
|---|---|
| Model/context | `--model`, `--ctx-size`, `--batch-size`, `--ubatch-size` |
| GPU and MoE placement | `--n-gpu-layers`, `--n-cpu-moe`, `--moe-cache-mib`, `--moe-cache-cpu-share` |
| Tensor placement | `--override-tensor` |
| Memory fitting | `--fit`, `--fit-target`, `--fit-ctx` |
| CPU topology | `--numa`, CPU affinity and priority controls |
| Remote execution | `--rpc` |
| KV cache | `--cache-type-k`, `--cache-type-v` |
| Attention | `--flash-attn` |
| Speculation | `--spec-type`, including `draft-mtp`, plus draft controls |
| Server transport | `--host`, `--port`, `--parallel` |
| Prompt rendering | `--jinja` and template controls |

## Qualification limits

This receipt proves only that the parser advertises these options. It does not
prove that a particular model supports them, that the selected GPU kernels are
available, or that a placement fits memory. It does not establish numerical
correctness, throughput, cancellation behavior, or a signed production
qualification.

The next controlled llama.cpp qualification must bind a model artifact hash,
runtime binary hash, exact arguments, hardware fingerprint, observed memory,
correctness fixture, and performance receipt. It must remain separate from the
default runtime profiles until reviewed.

No signed benchmark, correctness, memory, or production qualification receipt
exists yet. Generating those receipts requires an operator-approved model
launch and an authorized signing key; this change deliberately does not perform
that launch.
