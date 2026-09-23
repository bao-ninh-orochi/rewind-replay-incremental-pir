#!/usr/bin/env bash
# Run ONE rrpir-bench benchmark target at ONE paper config, then stop.
#
# Usage:
#   ./scripts/bench.sh <bench-name> --config <name> [--lwe-dim N] [--reps N] [--warmup N] [--seed N]
#
# <bench-name> is any [[bench]] target declared in
# crates/rrpir-bench/Cargo.toml (t1_lwe_ops, t1_staleness_ops, f1_epoch,
# f2_staleness_curve, t3_timetravel, t4_incremental, t5_pin_policy, t6_eth) --
# a target with no measurement code yet just parses the flags and prints
# "<bench>: not implemented yet".
#
# --config selects a name from crates/rrpir-bench/src/configs.rs's registry
# (frodo-16, frodo-18, simple-18, simple-20, frodo-16-32B, simple-20-32B,
# dev-frodo, dev-simple); every other flag is forwarded to the bench binary
# unchanged (its own --help lists its defaults).
#
# Sets RRPIR_GIT_COMMIT / RRPIR_MACHINE (auto-detected unless already set in
# the environment) and RRPIR_RESULTS_DIR (default <root>/results).
#
# Examples:
#   ./scripts/bench.sh t1_lwe_ops --config dev-frodo
#   ./scripts/bench.sh t1_lwe_ops --config simple-20 --reps 1 --warmup 0

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }

if [[ $# -eq 0 || "$1" == -h || "$1" == --help ]]; then usage; exit 0; fi

BENCH=$1; shift
is_known_bench "$BENCH" || die "unknown bench '$BENCH' (known: ${ALL_BENCHES[*]})"

run_bench "$BENCH" "$@"
