#!/usr/bin/env bash
# One-command reproduction: run every paper-number ID's own script
# (n0-constants.sh, t1-costs.sh, f1-epoch.sh, f2-staleness.sh,
# t3-timetravel.sh, t4-incremental.sh, t5-pin-policy.sh, t6-eth.sh) at its
# own default config matrix -- the paper scale -- then report.sh, writing
# every CSV under results/ and the Markdown/LaTeX report under
# results/report/. Before each step, prints that step's expected
# wall-clock on the development machine (see REPRODUCIBILITY.md for the
# measured figures from the one full run this repository's history
# records); after each step, prints and logs its actual wall-clock,
# vm.swapusage before and after (macOS; best-effort on other platforms, see
# scripts/lib.sh's swap_usage), and peak RSS (via /usr/bin/time -l/-v) to
# $RRPIR_RESULTS_DIR/reproduce-all.log -- a step whose measured operation
# does not fit in memory pages to disk, which invalidates its own timed
# columns (this repository's history includes exactly that at paper scale;
# see REPRODUCIBILITY.md's memory notes). A step whose swap grows by more
# than $SWAP_GROWTH_WARN_MB gets an explicit warning. Because /usr/bin/time
# cannot separate its own report from the wrapped command's stderr, that
# report (only) is deferred to the log file rather than echoed live; the
# command's own stdout/stderr otherwise stream through exactly as before.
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

# Swap growth past this many MB, over one step, gets an explicit WARNING
# line in the log (a step's timed columns may be corrupted by paging --
# this repository's own history includes exactly that; see
# REPRODUCIBILITY.md). A trip-wire for a human to notice, not itself proof
# either way: check the actual before/after figures this step logged.
SWAP_GROWTH_WARN_MB=300

# Run one step, timed, with its ETA printed first, and its actual
# wall-clock, peak RSS, and vm.swapusage before/after logged after. "$@" is
# the command; $1/$2 are this step's id/description.
run_step() {
    local id=$1 desc=$2
    shift 2
    log "[$id] $desc -- expected: $(step_eta "$id")"
    local swap_before swap_after start end elapsed rc
    swap_before="$(swap_usage)"
    echo "[$id] vm.swapusage before: $swap_before" | tee -a "$LOG_FILE"
    start=$(date +%s)
    set +e
    run_timed_capturing_rss "$LOG_FILE" "$@"
    rc=$?
    set -e
    end=$(date +%s)
    elapsed=$((end - start))
    swap_after="$(swap_usage)"
    {
        echo "[$id] peak RSS: ${PEAK_RSS_MIB} MiB"
        echo "[$id] vm.swapusage after:  $swap_after"
        printf '%s: %dm%02ds\n' "$id" "$((elapsed / 60))" "$((elapsed % 60))"
    } | tee -a "$LOG_FILE"
    swap_growth_warning "$id" "$swap_before" "$swap_after"
    if [[ $rc -ne 0 ]]; then
        die "[$id] failed (exit $rc) -- see $LOG_FILE"
    fi
}

# Parses "used = <N>.<NN>M" out of a swap_usage() string (macOS's own
# format; a no-op, silently, on any other format -- best-effort, never a
# reason to fail the run) and warns if it grew by more than
# $SWAP_GROWTH_WARN_MB between two readings.
swap_growth_warning() {
    local id=$1 before=$2 after=$3
    local before_mb after_mb
    before_mb="$(echo "$before" | sed -n 's/.*used = \([0-9.]*\)M.*/\1/p')"
    after_mb="$(echo "$after" | sed -n 's/.*used = \([0-9.]*\)M.*/\1/p')"
    if [[ -z "$before_mb" || -z "$after_mb" ]]; then
        return 0
    fi
    local grown
    grown="$(awk -v b="$before_mb" -v a="$after_mb" 'BEGIN{printf "%d", a-b}')"
    if [[ "$grown" -gt "$SWAP_GROWTH_WARN_MB" ]]; then
        warn "[$id] vm.swapusage grew by ${grown} MB during this step -- this step's timed" \
             "columns may be corrupted by paging; see REPRODUCIBILITY.md's memory notes" \
             "before trusting them, and consider re-running this step alone on a quieter machine."
    fi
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
