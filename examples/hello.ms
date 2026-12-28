fn greet(name: str) -> str {
    return "Hello, {name}!"
}

fn main() {
    let target = "minst"
    print(greet(target))

    for i in 0..len(target) {
        assert i < len(target)
    }

    var sum = 0
    for i in 1..=5 {
        sum += i
    }
    assert sum == 15
    print("sum(1..=5) = {sum}")
}
