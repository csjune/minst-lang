fn add(a: i32, b: i32) -> i32 {
    return a + b
}

fn sub(a: i32, b: i32) -> i32 {
    return a - b
}

fn double(x: i32) -> i32 {
    return x * 2
}

fn checked_div(a: i32, b: i32) -> Result<i32, str> {
    if b == 0 {
        return err("division by zero")
    }
    return ok(a / b)
}

fn compute(seed: i32) -> Result<i32, str> {
    let value = seed
        |> add(5)
        |> double
        |> sub(100, _)
        |> checked_div(2)?
    return value |> ok
}

fn main() {
    assert 1 + 2 |> double == 6

    match compute(10) {
        ok(v) => {
            assert v == 35
            "result = {v}" |> print
        }
        err(msg) => print("error: {msg}")
    }
}
