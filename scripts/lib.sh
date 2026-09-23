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
             t3_timetravel t4_incremental t5_pin_policy t6_eth)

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
