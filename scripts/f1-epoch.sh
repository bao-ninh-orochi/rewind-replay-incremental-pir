#!/usr/bin/env bash
# Measure client work over an epoch vs queries per epoch (paper Sec. 2.3,
# 4.5, 8.2, ID F1): patch-every-batch (prior work written directly: no F),
# the old through-F variant, deferred patch, Rewind with a fixed pin, Rewind
# with the whole-state break-even rule, and the per-cell rule BE(theta) at
# theta = n and theta = theta_time, for three workloads (uniform, a hot set
# whose cells change repeatedly, and a Zipf law over cells), at Q in
# {1,4,16,64,256,1024} plus n-1, 2n, 4n (n = the config's LWE dimension).
#
# theta_time (the measured patch/Rewind price ratio) is read from T1's
# results/t1_staleness_ops.csv (theta_time_restricted at the largest uniform
# c of this config) if that file has it and no --theta is passed; otherwise
# only theta = n runs. Run t1-costs.sh first for the second per-cell row.
#
# Default: the plan's own two configs, frodo-16 and simple-18 -- narrow with
# --config for a single one, including a dev-* config for a fast check.
# Each (workload, Q)'s queries and answers are computed once (untimed) and
# replayed by every strategy (crates/rrpir-bench's f1_epoch.rs module
# docs); the large-Q points dominate, roughly half an hour per paper
# config on a server core. dev-frodo/dev-simple finish in seconds. Extra
# flags forward to the bench, e.g. --q-values 64,256 --workloads hotset.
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

# theta_time_restricted at the largest uniform c of <config> in T1's CSV.
theta_from_t1() {
    local csv="${RRPIR_RESULTS_DIR:-$RRPIR_ROOT/results}/t1_staleness_ops.csv"
    [[ -f "$csv" ]] || return 0
    awk -F, -v cfg="$1" '
        NR==1 { for (i=1;i<=NF;i++) h[$i]=i; next }
        !("theta_time_restricted" in h) { exit }
        $h["config"]==cfg && $h["spread"]=="uniform" && $h["theta_time_restricted"] ~ /^[0-9]+$/ {
            c=$h["c"]+0; if (c>=best) { best=c; t=$h["theta_time_restricted"] } }
        END { if (t!="") print t }' "$csv"
}

has_theta=0
for a in "${EXTRA[@]+"${EXTRA[@]}"}"; do [[ "$a" == --theta ]] && has_theta=1; done

for cfg in "${CONFIGS[@]}"; do
    is_known_config "$cfg" || die "unknown config '$cfg' (known: ${ALL_CONFIGS[*]})"
    THETA_ARGS=()
    if [[ $has_theta -eq 0 ]]; then
        th="$(theta_from_t1 "$cfg")"
        if [[ -n "$th" ]]; then THETA_ARGS=(--theta "$th"); log "f1: theta_time=$th for $cfg (from T1)"; fi
    fi
    run_bench f1_epoch "--config" "$cfg" "${THETA_ARGS[@]+"${THETA_ARGS[@]}"}" "${EXTRA[@]+"${EXTRA[@]}"}"
done
