#!/usr/bin/env bash
# Turn every CSV under results/ (RRPIR_RESULTS_DIR overrides) into the
# paper's tables: results/report/summary.md (Markdown) and
# results/report/tables.tex (LaTeX, booktabs style) -- one section per
# paper-number ID (docs/paper-numbers.md), including T2 (Rewind vs. patch),
# which report derives from t1_staleness_ops.csv rather than reading its
# own CSV.
#
# A paper-number ID whose CSV has not been produced yet renders as "not
# run" rather than an error -- this script can be run at any point, not
# only after every other script has been.
#
# Usage:
#   ./scripts/report.sh

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

export RRPIR_GIT_COMMIT="${RRPIR_GIT_COMMIT:-$(git_commit)}"
export RRPIR_MACHINE="${RRPIR_MACHINE:-$(machine_tag)}"
export RRPIR_RESULTS_DIR="${RRPIR_RESULTS_DIR:-$RRPIR_ROOT/results}"

log "report (reading $RRPIR_RESULTS_DIR)"
( cd "$RRPIR_ROOT" && cargo run -p rrpir-bench --release --bin report )
ok "report -> $RRPIR_RESULTS_DIR/report/{summary.md,tables.tex}"
