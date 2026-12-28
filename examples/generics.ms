trait Show {
    fn show(self) -> str
}

trait Named {
    fn name(self) -> str
}

type Product : Show + Named {
    title: str
    price: i32

    fn show(self) -> str {
        return "{self.title}:${self.price}"
    }

    fn name(self) -> str {
        return self.title
    }
}

fn render<T: Show>(item: T) -> str {
    return item.show()
}

fn label<T: Show + Named>(item: T) -> str {
    return "[{item.name()}] {item.show()}"
}

fn id<T>(x: T) -> T {
    return x
}

fn higher<T: Ord>(a: T, b: T) -> T {
    return if a > b { a } else { b }
}

type Measurement<T: Numeric> {
    value: T
}

fn read_value<T: Numeric>(reading: Measurement<T>) -> T {
    return reading.value
}

fn empty_list<T>() -> [T] {
    return []
}

fn doubled_from_str(raw: str) -> Result<i32, str> {
    let n = raw |> parse<i32>? |> (v) => v * 2
    return ok(n)
}

fn main() {
    let reading = Measurement<u8> { value: 42 }
    assert read_value(reading) == 42
    let peak: u8 = higher(7, reading.value)
    assert peak == 42
    let p = Product { title: "book", price: 15 }
    assert render(p) == "book:$15"
    assert label(p) == "[book] book:$15"

    let wide = id<i64>(42)
    assert wide == 42
    assert size_of<u64>() == 8
    assert size_of<i32>() == 4
    assert size_of<bool>() == 1

    var xs = empty_list<i32>()
    xs.push(99)
    assert len(xs) == 1

    var counts = Map<str, i32>.new()
    counts.insert("ok", 1)
    assert contains(counts, "ok")

    match doubled_from_str("21") {
        ok(v) => assert v == 42
        err(_) => assert false
    }

    match parse<u8>("300") {
        ok(_) => assert false
        err(msg) => assert msg == "integer out of range"
    }

    match parse<f64>("3.5") {
        ok(v) => assert v > 3.0
        err(_) => assert false
    }

    match parse<bool>("true") {
        ok(flag) => assert flag
        err(_) => assert false
    }

    let parsed = ["10", "20"] |> map(parse<i32>)
    match ["10", "20"] |> try_map(parse<i32>) {
        ok(xs) => assert xs == [10, 20]
        err(_) => assert false
    }
    match parsed[1] {
        ok(v) => assert v == 20
        err(_) => assert false
    }

    print("{render(p)} size={size_of<u64>()} wide={wide}")
}
