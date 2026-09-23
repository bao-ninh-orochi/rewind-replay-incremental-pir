#!/usr/bin/env bash
# One-command reproduction: run every paper-number ID's own script
# (n0-constants.sh, t1-costs.sh, f1-epoch.sh, f2-staleness.sh,
# t3-timetravel.sh, t4-incremental.sh, t5-pin-policy.sh, t6-eth.sh) at its
# own default config matrix -- the paper scale -- then report.sh, writing
# every CSV under results/ and the Markdown/LaTeX report under
# results/report/. Before each step, prints that step's expected
# wall-clock on the development machine (see REPRODUCIBILITY.md for the
# measured figures from the one full run this repository's history
# records); after each step, prints and logs its actual wall-clock to
# $RRPIR_RESULTS_DIR/reproduce-all.log.
#
# --dev runs the same nine steps at dev scale (both dev-frodo and
# dev-simple for every scale-dependent step, mirroring smoke.sh's own
# sweep) -- minutes, not hours; a fast end-to-end check of the whole
# pipeline, not a source of paper numbers.
#
# A step's failure stops this script immediately (set -e): fix the cause,
# then re-run that ONE step's own script directly (e.g.
# ./scripts/t4-incremental.sh) rather than this one from the top -- every
# CSV is append-only, so re-running the full pipeline after a partial
# success would duplicate the rows the steps before the failure already
# wrote. Starting a clean paper-scale run over: clear $RRPIR_RESULTS_DIR
# (default results/) first.
#
# Usage:
#   ./scripts/reproduce-all.sh [--dev]
#
# Examples:
#   ./scripts/reproduce-all.sh          # paper scale: hours, the only job that should be running
#   ./scripts/reproduce-all.sh --dev    # dev scale: minutes, a pipeline smoke test

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

SCALE="paper"
if [[ "${1:-}" == --dev ]]; then
    SCALE="dev"
    shift
fi
if [[ $# -gt 0 ]]; then
    die "unexpected argument: $1 (see --help)"
fi

export RRPIR_GIT_COMMIT="${RRPIR_GIT_COMMIT:-$(git_commit)}"
export RRPIR_MACHINE="${RRPIR_MACHINE:-$(machine_tag)}"
export RRPIR_RESULTS_DIR="${RRPIR_RESULTS_DIR:-$RRPIR_ROOT/results}"
mkdir -p "$RRPIR_RESULTS_DIR"
LOG_FILE="$RRPIR_RESULTS_DIR/reproduce-all.log"
: > "$LOG_FILE"

log "reproduce-all: scale=$SCALE, results -> $RRPIR_RESULTS_DIR, log -> $LOG_FILE"

# Expected wall-clock on the development machine, printed before each step
# runs so a long paper-scale step is never mistaken for a hang (every
# script also prints its own progress). Distilled from each script's own
# usage comment; REPRODUCIBILITY.md carries the measured figures from this
# repository's one recorded full run.
step_eta() {
    local id=$1
    if [[ "$SCALE" == dev ]]; then
        case "$id" in
            n0)     echo "well under a second" ;;
            report) echo "well under a second" ;;
            *)      echo "well under a second per dev-* config (two configs run)" ;;
        esac
        return
    fi
    case "$id" in
        n0)     echo "well under a second" ;;
        t1)     echo "up to a few hours across all 6 paper configs (simple-20's Setup alone is on the order of 10^12 multiply-adds)" ;;
        f1)     echo "minutes to tens of minutes (Q=1024 pays a real Answer per query, per repetition, per strategy)" ;;
        f2)     echo "tens of seconds to a few minutes across all 4 configs" ;;
        t3)     echo "well under a minute" ;;
        t4)     echo "minutes (the resize run's final rebuild is the most expensive part)" ;;
        t5)     echo "seconds" ;;
        t6)     echo "several minutes, dominated by two serial per-segment Setup calls at store-build time" ;;
        report) echo "seconds" ;;
        *)      echo "unknown" ;;
    esac
}

# Run one step, timed, with its ETA printed first and its actual wall-clock
# logged after. "$@" is the command; $1/$2 are this step's id/description.
run_step() {
    local id=$1 desc=$2
    shift 2
    log "[$id] $desc -- expected: $(step_eta "$id")"
    local start end elapsed
    start=$(date +%s)
    "$@"
    end=$(date +%s)
    elapsed=$((end - start))
    printf '%s: %dm%02ds\n' "$id" "$((elapsed / 60))" "$((elapsed % 60))" | tee -a "$LOG_FILE"
}

# Every scale-dependent step, at dev scale, runs once per dev config
# (mirroring smoke.sh's own DEV_CONFIGS sweep) so neither backend hides a
# bug behind the other; at paper scale it runs once, at that script's own
# default config matrix (already the full paper sweep for every ID).
run_scaled_step() {
    local id=$1 desc=$2 script=$3
    if [[ "$SCALE" == dev ]]; then
        local cfg
        for cfg in "${DEV_CONFIGS[@]}"; do
            run_step "$id" "$desc ($cfg)" "$script" --config "$cfg"
        done
    else
        run_step "$id" "$desc" "$script"
    fi
}

run_step "n0" "N0: analytic constants (Prop. 4.6, Sec. 9)" "$SCRIPT_DIR/n0-constants.sh"
run_scaled_step "t1" "T1: Table 1 (base scheme + staleness-update costs)" "$SCRIPT_DIR/t1-costs.sh"
run_scaled_step "f1" "F1: client work over an epoch vs. Q" "$SCRIPT_DIR/f1-epoch.sh"
run_scaled_step "f2" "F2: per-query cost vs. staleness c" "$SCRIPT_DIR/f2-staleness.sh"
run_scaled_step "t3" "T3: time travel" "$SCRIPT_DIR/t3-timetravel.sh"
run_scaled_step "t4" "T4: incremental index PIR" "$SCRIPT_DIR/t4-incremental.sh"
run_scaled_step "t5" "T5: pin policy vs. offline optimum" "$SCRIPT_DIR/t5-pin-policy.sh"
run_scaled_step "t6" "T6: eth_getBalance across history" "$SCRIPT_DIR/t6-eth.sh"
run_step "report" "report: CSVs -> results/report/{summary.md,tables.tex}" "$SCRIPT_DIR/report.sh"

ok "reproduce-all ($SCALE scale) complete -- see $LOG_FILE for per-step wall-clock, $RRPIR_RESULTS_DIR/report/summary.md for the tables"
