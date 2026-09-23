#!/usr/bin/env bash
# Print this machine's description (OS, CPU, cores, memory, Rust toolchain)
# -- the same text scripts/lib.sh's machine_tag() condenses into every CSV
# row's `machine` column. Used to fill docs/bench-machine.md.
#
# Usage:
#   ./scripts/machine-info.sh

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

usage() { awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; }
if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then usage; exit 0; fi

machine_info_full
