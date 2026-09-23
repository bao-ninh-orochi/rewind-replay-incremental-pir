#!/usr/bin/env bash
# Measure client work over an epoch vs queries per epoch (paper Sec. 4.5,
# 8.2, ID F1): patch-every-batch, deferred patch, Rewind with a fixed pin,
# and Rewind with the break-even rule, at Q in {1,4,16,64,256,1024}.
#
# Default: the plan's own two configs, frodo-16 and simple-18 -- narrow with
# --config for a single one, including a dev-* config for a fast check.
# Q=1024 at a paper config is the expensive tail (crates/rrpir-bench's
# f1_epoch.rs module docs explain why: it pays a real Answer, Theta(N-hat*w),
# once per query, per repetition, per strategy) and can take several
# minutes; dev-frodo/dev-simple finish in well under a second.
#
# Usage:
#   ./scripts/f1-epoch.sh [--config <name>] [-- extra flags forwarded to the bench]
#
# Examples:
#   ./scripts/f1-epoch.sh --config dev-frodo   # seconds
#   ./scripts/f1-epoch.sh --config frodo-16    # paper scale: minutes, do not run lightly
#   ./scripts/f1-epoch.sh                      # frodo-16 and simple-18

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
    run_bench f1_epoch "--config" "$cfg" "${EXTRA[@]+"${EXTRA[@]}"}"
done
