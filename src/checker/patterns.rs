use super::*;

// A row of the pattern matrix is a conjunction of tests, one per payload field.
// `Any` also represents an identifier binding.
#[derive(Clone)]
enum Test {
    Any,
    Case(String, Vec<Test>),
}

impl Checker<'_> {
    fn constructors(&self, ty: &TypeExpr) -> Vec<(String, Vec<TypeExpr>)> {
        match ty {
            TypeExpr::Optional(t, _) => vec![
                ("none".into(), vec![]),
                ("some(_)".into(), vec![*t.clone()]),
            ],
            TypeExpr::Named { name, args, .. } if name == "Result" && args.len() == 2 => vec![
                ("ok(_)".into(), vec![args[0].clone()]),
                ("err(_)".into(), vec![args[1].clone()]),
            ],
            TypeExpr::Named { name, .. } if name == "bool" => {
                vec![("true".into(), vec![]), ("false".into(), vec![])]
            }
            TypeExpr::Named { name, args, .. } => {
                let info = if let Some((alias, en)) = name.split_once('.') {
                    self.imports
                        .get(alias)
                        .and_then(|m| self.registry.get(m))
                        .and_then(|s| s.enums.get(en))
                } else {
                    self.symbols.enums.get(name)
                };
                let Some(info) = info else { return vec![] };
                let subst = info
                    .generic_params
                    .iter()
                    .zip(args)
                    .map(|(p, t)| (p.name.clone(), t.clone()))
                    .collect();
                let mut cases: Vec<_> = info
                    .variants
                    .iter()
                    .map(|(v, fields)| {
                        (
                            format!("{name}.{v}"),
                            fields
                                .iter()
                                .map(|t| substitute_type_expr(t, &subst))
                                .collect(),
                        )
                    })
                    .collect();
                cases.sort_by(|a, b| a.0.cmp(&b.0));
                cases
            }
            _ => vec![],
        }
    }

    pub(super) fn validate_pattern(&mut self, pat: &Pattern, ty: &TypeExpr) {
        self.pattern_test(pat, ty);
    }

    fn pattern_test(&mut self, pat: &Pattern, ty: &TypeExpr) -> Option<Test> {
        let cases = self.constructors(ty);
        let (key, children, span): (String, &[Pattern], _) = match pat {
            Pattern::Ident(n, span) => {
                if let Some((variant, _)) = cases
                    .iter()
                    .find(|(v, _)| v.rsplit_once('.').is_some_and(|(_, s)| s == n))
                {
                    self.error_hint(
                        "E207",
                        *span,
                        format!("`{n}` binds a variable, not an enum variant"),
                        format!("did you mean `{variant}`?"),
                    );
                }
                let keywords = ["true", "false", "none", "some", "ok", "err"];
                if n.len() >= 3 {
                    for kw in keywords {
                        if cases.iter().any(|(v, _)| v.starts_with(kw)) && typo(n, kw) {
                            self.error_hint(
                                "E207",
                                *span,
                                format!("`{n}` is a catch-all binding"),
                                format!("did you mean `{kw}`?"),
                            );
                        }
                    }
                }
                return Some(Test::Any);
            }
            Pattern::Wildcard(_) => return Some(Test::Any),
            Pattern::NonePat(s) => ("none".into(), &[], *s),
            Pattern::SomePat(p, s) => ("some(_)".into(), std::slice::from_ref(p), *s),
            Pattern::OkPat(p, s) => ("ok(_)".into(), std::slice::from_ref(p), *s),
            Pattern::ErrPat(p, s) => ("err(_)".into(), std::slice::from_ref(p), *s),
            Pattern::Variant {
                enum_name,
                variant,
                args,
                span,
            } => {
                let owner = match ty {
                    TypeExpr::Named { name, .. } if self.same_declaration(name, enum_name) => name,
                    _ => enum_name,
                };
                (format!("{owner}.{variant}"), args, *span)
            }
            Pattern::Bool(b, s) => (b.to_string(), &[], *s),
            Pattern::Int(n, span) if self.type_satisfies_bound(ty, "Integer") => {
                if let Some(msg) =
                    crate::numeric::integer_range_error(n, false, &format_type_expr(ty))
                {
                    self.error("E225", *span, msg);
                }
                return Some(Test::Case(n.clone(), vec![]));
            }
            Pattern::Str(v, _) if named(ty, "str") => return Some(Test::Case(v.clone(), vec![])),
            Pattern::Char(c, _) if named(ty, "char") => {
                return Some(Test::Case(c.to_string(), vec![]));
            }
            Pattern::Int(_, s) | Pattern::Str(_, s) | Pattern::Char(_, s) => {
                ("literal".into(), &[], *s)
            }
        };
        let Some((_, fields)) = cases.iter().find(|(name, _)| *name == key) else {
            self.error(
                "E207",
                span,
                format!("pattern `{key}` does not match `{}`", format_type_expr(ty)),
            );
            return None;
        };
        if children.len() != fields.len() {
            return None;
        } // diagnosed by bind_pattern
        let sub = children
            .iter()
            .zip(fields)
            .map(|(p, t)| self.pattern_test(p, t))
            .collect::<Option<_>>()?;
        Some(Test::Case(key, sub))
    }

    // Specialize the first column on each possible constructor. Keeping all
    // remaining columns together preserves correlations, e.g. Pair(true, _).
    fn useful(&self, rows: &[Vec<Test>], query: &[Test], types: &[TypeExpr]) -> bool {
        if rows.is_empty() {
            return true;
        }
        if query.is_empty() {
            return false;
        }
        let cases = self.constructors(&types[0]);
        let specialize = |key: &str, sub: &[Test], fields: &[TypeExpr]| {
            let mut next = Vec::new();
            for row in rows {
                let mut r = match &row[0] {
                    Test::Any => vec![Test::Any; fields.len()],
                    Test::Case(k, args) if k == key => args.clone(),
                    _ => continue,
                };
                r.extend_from_slice(&row[1..]);
                next.push(r);
            }
            self.useful(
                &next,
                &[sub, &query[1..]].concat(),
                &[fields, &types[1..]].concat(),
            )
        };
        match &query[0] {
            Test::Case(k, sub) => {
                let fields = cases
                    .iter()
                    .find(|(key, _)| key == k)
                    .map_or(&[][..], |(_, f)| f.as_slice());
                specialize(k, sub, fields)
            }
            // If a constructor is missing, only wildcard rows can cover it.
            // This also stops expansion of recursive types at wildcard leaves.
            Test::Any
                if cases.is_empty()
                    || cases.iter().any(|(k, _)| {
                        !rows
                            .iter()
                            .any(|r| matches!(&r[0],Test::Case(key,_) if key==k))
                    }) =>
            {
                let default: Vec<_> = rows
                    .iter()
                    .filter(|r| matches!(r[0], Test::Any))
                    .map(|r| r[1..].to_vec())
                    .collect();
                self.useful(&default, &query[1..], &types[1..])
            }
            Test::Any => cases
                .iter()
                .any(|(k, f)| specialize(k, &vec![Test::Any; f.len()], f)),
        }
    }

    pub(super) fn check_match_exhaustiveness(
        &mut self,
        ty: &TypeExpr,
        arms: &[MatchArm],
        span: Span,
    ) {
        let mut rows = vec![];
        let types = std::slice::from_ref(ty);
        for arm in arms {
            let Some(test) = self.pattern_test(&arm.pattern, ty) else {
                continue;
            };
            let row = vec![test];
            if !self.useful(&rows, &row, types) {
                self.error(
                    "E222",
                    arm.span,
                    "unreachable match arm: earlier patterns cover all its values",
                );
            }
            rows.push(row);
        }
        if !self.useful(&rows, &[Test::Any], types) {
            return;
        }
        let mut missing: Vec<_> = self
            .constructors(ty)
            .into_iter()
            .filter_map(|(k, f)| {
                self.useful(
                    &rows,
                    &[Test::Case(k.clone(), vec![Test::Any; f.len()])],
                    types,
                )
                .then(|| format!("`{k}`"))
            })
            .collect();
        if missing.is_empty() {
            missing.push("wildcard `_` arm".into());
        }
        self.error_hint(
            "E220",
            span,
            format!(
                "non-exhaustive match on `{}`: missing {}",
                format_type_expr(ty),
                missing.join(", ")
            ),
            "add the missing patterns or `_ => ...`",
        );
    }
}

fn typo(name: &str, kw: &str) -> bool {
    if name.len() != kw.len() || !name.is_ascii() {
        return false;
    }
    let mut bytes = name.as_bytes().to_vec();
    for i in 1..bytes.len() {
        bytes.swap(i - 1, i);
        if bytes == kw.as_bytes() {
            return true;
        }
        bytes.swap(i - 1, i);
    }
    false
}
