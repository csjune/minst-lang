//! Opt-in spelling conventions only. A `bool` result alone cannot distinguish
//! a predicate from an action that reports success (e.g. `remove`).
use super::*;
use crate::diagnostic::Severity;

fn snake_case(name: &str, upper: bool) -> bool {
    let name = name.strip_prefix('_').unwrap_or(name);
    !name.is_empty()
        && name.split('_').all(|word| {
            !word.is_empty()
                && word.bytes().all(|c| {
                    c.is_ascii_digit()
                        || if upper {
                            c.is_ascii_uppercase()
                        } else {
                            c.is_ascii_lowercase()
                        }
                })
        })
}

impl Checker<'_> {
    pub(super) fn lint_names(&mut self, program: &Program) {
        for item in &program.items {
            match item {
                Item::Const(c) => self.lint_name(&c.name, c.span, true),
                Item::Fn(f) => self.lint_name(&f.name, f.span, false),
                Item::Type(t) => self.lint_methods(&t.methods),
                Item::Trait(t) => self.lint_methods(&t.methods),
                _ => {}
            }
        }
    }

    fn lint_methods(&mut self, methods: &[FnDecl]) {
        for method in methods {
            self.lint_name(&method.name, method.span, false);
        }
    }

    fn lint_name(&mut self, name: &str, span: Span, constant: bool) {
        if snake_case(name, constant) {
            return;
        }
        let (code, style) = if constant {
            ("W203", "UPPER_SNAKE_CASE")
        } else {
            ("W202", "snake_case")
        };
        let mut diagnostic = Diagnostic::error(
            code,
            self.file,
            span,
            format!("`{name}` should use {style}"),
        )
        .with_hint("rename the declaration and its uses together");
        diagnostic.severity = Severity::Warning;
        self.diagnostics.push(diagnostic);
    }
}

#[cfg(test)]
mod tests {
    use super::snake_case;

    #[test]
    fn naming_allows_digits_and_leading_underscore() {
        for name in [
            "next_f32",
            "parallel_for_2d",
            "_internal",
            "any",
            "compare_exchange",
        ] {
            assert!(snake_case(name, false));
        }
        for name in ["readText", "read__text", "read_"] {
            assert!(!snake_case(name, false));
        }
        assert!(snake_case("PI_F32", true));
        assert!(!snake_case("max_size", true));
    }
}
