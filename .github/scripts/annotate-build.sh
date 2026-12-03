#!/usr/bin/env bash
# Surface a bounded compile-log tail in public CI annotations, preserving failure.
# Use only for build commands, never runtime/signer commands containing secrets.
set -uo pipefail

log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT

CARGO_TERM_COLOR=never "$@" 2>&1 | tee "$log"
statuses=("${PIPESTATUS[@]}")
if (( statuses[0] != 0 )); then
  # Keep compiler failures visible within GitHub's annotation size limit and
  # avoid copying verbose dependency environment dumps into public annotations.
  message=$(grep -Ei 'error|fatal|unsupported|panicked|not found|cannot|failed' "$log" | tail -n 12 | cut -c 1-240)
  if [[ -z "$message" ]]; then
    message="Build command failed with exit status ${statuses[0]}; see job log."
  fi
  message=${message//%/%25}
  message=${message//$'\r'/%0D}
  message=${message//$'\n'/%0A}
  printf '::error title=Compiler diagnostics::%s\n' "$message"
  exit "${statuses[0]}"
fi
exit "${statuses[1]}"
