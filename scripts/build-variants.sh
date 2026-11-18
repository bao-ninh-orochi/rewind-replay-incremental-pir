#!/usr/bin/env bash
# The "vectorized patch" question (paper Sec. 8, ID T1, builds): run T1 (both
# benches) and F2 under three builds of the *same* code and tag every CSV row
# with the build in the shared `build` column.
#
# There is no `unsafe` and no intrinsic anywhere in the workspace; the three
# builds differ only in what the compiler may emit, chosen by RUSTFLAGS and
# each compiled into its own target directory (target/build-<tag>), so the
# variants never share or overwrite object files:
#
#   baseline   no flags: x86-64, SSE2 (what every earlier run measured)
#   v3         -C target-cpu=x86-64-v3   (AVX2, BMI2, FMA)
#   v4         -C target-cpu=x86-64-v4   (AVX-512 F/BW/CD/DQ/VL)
#
# A variant runs only if the host CPU supports it (checked in /proc/cpuinfo,
# Linux); on a non-x86 host (aarch64, e.g. the Apple Silicon dev machine) only
# `baseline` exists and the script says so. All rows go to the same results
# directory (RRPIR_RESULTS_DIR, default results/): the CSVs gain a `build`
# column, and `report.sh` shows patch, Rewind, the lazy correction and Answer
# per build side by side (report section T1b).
#
# Default configs: frodo-16 and simple-18 (the memory-bound paper shapes the
# paper's tables use) plus the cache-resident dev-frodo and dev-simple (a
# vectorised kernel can only show where the data fits in cache; the audit
# expects little gain at paper scale, which is itself the result to report).
# The baseline build is measured here again, next to v3 and v4, so the three
# builds are compared in one session (reproduce-all.sh's own t1/f2 steps also
# write baseline rows; the report's side-by-side table uses the last one).
# Each build compiles the workspace from scratch (a few minutes), then runs
# T1 and F2 per config; budget roughly 15 minutes of measuring per build on a
# 16-vCPU cloud VM (T1 over those four configs, F2 about a minute) plus the
# compile, so about an hour for all three.
#
# Usage:
#   ./scripts/build-variants.sh [--config <name>] [--tags baseline,v3,v4]
#                               [-- extra flags forwarded to every bench]
#
# Examples:
#   ./scripts/build-variants.sh --config dev-frodo --tags baseline   # seconds, any host
#   ./scripts/build-variants.sh                                      # the paper run

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

CONFIGS=(frodo-16 simple-18 dev-frodo dev-simple)
TAGS=(baseline v3 v4)
EXTRA=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --config) CONFIGS=("$2"); shift 2 ;;
        --tags)   IFS=, read -r -a TAGS <<< "$2"; shift 2 ;;
        --)       shift; EXTRA=("$@"); break ;;
        *)        EXTRA+=("$1"); shift ;;
    esac
done

# Does this host's CPU have every flag in $@? (Linux x86 only.)
cpu_has() {
    [[ -r /proc/cpuinfo ]] || return 1
    local flags f
    flags=" $(awk -F': ' '/^flags/{print $2; exit}' /proc/cpuinfo) "
    for f in "$@"; do [[ "$flags" == *" $f "* ]] || return 1; done
}

variant_flags() {
    case "$1" in
        baseline) echo "" ;;
        v3)       echo "-C target-cpu=x86-64-v3" ;;
        v4)       echo "-C target-cpu=x86-64-v4" ;;
        *)        die "unknown build tag '$1' (known: baseline, v3, v4)" ;;
    esac
}

variant_supported() {
    case "$1" in
        baseline) return 0 ;;
        v3) [[ "$(uname -m)" == x86_64 ]] && cpu_has avx avx2 bmi1 bmi2 fma movbe lzcnt ;;
        v4) [[ "$(uname -m)" == x86_64 ]] && cpu_has avx512f avx512bw avx512cd avx512dq avx512vl ;;
    esac
}

export RRPIR_GIT_COMMIT="${RRPIR_GIT_COMMIT:-$(git_commit)}"
export RRPIR_MACHINE="${RRPIR_MACHINE:-$(machine_tag)}"
export RRPIR_RESULTS_DIR="${RRPIR_RESULTS_DIR:-$RRPIR_ROOT/results}"
BASE_RUSTFLAGS="${RUSTFLAGS:-}"

ran=()
for tag in "${TAGS[@]}"; do
    flags="$(variant_flags "$tag")"
    if ! variant_supported "$tag"; then
        warn "build '$tag' skipped: this host ($(uname -m)) does not support it"
        continue
    fi
    log "build-variants: tag=$tag RUSTFLAGS='${BASE_RUSTFLAGS:+$BASE_RUSTFLAGS }$flags' target=target/build-$tag"
    (
        export RRPIR_BUILD_TAG="$tag"
        export CARGO_TARGET_DIR="$RRPIR_ROOT/target/build-$tag"
        export RUSTFLAGS="${BASE_RUSTFLAGS:+$BASE_RUSTFLAGS }$flags"
        for cfg in "${CONFIGS[@]}"; do
            is_known_config "$cfg" || die "unknown config '$cfg' (known: ${ALL_CONFIGS[*]})"
            "$SCRIPT_DIR/t1-costs.sh" --config "$cfg" -- "${EXTRA[@]+"${EXTRA[@]}"}"
            "$SCRIPT_DIR/f2-staleness.sh" --config "$cfg" -- "${EXTRA[@]+"${EXTRA[@]}"}"
        done
    )
    ran+=("$tag")
done

[[ ${#ran[@]} -gt 0 ]] || die "no build variant ran"
ok "build-variants: ran ${ran[*]} -> $RRPIR_RESULTS_DIR (compare with report.sh, section T1b)"
