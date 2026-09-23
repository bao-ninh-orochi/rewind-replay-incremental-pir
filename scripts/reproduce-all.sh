#!/usr/bin/env bash
# One-command reproduction: run every paper-number ID's own script
# (n0-constants.sh, t1-costs.sh, f1-epoch.sh, f2-staleness.sh,
# t3-timetravel.sh, t4-incremental.sh, t5-pin-policy.sh, t6-eth.sh) at its
# own default config matrix -- the paper scale -- then report.sh, writing
# every CSV under results/ and the Markdown/LaTeX report under
# results/report/. Before each step, prints that step's expected
# wall-clock on the development machine (see REPRODUCIBILITY.md for the
# measured figures from the one full run this repository's history
# records); after each step, prints and logs its actual wall-clock, peak
# RSS, major page faults, and vm.swapusage before/after (via
# /usr/bin/time -l/-v and scripts/lib.sh's swap_usage) to
# $RRPIR_RESULTS_DIR/reproduce-all.log. Major page faults -- pages *this*
# step's own process had to read back from disk -- are the criterion that
# says whether its timed columns were corrupted by paging (this
# repository's history includes exactly that at paper scale; see
# REPRODUCIBILITY.md's memory notes); a step whose major faults exceed
# $MAJOR_FAULTS_WARN gets an explicit warning. Global vm.swapusage is
# logged too, for context, but is *not* the judging criterion by itself:
# it also grows when macOS pages out unrelated idle applications to make
# room, which touches none of this step's own memory or timing. Because
# /usr/bin/time cannot separate its own report from the wrapped command's stderr, that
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

# A step's own major page faults (ru_majflt: pages *this* process had to
# read back from disk) past this count gets an explicit WARNING -- unlike
# global vm.swapusage (still logged, for context), which also grows when
# macOS pages out unrelated idle applications to make room, touching none
# of this step's own memory or timing. "Well under 1000" is normal; this
# threshold is deliberately generous (a trip-wire for a human to look
# closer, not a hard correctness bound) -- see REPRODUCIBILITY.md's memory
# notes for what a genuinely corrupted step looked like.
MAJOR_FAULTS_WARN=1000

# Run one step, timed, with its ETA printed first, and its actual
# wall-clock, peak RSS, major page faults, and vm.swapusage before/after
# logged after. "$@" is the command; $1/$2 are this step's id/description.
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
        echo "[$id] major page faults: ${MAJOR_PAGE_FAULTS}"
        echo "[$id] vm.swapusage after:  $swap_after (context only -- see the major-page-fault warning, if any, for whether THIS step paged)"
        printf '%s: %dm%02ds\n' "$id" "$((elapsed / 60))" "$((elapsed % 60))"
    } | tee -a "$LOG_FILE"
    major_faults_warning "$id" "$MAJOR_PAGE_FAULTS"
    if [[ $rc -ne 0 ]]; then
        die "[$id] failed (exit $rc) -- see $LOG_FILE"
    fi
}

# Warns if a step's own major page faults exceed $MAJOR_FAULTS_WARN. A
# no-op if the count could not be determined (never a reason to fail).
major_faults_warning() {
    local id=$1 faults=$2
    if [[ "$faults" == "unknown" ]]; then
        return 0
    fi
    if [[ "$faults" -gt "$MAJOR_FAULTS_WARN" ]]; then
        warn "[$id] ${faults} major page faults (pages read back from disk) -- this step's own" \
             "footprint did not fit in memory during the run; its timed columns should not be" \
             "trusted as measured. Reduce this bench's memory (see REPRODUCIBILITY.md's memory" \
             "notes) and re-run this step alone."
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
