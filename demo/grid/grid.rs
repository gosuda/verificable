// Expand a grid by one row and one column.
#[hax_lib::requires(rows < 255 && columns < 255)]
#[hax_lib::ensures(|extra| extra == rows + columns + 1)]
pub fn added_cells(rows: u16, columns: u16) -> u16 {
    (rows + 1) * (columns + 1) - rows * columns
}
