#!/usr/bin/env bash
# Run the real-trace workload (ID T7) on an ETHDIFF1 balance-change trace
# (docs/t7-trace.md): ops mode (all pin policies and both optima, pure
# counting, full scale), clock mode (the real client, paper config) and the
# archive measurements.
#
# The trace is not in the repository. Point RRPIR_ETH_TRACE at it (the week:
# trace-week.bin, the day: trace-day.bin) or pass --trace. If neither is
# given, or the file does not exist, the bench falls back to its small
# generated dev trace (and says so): the rows are then dev data, not a
# measurement of the real trace -- the script warns.
#
# Default (no --config): ops mode on frodo-16 and simple-18 (the config only
# selects the scheme and n here; N and the layout come from the trace),
# which finishes in seconds to a few minutes and needs about 1 GiB for the
# week (about 180 MiB for the day). The real-client modes build a real server
# at the paper config (account id mod N), so they are opt-in:
#   --mode clock    client seconds per simulated day, per strategy and Q
#                   (first --clock-days days, Q capped by --clock-q-cap, default
#                   1000/day, so a run stays under about 30 minutes per config)
#   --mode archive  version-archive bytes, index size and as-of latency at
#                   windows of 1 hour / 1 day / 1 week of blocks
#   --mode real     clock then archive
#   --mode all      ops, clock and archive in one invocation
#
# Usage:
#   ./scripts/t7-trace.sh [--config <name>] [--mode ops|clock|archive|real|all]
#                         [--trace <path>] [-- extra flags forwarded to the bench]
#
# Time prices for the time-triple columns and the second theta of the
# per-cell rule are forwarded flags, e.g.
#   -- --price-rewind-ns 2.5 --price-settle-ns 250 --price-maintain-ns 30
# (measure them with t1-costs.sh: Rewind and patch ns per cell). The
# whole-state optimum is O(T^2): it runs on the day trace (about 2 minutes
# per price triple and Q) and is skipped on the week unless
# --opt-dp-limit is raised.
#
# Examples:
#   ./scripts/t7-trace.sh --config dev-frodo                       # dev trace, all modes, seconds
#   RRPIR_ETH_TRACE=~/traces/trace-day.bin ./scripts/t7-trace.sh   # ops mode on the real day
#   RRPIR_ETH_TRACE=~/traces/trace-week.bin ./scripts/t7-trace.sh --mode all --config simple-18

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

CONFIGS=(frodo-16 simple-18)
MODE=""
TRACE="${RRPIR_ETH_TRACE:-}"
EXTRA=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --config) CONFIGS=("$2"); shift 2 ;;
        --mode)   MODE="$2"; shift 2 ;;
        --trace)  TRACE="$2"; shift 2 ;;
        --)       shift; EXTRA=("$@"); break ;;
        *)        EXTRA+=("$1"); shift ;;
    esac
done

TRACE_ARGS=()
if [[ -n "$TRACE" && -f "$TRACE" ]]; then
    TRACE_ARGS=(--trace "$TRACE")
    log "t7: trace $TRACE"
else
    warn "t7: no trace file (RRPIR_ETH_TRACE='${TRACE}'); using the generated dev trace -- these rows are NOT the real workload"
fi
MODES=("$MODE")                       # "" = the bench's own default
[[ "$MODE" == real ]] && MODES=(clock archive)

for cfg in "${CONFIGS[@]}"; do
    is_known_config "$cfg" || die "unknown config '$cfg' (known: ${ALL_CONFIGS[*]})"
    for m in "${MODES[@]}"; do
        MODE_ARGS=()
        [[ -n "$m" ]] && MODE_ARGS=(--mode "$m")
        run_bench t7_trace "--config" "$cfg" \
            "${TRACE_ARGS[@]+"${TRACE_ARGS[@]}"}" "${MODE_ARGS[@]+"${MODE_ARGS[@]}"}" \
            "${EXTRA[@]+"${EXTRA[@]}"}"
    done
done
