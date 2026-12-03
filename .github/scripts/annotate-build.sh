#!/usr/bin/env bash
# Surface a bounded compile-log tail in public CI annotations, preserving failure.
# Use only for build commands, never runtime/signer commands containing secrets.
set -uo pipefail

log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT

"$@" 2>&1 | tee "$log"
statuses=("${PIPESTATUS[@]}")
if (( statuses[0] != 0 )); then
  message=$(tail -n 50 "$log")
  message=${message//%/%25}
  message=${message//$'\r'/%0D}
  message=${message//$'\n'/%0A}
  printf '::error title=Compiler diagnostics::%s\n' "$message"
  exit "${statuses[0]}"
fi
exit "${statuses[1]}"
