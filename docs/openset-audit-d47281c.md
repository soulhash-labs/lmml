# OpenSet-LLM Source Audit

## Status

Inspection only. LMML has not downloaded, prepared, launched, or qualified an
OpenSet model. The pinned source is not enabled for routing or LAN capability
advertisement.

## Pinned source

- Repository: <https://github.com/opensetlabs/openset-llm>
- Audited commit: `d47281c2c63a0c95e807def18d93d6279da15aca`
- Commit subject: `Changelog: installer refuses a download that is not a model file (#150)`
- Commit date: `2026-11-28T15:04:21+05:30`
- Local checkout: `/home/angelo/repos/openset-llm`

The checkout was inspected as source. No release tarball, model weights, or
prepared artifact was admitted into LMML.

## Findings

### Engine and model preparation

`install.sh` can build or fetch a PrismML llama.cpp-derived engine. By default
it downloads a Bonsai base GGUF and a separate Qwen3.8 MTP GGUF, then runs
`scripts/graft_mtp.py` to write a prepared `model.gguf`. The script removes the
base and MTP inputs after grafting unless the operator preserves them outside
the installer directory. `--no-mtp` skips this preparation path.

This is a derived-artifact transformation, not a normal model download. A
managed adapter must preserve the original input, record every input and output
hash, retain the graft script and engine revisions, and make the prepared file
content-addressed before it can be used.

### Runtime behavior

`serve` launches the prepared `models/model.gguf`, enables native MTP by
default when the MTP marker is present, and exposes an OpenAI-compatible HTTP
server. It accepts `--host` and `--port`; the default is loopback on port 8080.
It also manages persistent resume state below the OpenSet installation prefix.

LMML must therefore verify the effective socket after startup, allocate a
private working and cache directory, reject wildcard/LAN binding, and expose
the process only through the LMML gateway. The OpenSet launcher cannot be
treated as an interchangeable `llama-server` command.

### Supply-chain and operational risks

- The upstream installer performs network downloads and may install build or
  Python dependencies.
- The preparation step changes the model file and has a peak disk requirement
  larger than the final prepared artifact.
- The engine, preparation script, base model, MTP artifact, and final GGUF need
  separate identities and hashes.
- Persistent context state is prompt-derived data and requires principal-scoped
  storage, retention, and deletion controls.
- Published performance figures are external claims. They are not LMML
  qualification evidence for Lenovo M920 or any other target node.
- OpenAI-compatible endpoint names do not establish conformance for streaming,
  cancellation, tools, usage accounting, or context-limit errors.

## Qualification decision

`RuntimeQualification::InspectionOnly` remains the only permitted state for
OpenSet. The source audit supports the generic sidecar and artifact-lineage
work, but does not authorize model preparation, scheduler selection, direct
client access, or production traffic.

## Required next evidence

1. Pin and hash a reviewed OpenSet release or reproducible source build.
2. Prepare a test artifact in a private staging directory while retaining the
   original and MTP inputs.
3. Verify GGUF metadata, preparation lineage, and engine/model compatibility.
4. Run sidecar bind, API, SSE, cancellation, cache-isolation, and gateway tests.
5. Benchmark and record CPU/RAM/ISA results on the target Lenovo M920 node.
6. Issue a signed qualification receipt only after all correctness and
   performance gates pass.
