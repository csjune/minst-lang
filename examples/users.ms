pub trait Show {
    fn show(self) -> str
}

pub type User : Show {
    pub name: str
    // Private: other modules use new, birthday and show.
    age: u32

    pub fn new(name: str, age: u32) -> User {
        return User { name, age }
    }

    pub fn show(self) -> str {
        return "{self.name} ({self.age})"
    }

    pub fn birthday(mut self) {
        self.age = self.age + 1
    }
}

fn find_adult(users: [User]) -> User? {
    for u in users {
        if u.age >= 18 {
            return some(u)
        }
    }
    return none
}

fn celebrate(mut u: User) {
    u.birthday()
}

fn main() {
    var alice = User.new("Alice", 17)
    let bob = User.new("Bob", 16)

    celebrate(mut alice)
    assert alice.age == 18
    let next_year = User { ..alice, age: 19 }
    assert next_year.age == 19 && alice.age == 18

    let users = [bob, alice]
    let some(u) = find_adult(users) else {
        print("No adults")
        return
    }
    print("Adult: {u.show()}")
}
