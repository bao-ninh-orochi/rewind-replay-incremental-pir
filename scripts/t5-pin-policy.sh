#!/usr/bin/env bash
# Run the pin-policy comparison against the offline optimum (paper Sec.
# 8.2, ID T5): eager, deferred, never, the whole-state break-even rule and
# the per-cell rule BE(theta) over six named traces, with the ratio to the
# whole-state and the per-cell offline optimum, for n in {1275, 1566} (a pure
# combinatorial simulation, no LWE math). The config also fixes the layout's
# ell (records per row): a query rents only the stale cells of its residue
# class when ell > 1 (--touch restricted, default; --touch full for the old
# model). Extra flags: --theta, --price-rewind-ns/--price-settle-ns (time
# totals), --q-max.
#
# Default: frodo-16 (n=1566) and simple-18 (n=1275) -- only each config's
# resolved LWE dimension matters to this bench, so any config name sharing
# that dimension is equivalent; narrow with --config for a single one,
# including a dev-* config for a fast check (t5_pin_policy.rs shrinks the
# per-trace query count automatically for a dev-* config name, since n
# itself does not shrink at dev scale).
#
# Usage:
#   ./scripts/t5-pin-policy.sh [--config <name>] [-- extra flags forwarded to the bench]
#
# Examples:
#   ./scripts/t5-pin-policy.sh --config dev-frodo   # well under a second
#   ./scripts/t5-pin-policy.sh --config frodo-16    # paper scale: seconds
#   ./scripts/t5-pin-policy.sh                      # frodo-16 and simple-18

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

CONFIGS=(frodo-16 simple-18)
EXTRA=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --config) CONFIGS=("$2"); shift 2 ;;
        --)       shift; EXTRA=("$@"); break ;;
        *)        EXTRA+=("$1"); shift ;;
    esac
done

for cfg in "${CONFIGS[@]}"; do
    is_known_config "$cfg" || die "unknown config '$cfg' (known: ${ALL_CONFIGS[*]})"
    run_bench t5_pin_policy "--config" "$cfg" "${EXTRA[@]+"${EXTRA[@]}"}"
done
