#!/usr/bin/env bash
# Measure incremental insert/update/delete throughput, the amortized cost
# of resizing by doubling, and growth without a new hint (paper Sec. 5, ID
# T4): op-kind throughput at 90% fill, a resizing run growing capacity 16x,
# and an append-rows growth run.
#
# Default: the plan's own two configs, frodo-16 and simple-18 -- narrow
# with --config for a single one, including a dev-* config for a fast
# check. The resizing run's own capacity is independent of --config's N
# (crates/rrpir-bench's t4_incremental.rs module docs explain why) and, at
# a paper config, culminates in a fixed N=2^18 regardless of which one --
# its final rebuild is the most expensive thing this bench does and can
# take real minutes; dev-frodo/dev-simple finish in seconds.
#
# Usage:
#   ./scripts/t4-incremental.sh [--config <name>] [-- extra flags forwarded to the bench]
#
# Examples:
#   ./scripts/t4-incremental.sh --config dev-frodo   # seconds
#   ./scripts/t4-incremental.sh --config frodo-16    # paper scale: minutes, do not run lightly
#   ./scripts/t4-incremental.sh                      # frodo-16 and simple-18

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

CONFIGS=(frodo-16 simple-18)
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
    run_bench t4_incremental "--config" "$cfg" "${EXTRA[@]+"${EXTRA[@]}"}"
done
