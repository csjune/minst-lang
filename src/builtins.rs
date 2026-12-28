//! Shared collection operations. The checker supplies source types and the
//! backend supplies concrete IR types after generic specialization.
// User declarations cannot compete with the unqualified builtin namespace.
// Methods and qualified library exports have their own namespaces.
pub(crate) fn reserved_function(name: &str) -> bool {
    Exchange::lookup(name).is_some()
        || Query::lookup(name).is_some()
        || callback_arity(name).is_some()
        || matches!(name, "size_of" | "parse" | "clone" | "print" | "eprint")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exchange {
    Replace,
    Swap,
}

impl Exchange {
    pub(crate) fn lookup(name: &str) -> Option<Self> {
        match name {
            "replace" => Some(Self::Replace),
            "swap" => Some(Self::Swap),
            _ => None,
        }
    }
}

pub(crate) fn is_parallel_list(name: &str) -> bool {
    matches!(name, "parallel_map" | "parallel_generate")
}

pub(crate) fn callback_arity(name: &str) -> Option<usize> {
    match name {
        "map" | "try_map" | "filter_map" | "tap" | "filter" | "any" | "all" => Some(1),
        "fold" => Some(2),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Query {
    Len,
    IsEmpty,
    Contains,
    Get,
}

impl Query {
    pub fn lookup(name: &str) -> Option<Self> {
        match name {
            "len" => Some(Self::Len),
            "is_empty" => Some(Self::IsEmpty),
            "contains" => Some(Self::Contains),
            "get" => Some(Self::Get),
            _ => None,
        }
    }

    pub fn arity(self) -> usize {
        match self {
            Self::Len | Self::IsEmpty => 1,
            Self::Contains | Self::Get => 2,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Collection<T> {
    Str,
    List(T),
    Map(T, T),
}

#[derive(Clone, Copy)]
pub(crate) enum Method<T> {
    Push(T),
    Pop(T),
    Clear,
    Insert(T, T),
    Remove(T, T),
    Keys(T, T),
    Values(T, T),
}

pub(crate) enum Output<T> {
    Unit,
    Bool,
    Optional(T),
    List(T),
}

impl<T> Collection<T> {
    /// Type of the second argument of `contains`: substring, element or key.
    pub fn needle(self, string: T) -> T {
        match self {
            Self::Str => string,
            Self::List(item) => item,
            Self::Map(key, _) => key,
        }
    }

    pub fn method(self, name: &str) -> Option<Method<T>> {
        use Method::*;
        Some(match (self, name) {
            (Self::List(t), "push") => Push(t),
            (Self::List(t), "pop") => Pop(t),
            (Self::List(_) | Self::Map(_, _), "clear") => Clear,
            (Self::Map(k, v), "insert") => Insert(k, v),
            (Self::Map(k, v), "remove") => Remove(k, v),
            (Self::Map(k, v), "keys") => Keys(k, v),
            (Self::Map(k, v), "values") => Values(k, v),
            _ => return None,
        })
    }
}

pub(crate) struct Signature<T> {
    pub mutable: bool,
    pub params: Vec<T>,
    pub result: Output<T>,
}

impl<T> Method<T> {
    pub fn signature(self) -> Signature<T> {
        use Method::*;
        let (mutable, params, result) = match self {
            Push(t) => (true, vec![t], Output::Unit),
            Pop(t) => (true, vec![], Output::Optional(t)),
            Clear => (true, vec![], Output::Unit),
            Insert(k, v) => (true, vec![k, v], Output::Unit),
            Remove(k, _) => (true, vec![k], Output::Bool),
            Keys(k, _) => (false, vec![], Output::List(k)),
            Values(_, v) => (false, vec![], Output::List(v)),
        };
        Signature {
            mutable,
            params,
            result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_signatures_depend_on_receiver_and_preserve_payload_types() {
        let list = Collection::List("item");
        let map = Collection::Map("key", "value");
        assert_eq!(Query::Contains.arity(), 2);
        assert_eq!(map.needle("str"), "key");
        assert_eq!(list.needle("str"), "item");
        assert_eq!(Collection::Str.needle("str"), "str");
        assert!(map.method("pop").is_none());
        assert!(list.method("get").is_none());
        for receiver in [Collection::Str, list, map] {
            assert!(receiver.method("len").is_none());
            assert!(receiver.method("is_empty").is_none());
            assert!(receiver.method("contains").is_none());
        }
        let pop = list.method("pop").unwrap().signature();
        assert!(pop.mutable && pop.params.is_empty());
        assert!(matches!(pop.result, Output::Optional("item")));
        let insert = map.method("insert").unwrap().signature();
        assert!(insert.mutable && insert.params == ["key", "value"]);
        assert!(map.method("get").is_none());
        assert_eq!(Query::lookup("get").unwrap().arity(), 2);
    }
}
