// Odd rows shift right. Directions: E, SE, SW, W, NW, NE.
extern fn lml_hex_distance(ax: i32, ay: i32, bx: i32, by: i32) -> i32

pub fn distance(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    return lml_hex_distance(ax, ay, bx, by)
}

pub type Cell {
    pub x: i32
    pub y: i32
}

extern fn __minst_hex_neighbor(x: i32, y: i32, direction: i32, steps: i32, mut nx: i32, mut ny: i32)

pub fn neighbor(x: i32, y: i32, direction: i32, steps: i32) -> Cell {
    var nx: i32 = 0
    var ny: i32 = 0
    __minst_hex_neighbor(x, y, direction, steps, mut nx, mut ny)
    return Cell { x: nx, y: ny }
}
