#!/usr/bin/env bash
# Measure the per-query client cost curve vs staleness c (paper Sec. 8.1,
# ID F2): Query, restricted/full Rewind, Recover, Replay across a log-spaced
# grid of c from 0 to min(8*n*w, N-hat*w), both change spreads.
#
# Default: the plan's own four configs (frodo-16, simple-18, frodo-16-32B,
# simple-20-32B) -- narrow with --config for a single one, including a
# dev-* config for a fast check.
#
# Usage:
#   ./scripts/f2-staleness.sh [--config <name>] [-- extra flags forwarded to the bench]
#
# Examples:
#   ./scripts/f2-staleness.sh --config dev-frodo   # seconds
#   ./scripts/f2-staleness.sh --config frodo-16    # paper scale: tens of seconds
#   ./scripts/f2-staleness.sh                      # all four F2 configs

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

CONFIGS=(frodo-16 simple-18 frodo-16-32B simple-20-32B)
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
    run_bench f2_staleness_curve "--config" "$cfg" "${EXTRA[@]+"${EXTRA[@]}"}"
done
