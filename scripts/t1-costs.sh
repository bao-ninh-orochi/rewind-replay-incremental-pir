#!/usr/bin/env bash
# Measure Table 1 (paper Sec. 8.1, ID T1): both the base-scheme costs
# (t1_lwe_ops -- Setup/Query/Answer/Recover) and the staleness-update costs
# (t1_staleness_ops -- DBMutation/Rewind/Replay/patch; not yet implemented,
# see docs/paper-numbers.md), both LWE backends.
#
# Default: every non-dev paper config in
# crates/rrpir-bench/src/configs.rs's registry (frodo-16, frodo-18,
# simple-18, simple-20, frodo-16-32B, simple-20-32B) -- the larger ones take
# minutes to hours and gigabytes of memory (simple-20's Setup alone is on
# the order of 10^12 multiply-adds); narrow with --config to run just one,
# including a dev-* config for a fast check.
#
# Usage:
#   ./scripts/t1-costs.sh [--config <name>] [-- extra flags forwarded to the bench]
#
# Examples:
#   ./scripts/t1-costs.sh --config dev-frodo     # seconds
#   ./scripts/t1-costs.sh --config simple-20     # paper scale: slow, do not run lightly
#   ./scripts/t1-costs.sh                        # every paper config

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

CONFIGS=("${PAPER_CONFIGS[@]}")
EXTRA=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --config) CONFIGS=("$2"); shift 2 ;;
        --)       shift; EXTRA=("$@"); break ;;
        *)        EXTRA+=("$1"); shift ;;
    esac
done

for cfg in "${CONFIGS[@]}"; do
    is_known_config "$cfg" || die "unknown config '$cfg' (known: ${ALL_CONFIGS[*]})"
    run_bench t1_lwe_ops "--config" "$cfg" "${EXTRA[@]+"${EXTRA[@]}"}"
    run_bench t1_staleness_ops "--config" "$cfg" "${EXTRA[@]+"${EXTRA[@]}"}"
done
