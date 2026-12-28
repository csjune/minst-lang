const MIN_AGE: i32 = 2 * 9
const SCALE: f64 = 1.25e-3
const FLAGS: u8 = 0b1010_0001

type User {
    name: str
    age: i32
}

fn describe(user: User) -> str {
    let status = if user.age >= MIN_AGE { "adult" } else { "minor" }
    return "{user.name}: {status}"
}

fn main() {
    let name = "Ada"
    let user = User { name, age: 21 }
    assert FLAGS == 0xA1
    assert SCALE * 800.0 == 1.0
    let copies = [user] |> map(clone)
    assert copies[0] == user
    print(describe(user))
}
