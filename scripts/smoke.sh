#!/usr/bin/env bash
# Fast smoke test: run paper_constants plus every rrpir-bench target at the
# tiny dev-* configs, so the whole harness -- every bench binary, the CSV
# writer, the config registry -- is exercised end to end in about a minute.
# Every client-side bench self-checks its own decode and aborts on mismatch
# (crates/rrpir-bench/CLAUDE.md); this script additionally fails (set -e) if
# any binary exits non-zero.
#
# Bench targets with no measurement code yet (see docs/paper-numbers.md)
# still run: they parse the same common flags and print "<bench>: not
# implemented yet".
#
# Usage:
#   ./scripts/smoke.sh

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

# Smoke rows never touch the real results/ CSVs.
export RRPIR_RESULTS_DIR="$RRPIR_ROOT/results/.smoke"
rm -rf "$RRPIR_RESULTS_DIR"

log "smoke: paper_constants"
run_bin paper_constants

for cfg in "${DEV_CONFIGS[@]}"; do
    for bench in "${ALL_BENCHES[@]}"; do
        run_bench "$bench" --config "$cfg"
    done
done

rm -rf "$RRPIR_RESULTS_DIR"
ok "smoke: paper_constants + ${#ALL_BENCHES[@]} bench targets passed on: ${DEV_CONFIGS[*]}"
