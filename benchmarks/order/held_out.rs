// Linear subtraction with an explicit bound on the input.
#[hax_lib::requires(used <= limit)]
#[hax_lib::ensures(|remaining| used + remaining == limit)]
pub fn headroom(used: u16, limit: u16) -> u16 {
    limit - used
}

// The largest new side is 254, so its square fits in u16.
#[hax_lib::requires(side < 128 && step < 128)]
#[hax_lib::ensures(|area| area == step * (side + side + step))]
pub fn square_growth(side: u16, step: u16) -> u16 {
    (side + step) * (side + step) - side * side
}

// The product is safe even if capacity is zero. The branch guards subtraction.
#[hax_lib::requires(rows < 256 && cols < 256)]
#[hax_lib::ensures(|room| if rows * cols < capacity {
    room + rows * cols == capacity
} else {
    room == 0
})]
pub fn spare_capacity(rows: u16, cols: u16, capacity: u16) -> u16 {
    let used = rows * cols;
    if used < capacity { capacity - used } else { 0 }
}
