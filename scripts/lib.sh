#!/usr/bin/env bash
# Shared helpers for the rrpir-bench scripts (bench.sh, smoke.sh,
# n0-constants.sh, t1-costs.sh, machine-info.sh). Sourced, never executed
# directly.
#
# Targets bash 3.2 (the macOS system bash): no associative arrays, no
# namerefs.

# Workspace root = parent of the dir holding this file (scripts/).
RRPIR_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# ── Logging ─────────────────────────────────────────────────────────────────
if [[ -t 1 ]]; then
    C_BLUE=$'\033[34m'; C_GREEN=$'\033[32m'; C_YELLOW=$'\033[33m'; C_RESET=$'\033[0m'
else
    C_BLUE=''; C_GREEN=''; C_YELLOW=''; C_RESET=''
fi
log()  { echo "${C_BLUE}>${C_RESET} $*"; }
ok()   { echo "${C_GREEN}OK${C_RESET} $*"; }
warn() { echo "${C_YELLOW}!${C_RESET} $*" >&2; }
die()  { echo "${C_YELLOW}error:${C_RESET} $*" >&2; exit 1; }

# ── Paper config registry ────────────────────────────────────────────────────
# Names only. Every shape (num_records/record_bits/pb/w/ell/rho/omega) lives
# solely in crates/rrpir-bench/src/configs.rs's PAPER_CONFIGS, derived through
# rrpir_lwe::index_pir_params -- scripts validate/iterate config *names* and
# never duplicate a shape.
PAPER_CONFIGS=(frodo-16 frodo-18 simple-18 simple-20 frodo-16-32B simple-20-32B)
DEV_CONFIGS=(dev-frodo dev-simple)
ALL_CONFIGS=("${PAPER_CONFIGS[@]}" "${DEV_CONFIGS[@]}")

is_known_config() {
    local x=$1 e
    for e in "${ALL_CONFIGS[@]}"; do [[ "$e" == "$x" ]] && return 0; done
    return 1
}

# ── Bench target registry ────────────────────────────────────────────────────
# Mirrors crates/rrpir-bench/Cargo.toml's [[bench]] list. A target with no
# measurement code yet still runs: it prints "<bench>: not implemented yet"
# and exits 0 (rrpir_bench::cli::run_stub).
ALL_BENCHES=(t1_lwe_ops t1_staleness_ops f1_epoch f2_staleness_curve
             t3_timetravel t4_incremental t5_pin_policy t6_eth t7_trace)

is_known_bench() {
    local x=$1 e
    for e in "${ALL_BENCHES[@]}"; do [[ "$e" == "$x" ]] && return 0; done
    return 1
}

# ── Git commit ────────────────────────────────────────────────────────────────
# Short hash, with a "-dirty" suffix if the worktree has uncommitted changes
# -- a CSV row's provenance should say so rather than imply a clean commit.
git_commit() {
    local sha
    sha=$(git -C "$RRPIR_ROOT" rev-parse --short=12 HEAD 2>/dev/null) || { echo unknown; return; }
    if ! git -C "$RRPIR_ROOT" diff --quiet --ignore-submodules -- 2>/dev/null; then
        sha="${sha}-dirty"
    fi
    echo "$sha"
}

# ── Machine description ──────────────────────────────────────────────────────
# One-line tag for a CSV row's `machine` column. Comma-safe: rrpir_bench's
# CsvSink does no field quoting, so any stray comma is replaced.
machine_tag() {
    local os host cpu
    os="$(uname -s)"
    host="$(hostname -s 2>/dev/null || hostname)"
    case "$os" in
        Darwin) cpu="$(sysctl -n machdep.cpu.brand_string 2>/dev/null)" ;;
        Linux)  cpu="$(awk -F': ' '/model name/{print $2; exit}' /proc/cpuinfo 2>/dev/null)" ;;
        *)      cpu="" ;;
    esac
    printf '%s | %s' "$host" "${cpu:-unknown-cpu}" | tr -s ' ' | tr ',' ';'
}

# Multi-line human-readable machine description, for machine-info.sh and
# docs/bench-machine.md.
machine_info_full() {
    local os kernel cpu cores mem_gib rustc_version
    os="$(uname -s)"
    kernel="$(uname -r)"
    case "$os" in
        Darwin)
            cpu="$(sysctl -n machdep.cpu.brand_string 2>/dev/null)"
            cores="$(sysctl -n hw.ncpu 2>/dev/null)"
            mem_gib=$(( $(sysctl -n hw.memsize 2>/dev/null || echo 0) / 1073741824 ))
            ;;
        Linux)
            cpu="$(awk -F': ' '/model name/{print $2; exit}' /proc/cpuinfo 2>/dev/null)"
            cores="$(nproc 2>/dev/null)"
            mem_gib=$(( $(awk '/MemTotal/{print $2}' /proc/meminfo 2>/dev/null || echo 0) / 1048576 ))
            ;;
        *)
            cpu="unknown"; cores="unknown"; mem_gib="unknown"
            ;;
    esac
    rustc_version="$(rustc --version 2>/dev/null || echo unknown)"
    cat <<EOF
OS:       $os $kernel
CPU:      ${cpu:-unknown}
Cores:    ${cores:-unknown}
Memory:   ${mem_gib:-unknown} GiB
Rust:     $rustc_version
Hostname: $(hostname -s 2>/dev/null || hostname)
EOF
}

# ── Swap usage / peak RSS (best-effort; used by reproduce-all.sh to catch a
# paper-scale step that pages, which invalidates its own timed columns) ──────
swap_usage() {
    case "$(uname -s)" in
        Darwin) sysctl -n vm.swapusage 2>/dev/null || echo "unknown" ;;
        Linux)  free -m 2>/dev/null | awk '/^Swap:/{print "used=" $3 "MiB total=" $2 "MiB"}' ;;
        *)      echo "unknown" ;;
    esac
}

# Global vm_stat "Decompressions" counter (Darwin only). macOS's memory
# compressor can decompress a page back into RAM without that being a
# major page fault (it never touches disk), so major-fault counting alone
# is blind to it -- exactly the S8/F-A1 blind spot: a dead ~4.3 GB buffer
# at simple-20 pushed `t1_lwe_ops`'s Answer from a 125 ms probe to 940-973
# ms with only 31 major faults recorded, while one reproduction logged
# 6.77M decompressions (16 KiB pages) against an idle-background rate of
# about 600/minute on the same machine. "unknown" on any other OS: nothing
# to add on Linux, where zswap/zram activity is already counted as major
# faults.
vm_decompressions() {
    case "$(uname -s)" in
        Darwin) vm_stat 2>/dev/null | awk -F'[: ]+' '/^Decompressions/{gsub(/\./,"",$2); print $2; found=1} END{if(!found) print "unknown"}' ;;
        *)      echo "unknown" ;;
    esac
}

# `vm_stat`'s own page size in bytes (Darwin only), read from its header
# line rather than hardcoded: it differs by hardware (16 KiB on Apple
# Silicon, 4 KiB on Intel Macs). "unknown" elsewhere.
vm_page_size() {
    case "$(uname -s)" in
        Darwin) vm_stat 2>/dev/null | awk -F'[()]' '/page size of/{n=$2; gsub(/[^0-9]/,"",n); print n; found=1} END{if(!found) print "unknown"}' ;;
        *)      echo "unknown" ;;
    esac
}

# Set by run_timed_capturing_rss (globals, not a `local` return value: the
# wrapped command's own stdout must stream through untouched, so this
# function cannot use a `$(...)` command-substitution return without
# swallowing that output into the caller's variable instead of the
# terminal/log).
PEAK_RSS_MIB="unknown"
# Major page faults (macOS: `time -l`'s "page faults" line, i.e. `ru_majflt`
# -- pages the process itself had to read back from disk; NOT "page
# reclaims"/`ru_minflt`, soft faults that never touch disk). This is the
# criterion that actually says whether *this* process's timed regions were
# corrupted by paging -- unlike global `vm.swapusage`, which also grows
# when macOS pages out unrelated idle applications to make room, touching
# none of this process's own memory or timing. "Well under 1000" is normal;
# much higher means this step's own footprint did not fit in memory during
# the run and its timed columns should not be trusted as-is.
MAJOR_PAGE_FAULTS="unknown"

# run_timed_capturing_rss <log-file> <cmd...> -- runs cmd under the
# platform's `time -l`/`-v`, leaving cmd's own stdout/stderr streaming
# through live except for `time`'s own trailing resource report, which
# cannot be separated from cmd's stderr and is instead appended to
# <log-file> (never the terminal). Sets $PEAK_RSS_MIB and
# $MAJOR_PAGE_FAULTS from that report (each "unknown" if not found);
# returns cmd's own exit code.
run_timed_capturing_rss() {
    local log_file=$1
    shift
    local time_err rc os
    time_err="$(mktemp "${TMPDIR:-/tmp}/rrpir-time.XXXXXX")"
    os="$(uname -s)"
    set +e
    case "$os" in
        Darwin) /usr/bin/time -l "$@" 2>"$time_err" ;;
        Linux)  /usr/bin/time -v "$@" 2>"$time_err" ;;
        *)      "$@" 2>"$time_err" ;;
    esac
    rc=$?
    set -e
    cat "$time_err" >> "$log_file"
    # Parsed per OS, never by a single pattern guessing the format: GNU
    # time -v's "Minor (reclaiming a frame) page faults" line also contains
    # the substring "page faults", so a format-agnostic `/page faults/`
    # pattern would misfire on it too.
    case "$os" in
        Darwin)
            PEAK_RSS_MIB="$(awk '/maximum resident set size/{printf "%d", $1/1048576; found=1} END{if(!found) print "unknown"}' "$time_err")"
            MAJOR_PAGE_FAULTS="$(awk '/page faults/{printf "%d", $1; found=1} END{if(!found) print "unknown"}' "$time_err")"
            ;;
        Linux)
            PEAK_RSS_MIB="$(awk -F': ' '/Maximum resident set size/{gsub(/[^0-9]/,"",$2); printf "%d", $2/1024; found=1} END{if(!found) print "unknown"}' "$time_err")"
            MAJOR_PAGE_FAULTS="$(awk -F': ' '/Major \(requiring I\/O\) page faults/{gsub(/[^0-9]/,"",$2); printf "%d", $2; found=1} END{if(!found) print "unknown"}' "$time_err")"
            ;;
        *)
            PEAK_RSS_MIB="unknown"
            MAJOR_PAGE_FAULTS="unknown"
            ;;
    esac
    rm -f "$time_err"
    return $rc
}

# ── Running a bench / bin with provenance env vars set ───────────────────────
# run_bench <bench-name> [args...] -- `cargo bench -p rrpir-bench --bench
# <bench-name> -- [args...]`, with RRPIR_GIT_COMMIT / RRPIR_MACHINE /
# RRPIR_RESULTS_DIR exported (auto-detected/defaulted unless already set).
run_bench() {
    local bench=$1; shift
    export RRPIR_GIT_COMMIT="${RRPIR_GIT_COMMIT:-$(git_commit)}"
    export RRPIR_MACHINE="${RRPIR_MACHINE:-$(machine_tag)}"
    export RRPIR_RESULTS_DIR="${RRPIR_RESULTS_DIR:-$RRPIR_ROOT/results}"
    mkdir -p "$RRPIR_RESULTS_DIR"
    log "$bench ($*)"
    ( cd "$RRPIR_ROOT" && cargo bench -p rrpir-bench --bench "$bench" -- "$@" )
    ok "$bench -> $RRPIR_RESULTS_DIR/$bench.csv"
}

# run_bin <bin-name> [args...] -- same, via `cargo run --release --bin`. A
# bin's CSV basename need not match its binary name (e.g. `paper_constants`
# writes `n0_constants.csv`), so this only reports the directory, not a path.
run_bin() {
    local bin=$1; shift
    export RRPIR_GIT_COMMIT="${RRPIR_GIT_COMMIT:-$(git_commit)}"
    export RRPIR_MACHINE="${RRPIR_MACHINE:-$(machine_tag)}"
    export RRPIR_RESULTS_DIR="${RRPIR_RESULTS_DIR:-$RRPIR_ROOT/results}"
    mkdir -p "$RRPIR_RESULTS_DIR"
    log "$bin ($*)"
    ( cd "$RRPIR_ROOT" && cargo run -p rrpir-bench --release --bin "$bin" -- "$@" )
    ok "$bin -> CSV(s) under $RRPIR_RESULTS_DIR/"
}
