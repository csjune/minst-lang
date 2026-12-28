enum Op {
    Add(i32, i32)
    Div(i32, i32)
}

fn eval(op: Op) -> Result<i32, str> {
    match op {
        Op.Add(a, b) => {
            return ok(a + b)
        }
        Op.Div(a, b) => {
            if b == 0 {
                return err("division by zero")
            }
            return ok(a / b)
        }
    }
}

fn eval_twice(first: Op, second: Op) -> Result<i32, str> {
    let x = eval(first)?
    let y = eval(second)?
    return ok(x + y)
}

fn max_val<T: Ord>(a: T, b: T) -> T {
    if a >= b {
        return a
    }
    return b
}

fn main() {
    let r1 = eval_twice(Op.Add(10, 5), Op.Div(20, 4))
    match r1 {
        ok(v) => {
            assert v == 20
            print("result = {v}")
        }
        err(msg) => print("error: {msg}")
    }

    let r2 = eval(Op.Div(10, 0))
    match r2 {
        ok(v) => print("unexpected: {v}")
        err(msg) => print("caught: {msg}")
    }

    let top = max_val(12, 42)
    assert top == 42
    print("max = {top}")
}
