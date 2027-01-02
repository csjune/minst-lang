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

fn sift_hole<T: Ord>(mut out: [T], mut item: T, mut spare: T, start: usize, end: usize) {
    var cur = start
    let limit = end / 2
    while cur < limit {
        let left = cur * 2 + 1
        var child = left
        if left + 1 < end && out[left + 1] > out[left] {
            child = left + 1
        }
        if !(out[child] > item) {
            break
        }
        swap(mut spare, mut out[child])
        swap(mut spare, mut out[cur])
        cur = child
    }
    swap(mut item, mut out[cur])
}

pub fn sort<T: Ord>(xs: [T]) -> [T] {
    var out = xs
    let n = len(out)
    if n < 2 {
        return out
    }
    // In-place heapsort guarantees O(n log n) worst-case time and O(1) extra
    // space while moving owned elements via swap without cloning.
    var item = out[0]
    var spare = out[1]
    var start = n / 2
    while start > 0 {
        start -= 1
        swap(mut item, mut out[start])
        sift_hole(mut out, mut item, mut spare, start, n)
    }
    var end = n - 1
    while end > 0 {
        swap(mut item, mut out[end])
        swap(mut spare, mut out[0])
        swap(mut spare, mut out[end])
        sift_hole(mut out, mut item, mut spare, 0, end)
        end -= 1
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
