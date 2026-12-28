type Item {
    name: str
    price: i32
}

fn positive(x: i32) -> i32? {
    if x > 0 {
        return some(x)
    }
    return none
}

fn double(x: i32) -> i32 {
    return x * 2
}

fn main() {
    let item = some(Item { name: "book", price: 10 })
    let price = item
        ?.price
        ?? 0
    assert price as i64 < 11
    let found = [some(1), none, some(2)] |> filter_map(some(_?))
    assert found == [1, 2]
    let checked = found
        |> try_map((v) => if v > 0 { ok(v) } else { err("not positive") })
    assert checked == ok([1, 2])
    let kept = [-1, 2, 3]
        |> filter_map(positive)
        |> tap((xs) => { assert len(xs) == 2 })
    assert kept == [2, 3]
    let transformed = [1, 2, 3] |> map((x) => x + 1) |> map((x) => x * 2)
    assert transformed == [4, 6, 8]
    let factor = 10
    let total = [1, 2, 3, 4, 5, 6]
        |> filter(_ % 2 == 0)
        |> map(_ * factor)
        |> fold(0, (acc, x) => acc + x)
    assert total == 120

    var sizes = ["a", "", "한"] |> map(len)
    assert sizes |> contains(3)
    assert contains("minst", "ins")
    assert sizes.pop() ?? 0 == 3
    sizes.clear()
    assert is_empty(sizes)
    assert ["", "minst"] |> any(is_empty)

    let doubled = [1, 2, 3] |> map(double)
    assert doubled[2] == 6
    for i, value in doubled {
        assert value == doubled[i]
    }
    var prices = Map<str, i32>.new()
    prices.insert("book", 15)
    assert prices |> get("book") ?? 0 == 15
    assert get(doubled, 99) == none
    for name, price in prices {
        assert name == "book" && price == 15
    }

    let stepped = [1, 2, 3] |> map((x) => {
            if x > 1 {
                return x * 10
            }
            return x
        })
    assert stepped[0] == 1
    assert stepped[2] == 30

    let cart = [
        Item { name: "pen", price: 3 },
        Item { name: "book", price: 15 },
        Item { name: "bag", price: 40 },
    ]
    let big_total = cart
        |> filter((it) => it.price >= 10)
        |> map((it) => it.price)
        |> fold(0, (acc, p) => acc + p)
    assert big_total == 55

    assert [2, 4, 6] |> all((x) => x % 2 == 0)
    assert [1, 3, 4] |> any((x) => x % 2 == 0)
    assert !(10 |> (x) => x < 5)

    print("total={total} big={big_total}")
}
