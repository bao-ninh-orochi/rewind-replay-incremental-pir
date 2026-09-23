#!/usr/bin/env bash
# Run the private eth_getBalance application benchmark (paper Sec. 9, ID
# T6): replay the CANS 2026 deployment's own 959-block mainnet window
# through the time-travel keyword PIR and measure per-block transcript
# size, archive projections, and an as-of keyword query, at a scaled KV-SCF
# store.
#
# Default: simple-18 (n=1275, the deployed SimplePIR dimension -- its own
# num_records/record_bits are irrelevant to T6, exactly as for
# t5_pin_policy) at the default scaled store (2^22 slots, every trace
# block). A `dev-*` config name instead selects a much smaller preset
# (2^14 slots, the first 32 blocks) -- see `t6_eth.rs`'s own module docs.
# `--slots`/`--blocks`/`--fill`/`--trace` forward straight to the bench
# binary and override its defaults either way.
#
# Usage:
#   ./scripts/t6-eth.sh [--config <name>] [-- extra flags forwarded to the bench]
#
# Examples:
#   ./scripts/t6-eth.sh --config dev-simple             # well under a second
#   ./scripts/t6-eth.sh                                 # default scaled store: several minutes
#   ./scripts/t6-eth.sh -- --slots 1048576 --blocks 100 # a smaller custom scale

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

CONFIG="simple-18"
EXTRA=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --config) CONFIG="$2"; shift 2 ;;
        --)       shift; EXTRA=("$@"); break ;;
        *)        EXTRA+=("$1"); shift ;;
    esac
done

is_known_config "$CONFIG" || die "unknown config '$CONFIG' (known: ${ALL_CONFIGS[*]})"
run_bench t6_eth "--config" "$CONFIG" "${EXTRA[@]+"${EXTRA[@]}"}"
