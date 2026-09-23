#!/usr/bin/env bash
# Print and record Proposition 4.6's non-triviality constants (paper Sec.
# 4.4, Sec. 8.1) and the Sec. 9 archive-size projections (paper-numbers.md,
# ID N0). Writes results/n0_constants.csv (RRPIR_RESULTS_DIR overrides).
#
# Usage:
#   ./scripts/n0-constants.sh

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

run_bin paper_constants
