// std.list — Pure minst generic list algorithms (value semantics, |> data-first)

pub type Pair<A, B> {
    pub first: A
    pub second: B
}

// Reject mismatches before allocating or copying any pairs.
pub fn zip<A, B>(left: [A], right: [B]) -> Result<[Pair<A, B>], str> {
    if len(left) != len(right) {
        return err("zip length mismatch")
    }
    var pairs: [Pair<A, B>] = []
    for i, item in left {
        pairs.push(Pair<A, B> { first: item, second: right[i] })
    }
    return ok(pairs)
}

pub fn first<T>(xs: [T]) -> T? {
    if len(xs) == 0 {
        return none
    }
    return some(xs[0])
}

pub fn last<T>(xs: [T]) -> T? {
    let n = len(xs)
    if n == 0 {
        return none
    }
    return some(xs[n - 1])
}

pub fn slice<T>(xs: [T], start: usize, end: usize) -> [T] {
    var out: [T] = []
    let n = len(xs)
    var s = start
    if s > n {
        s = n
    }
    var e = end
    if e > n {
        e = n
    }
    var i = s
    while i < e {
        out.push(xs[i])
        i += 1
    }
    return out
}

pub fn reverse<T>(xs: [T]) -> [T] {
    var out: [T] = []
    var i = len(xs)
    while i > 0 {
        i -= 1
        out.push(xs[i])
    }
    return out
}

pub fn concat<T>(a: [T], b: [T]) -> [T] {
    var out = a
    let bn = len(b)
    var i: usize = 0
    while i < bn {
        out.push(b[i])
        i += 1
    }
    return out
}

pub fn index_of<T: Eq>(xs: [T], target: T) -> usize? {
    for i, item in xs {
        if item == target {
            return some(i)
        }
    }
    return none
}

pub fn sort<T: Ord>(xs: [T]) -> [T] {
    var out = xs
    let n = len(out)
    if n < 2 {
        return out
    }
    // Detach the key and use one spare to move each predecessor into the hole.
    var key = out[0]
    var spare = out[1]
    // Knuth gaps end with a full insertion pass at distance one.
    var gap: usize = 1
    while gap < n / 3 {
        gap = 3 * gap + 1
    }
    while gap > 0 {
        for i in gap..n {
            swap(mut key, mut out[i])
            var j = i
            while j >= gap && out[j - gap] > key {
                swap(mut spare, mut out[j - gap])
                swap(mut spare, mut out[j])
                j -= gap
            }
            swap(mut key, mut out[j])
        }
        gap = gap / 3
    }
    return out
}

pub fn min<T: Ord>(xs: [T]) -> T? {
    let n = len(xs)
    if n == 0 {
        return none
    }
    var best: usize = 0
    for i in 1..n {
        if xs[i] < xs[best] {
            best = i
        }
    }
    return some(xs[best])
}

pub fn max<T: Ord>(xs: [T]) -> T? {
    let n = len(xs)
    if n == 0 {
        return none
    }
    var best: usize = 0
    for i in 1..n {
        if xs[i] > xs[best] {
            best = i
        }
    }
    return some(xs[best])
}
