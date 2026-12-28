#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=demo/check.sh
source "$here/../check.sh"
start_demo "$@"

# Counting just the old row and column lengths misses their new corner.
sed 's/^    (rows + 1) .*/    rows + columns/' "$here/grid.rs" > src/lib.rs
cat > tests/regression.rs <<'RS'
#[test]
fn regression() {
    // A 2 by 3 grid grows from six cells to twelve.
    let extra = subject::added_cells(2, 3);
    println!("2 x 3 -> 3 x 4, expected 6 new cells, got {extra}");
    assert_eq!(extra, 6);
    assert_eq!(subject::added_cells(0, 0), 1);
    assert_eq!(subject::added_cells(254, 254), 509);
}
RS
check_demo "$here/grid.rs" added_cells 'expected 6 new cells, got 5'
