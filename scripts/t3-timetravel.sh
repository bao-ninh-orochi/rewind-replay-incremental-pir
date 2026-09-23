#!/usr/bin/env bash
# Measure the cost of time travel (paper Sec. 6, ID T3): server work/bytes
# independent of the target version, client as-of overhead vs distance to
# the pin (before and after a patched move), one-query history, and
# archive storage, at window sizes W in {64, 256, 1024}.
#
# Default: the plan's own two configs, frodo-16 and simple-18 -- narrow
# with --config for a single one, including a dev-* config for a fast
# check. Cost here scales with the window/tau, not with N, so every
# config (including dev-*) finishes in well under a minute.
#
# Usage:
#   ./scripts/t3-timetravel.sh [--config <name>] [-- extra flags forwarded to the bench]
#
# Examples:
#   ./scripts/t3-timetravel.sh --config dev-frodo   # a fraction of a second
#   ./scripts/t3-timetravel.sh --config frodo-16    # paper scale: well under a minute
#   ./scripts/t3-timetravel.sh                      # frodo-16 and simple-18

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
    run_bench t3_timetravel "--config" "$cfg" "${EXTRA[@]+"${EXTRA[@]}"}"
done
