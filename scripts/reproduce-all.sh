#!/usr/bin/env bash
# One-command reproduction: run every paper-number ID's own script
# (n0-constants.sh, t1-costs.sh, f1-epoch.sh, f2-staleness.sh,
# t3-timetravel.sh, t4-incremental.sh, t5-pin-policy.sh, t6-eth.sh,
# t7-trace.sh, build-variants.sh) at its
# own default config matrix -- the paper scale -- then report.sh, writing
# every CSV under results/ and the Markdown/LaTeX report under
# results/report/. Before each step, prints that step's expected
# wall-clock on the development machine (see REPRODUCIBILITY.md for the
# measured figures from the one full run this repository's history
# records); after each step, prints and logs its actual wall-clock, peak
# RSS, major page faults, vm.swapusage before/after, and (Darwin only) the
# delta in vm_stat's global "Decompressions" counter (via /usr/bin/time
# -l/-v and scripts/lib.sh's swap_usage/vm_decompressions) to
# $RRPIR_RESULTS_DIR/reproduce-all.log. Major page faults -- pages *this*
# step's own process had to read back from disk -- are the Linux
# validation criterion: they say whether its timed columns were corrupted
# by paging (this repository's history includes exactly that at paper
# scale; see REPRODUCIBILITY.md's memory notes); a step whose major faults
# exceed $MAJOR_FAULTS_WARN gets an explicit warning. On macOS, major
# faults alone are not enough: the memory compressor can decompress a page
# back into RAM without ever touching disk, so a step can thrash the
# compressor with major faults staying near zero (S8 finding F-A1;
# REPRODUCIBILITY.md has the numbers) -- so this step's own decompression
# delta is also checked, against a threshold scaled to this step's own
# peak RSS, and warned on past it. Global vm.swapusage is logged too, for
# context, but is *not* a judging criterion by itself: it also grows when
# macOS pages out unrelated idle applications to make room, which touches
# none of this step's own memory or timing. Because
# /usr/bin/time cannot separate its own report from the wrapped command's stderr, that
# report (only) is deferred to the log file rather than echoed live; the
# command's own stdout/stderr otherwise stream through exactly as before.
#
# --dev runs the same steps (t7real is paper-scale only: at dev scale the t7 step
# already runs every mode) at dev scale (both dev-frodo and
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
# --skip <ids> (comma-separated step ids: n0,t1,f1,f2,t3,t4,t5,t6,t7,t7real,builds,report)
# leaves those steps out, e.g. --skip t6 when the eth_getBalance
# application is measured elsewhere. The T7 step needs the real trace: set
# RRPIR_ETH_TRACE to an ETHDIFF1 file (docs/t7-trace.md); without it the step
# runs on the small generated dev trace and warns that its rows are not the
# real workload (use --skip t7 to leave it out).
#
# Usage:
#   ./scripts/reproduce-all.sh [--dev] [--skip <ids>]
#
# Examples:
#   ./scripts/reproduce-all.sh              # paper scale: hours, the only job that should be running
#   ./scripts/reproduce-all.sh --dev        # dev scale: minutes, a pipeline smoke test
#   ./scripts/reproduce-all.sh --skip t6    # paper scale, without T6

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

SCALE="paper"
SKIP=","
while [[ $# -gt 0 ]]; do
    case "$1" in
        --dev)  SCALE="dev"; shift ;;
        --skip) [[ $# -ge 2 ]] || die "--skip needs a comma-separated list of step ids"
                SKIP=",$2,"; shift 2 ;;
        *)      die "unexpected argument: $1 (see --help)" ;;
    esac
done
is_skipped() { [[ "$SKIP" == *",$1,"* ]]; }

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
        t1)     echo "about 15 minutes across all 6 paper configs on a 16-vCPU cloud VM (13 min measured on the previous recorded run; simple-20's Setup alone is on the order of 10^12 multiply-adds; the lazy-form columns add a little)" ;;
        f1)     echo "about 2 to 2.5 hours for two configs (an estimate: 52 min was measured with 4 strategies, 2 workloads and one precompute pass; now 7 strategies, 3 workloads and a second precompute pass for the direct eager patcher)" ;;
        f2)     echo "a few minutes across all 4 configs (1 min measured)" ;;
        t3)     echo "a few minutes (windows up to W=4096; 2 min measured)" ;;
        t4)     echo "about 5 minutes (4 min measured; the resize run's final rebuild is the most expensive part)" ;;
        t5)     echo "seconds (pure counting; the whole-state optimum is O(T^2) over about 4n events per trace)" ;;
        t6)     echo "several minutes, dominated by two serial per-segment Setup calls at store-build time" ;;
        t7)     echo "ops mode only (clock and archive are opt-in, scripts/t7-trace.sh --mode): seconds on the real day trace without the whole-state optimum, about 5 s and 1 GiB per config on the week; the O(T^2) whole-state optimum adds about 2 minutes per price triple and Q on the day" ;;
        t7real) echo "clock and archive modes on frodo-16 and simple-18; an estimate of about 15 to 30 minutes per config (basis: per Q, two untimed passes of 7,200 blocks through a real server plus Q Query/Answer pairs at about 0.05 s each, then five timed simulations; the archive replays a week, 50,400 blocks, at about 5 ms per block); needs RRPIR_ETH_TRACE, and up to about 8 GiB for the week's index" ;;
        builds) echo "about an hour on an x86-64 cloud VM with AVX-512 (three from-scratch builds, a few minutes each, then T1 and F2 per build on frodo-16, simple-18 and the two cache-resident dev shapes, an estimated 15 minutes per build); the v3/v4 builds are skipped where the CPU lacks them, and on non-x86 hosts only the baseline build runs" ;;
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

# A step's own vm_stat decompression delta (Darwin only) past
# max($DECOMPRESSIONS_WARN_FLOOR, peak_RSS_pages/10) gets an explicit
# WARNING: a tenth of the step's own peak RSS passed through the memory
# compressor, on top of a flat floor that keeps this quiet on an idle
# machine (background compressor activity runs about 600 decompressions/
# minute even with nothing else running -- S8's own measurement). See
# REPRODUCIBILITY.md's memory notes for the incident this threshold formula
# comes from.
DECOMPRESSIONS_WARN_FLOOR=10000

# Run one step, timed, with its ETA printed first, and its actual
# wall-clock, peak RSS, major page faults, vm.swapusage before/after, and
# (Darwin only) vm_stat decompression delta logged after. "$@" is the
# command; $1/$2 are this step's id/description.
run_step() {
    local id=$1 desc=$2
    shift 2
    if is_skipped "$id"; then
        log "[$id] $desc -- skipped (--skip)"
        echo "[$id] skipped (--skip)" >> "$LOG_FILE"
        return 0
    fi
    log "[$id] $desc -- expected: $(step_eta "$id")"
    local swap_before swap_after start end elapsed rc
    local decompressions_before decompressions_after decompressions_delta
    swap_before="$(swap_usage)"
    decompressions_before="$(vm_decompressions)"
    echo "[$id] vm.swapusage before: $swap_before" | tee -a "$LOG_FILE"
    start=$(date +%s)
    set +e
    run_timed_capturing_rss "$LOG_FILE" "$@"
    rc=$?
    set -e
    end=$(date +%s)
    elapsed=$((end - start))
    swap_after="$(swap_usage)"
    decompressions_after="$(vm_decompressions)"
    decompressions_delta="unknown"
    if [[ "$decompressions_before" != "unknown" && "$decompressions_after" != "unknown" ]]; then
        decompressions_delta=$((decompressions_after - decompressions_before))
    fi
    {
        echo "[$id] peak RSS: ${PEAK_RSS_MIB} MiB"
        echo "[$id] major page faults: ${MAJOR_PAGE_FAULTS}"
        echo "[$id] vm.swapusage after:  $swap_after (context only -- see the major-page-fault warning, if any, for whether THIS step paged)"
        echo "[$id] vm_stat decompressions: +${decompressions_delta} (before=$decompressions_before after=$decompressions_after; Darwin only, see REPRODUCIBILITY.md)"
        printf '%s: %dm%02ds\n' "$id" "$((elapsed / 60))" "$((elapsed % 60))"
    } | tee -a "$LOG_FILE"
    major_faults_warning "$id" "$MAJOR_PAGE_FAULTS"
    decompressions_warning "$id" "$decompressions_delta"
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

# Warns if a step's own vm_stat decompression delta exceeds
# max($DECOMPRESSIONS_WARN_FLOOR, peak_RSS_pages/10) -- the macOS half of
# validation (REPRODUCIBILITY.md's "How a run is validated"): major faults
# alone are blind to the memory compressor, which decompresses a page back
# into RAM without ever touching disk. A no-op if the delta, or the page
# size needed to scale the threshold to this step's own peak RSS, could not
# be determined (Darwin only; never a reason to fail).
decompressions_warning() {
    local id=$1 delta=$2
    if [[ "$delta" == "unknown" ]]; then
        return 0
    fi
    local page_size threshold peak_rss_pages
    page_size="$(vm_page_size)"
    threshold=$DECOMPRESSIONS_WARN_FLOOR
    if [[ "$page_size" != "unknown" && "$PEAK_RSS_MIB" != "unknown" ]]; then
        peak_rss_pages=$(( PEAK_RSS_MIB * 1048576 / page_size ))
        if (( peak_rss_pages / 10 > threshold )); then
            threshold=$(( peak_rss_pages / 10 ))
        fi
    fi
    if (( delta > threshold )); then
        warn "[$id] ${delta} pages decompressed by the memory compressor (threshold ${threshold}) --" \
             "this step's own footprint likely did not fit in RAM even though major faults stayed" \
             "low: macOS decompresses pages without a major fault (REPRODUCIBILITY.md's 'How a run" \
             "is validated'). Its timed columns should not be trusted as measured; reduce this" \
             "bench's memory and re-run this step alone."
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
run_scaled_step "t7" "T7: real-trace workload (ops mode; RRPIR_ETH_TRACE)" "$SCRIPT_DIR/t7-trace.sh"
if [[ "$SCALE" == paper ]]; then
    run_step "t7real" "T7: real-client modes (clock, archive; RRPIR_ETH_TRACE)" "$SCRIPT_DIR/t7-trace.sh" --mode real
fi
run_scaled_step "builds" "T1 builds: patch/Rewind/lazy/Answer under SSE2, AVX2 and AVX-512 builds" "$SCRIPT_DIR/build-variants.sh"
run_step "report" "report: CSVs -> results/report/{summary.md,tables.tex}" "$SCRIPT_DIR/report.sh"

ok "reproduce-all ($SCALE scale) complete -- see $LOG_FILE for per-step wall-clock, $RRPIR_RESULTS_DIR/report/summary.md for the tables"
