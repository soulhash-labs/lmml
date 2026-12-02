# Colibri Source Audit

Status: read-only discovery evidence. No Colibri build, model download, or
engine launch was performed for this audit.

## Pin

- Repository: <https://github.com/JustVugg/colibri>
- Audited revision: `e479104ae01bdc40ce81e675299b1d230891b321`
- Audit date: 2026-12-02
- License observed in the checkout: Apache-2.0, with separate third-party
  notices that must remain part of any mirrored distribution.

The revision is the source identity for future qualification. README claims,
benchmark tables, and issue reports are external evidence until LMML reproduces
them on a named host with a pinned model and fixture.

## Findings

### Execution model

Colibri is a C-based family of model engines. The checkout contains a CPU path,
Vulkan support for compatible GPUs, CUDA support for NVIDIA, model-specific
engines, expert stores, and tooling for model preparation and setup. The
repository includes Kimi K3 and Qwen3.8-related engine paths, but the presence
of source files does not qualify those paths for LMML scheduling.

The source launcher and setup flow expose a persistent server mode and an
OpenAI-compatible gateway. The audited setup defaults to loopback and port
8000, but configuration can change the host. LMML must therefore verify the
effective socket after startup and must not treat a configured loopback value as
enforcement.

The checkout also includes an MCP server and durable setup/state/log paths. Any
adapter must keep those surfaces behind LMML leases and must isolate model,
cache, and session state per authority principal.

### Residency and expert streaming

The documented execution model keeps dense state in host memory, reads routed
experts from storage, and may retain hot experts in a GPU tier. The source and
GPU documentation expose controls for GPU expert capacity, host release, and
runtime repinning. These controls map to a Colibri-specific placement extension,
not to the generic CMIO contract and not to llama.cpp flags.

The source describes CUDA and Vulkan GPU paths. It also documents HIP/ROCm
build material, but this audit does not establish a Linux ROCm qualification for
LMML, a target-specific kernel receipt, or compatibility with the current LMML
Prism attestation. Those require a separate build and hardware evidence.

### Correctness boundary

The audited GPU documentation warns that CPU and GPU expert kernels can sum in
different orders. Mixed residency can therefore produce non-bit-identical
outputs and can change a greedy token near a decision boundary. This is a
blocking qualification concern for any correctness-sensitive workload.

Colibri qualification must include:

1. CPU reference logits and token outputs.
2. The exact mixed-placement configuration under test.
3. A declared numerical tolerance and greedy-token policy.
4. A fixture hash, model hash, engine hash, and effective-placement receipt.
5. Separate performance evidence; speed cannot waive a failed correctness gate.

### Artifact and preparation boundary

The setup and conversion tooling can download, prepare, convert, or stage model
material. LMML must not invoke that flow as an opaque installer. A future
adapter must record the original artifact hash, every preparation input/output,
the preparation command or script hash, the Colibri revision, the model
directory, and any draft/MTP artifact. The original artifact remains immutable
and independently addressable.

### API and supervision boundary

The repository provides OpenAI-style endpoints and an MCP control surface, but
compatibility is not established by naming alone. Before adapter qualification,
test `/v1/models`, chat completions, streaming framing, usage fields, errors,
tool calls, cancellation, model identifiers, and context-limit failures against
LMML's gateway contract.

The sidecar must use the existing supervised-process boundary. It must clear or
allowlist the environment, restrict filesystem and network access, verify the
child's effective bind address, monitor post-readiness exit, and terminate the
process group on cancellation or lease revocation.

## Qualification classification

| Capability | Classification | Evidence required for promotion |
|---|---|---|
| CPU execution | Discovered | Host-specific smoke and correctness receipt |
| Vulkan execution | Discovered | Device, model, kernel, and mixed-placement receipt |
| NVIDIA CUDA execution | Discovered | CUDA library and architecture verification plus benchmark |
| Linux HIP/ROCm execution | Unqualified | LMML-specific target and kernel evidence |
| OpenAI-compatible gateway | Unqualified | Full conformance and cancellation suite |
| Persistent context reuse | Unqualified | Isolation, revocation, and deletion tests |
| Kimi K3 execution | Source path present | Strict checkpoint, missing-expert, and numerical fixtures |
| Qwen3.8 execution | Source path present | Exact model artifact and host qualification |

No capability in this table is eligible for automatic LMML scheduling from this
audit alone. The backend remains disabled and inspection-only.

## Reusable evidence for LMML

- Per-model engine selection and model-family registry concepts.
- CPU, GPU, RAM, disk, and backend preflight reporting.
- Expert-store and cache telemetry concepts.
- OpenAI/MCP protocol surfaces that can be tested behind an LMML gateway.
- Kimi and Qwen model-specific paths that may inform, but do not replace, the
  existing WASTE/Kimi integration boundary.

## Required next steps

1. Freeze the source revision and record its full source-tree hash in a managed
   backend manifest.
2. Review model licences and third-party notices for each selected artifact.
3. Build an isolated sidecar without downloading a model, then verify process,
   environment, socket, cancellation, and descendant cleanup behavior.
4. Add API conformance fixtures using a stub backend before a real model run.
5. Qualify one small, approved model on one named host with CPU reference
   comparison before testing large Kimi or Qwen artifacts.
6. Preserve strict Kimi checkpoint validation, missing-expert rejection, and
   numerical reference fixtures from the Kimi campaign; no checked-in LMML
   implementation currently demonstrates those gates.

## References

- [Colibri repository at the audited revision](https://github.com/JustVugg/colibri/tree/e479104ae01bdc40ce81e675299b1d230891b321)
- [Colibri GPU backend notes](https://github.com/JustVugg/colibri/blob/e479104ae01bdc40ce81e675299b1d230891b321/GPU_BACKENDS.md)
- [Colibri MCP server documentation](https://github.com/JustVugg/colibri/blob/e479104ae01bdc40ce81e675299b1d230891b321/docs/MCP_SERVER.md)
