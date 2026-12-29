use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub line: usize,
    pub col: usize,
    pub offset: usize,
    pub len: usize,
}

impl Span {
    pub fn new(line: usize, col: usize, offset: usize, len: usize) -> Self {
        Self {
            line,
            col,
            offset,
            len,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub file: String,
    pub span: Span,
    pub message: String,
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn error(
        code: impl Into<String>,
        file: impl Into<String>,
        span: Span,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Error,
            file: file.into(),
            span,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn format_text(&self) -> String {
        self.format_text_with_source(None)
    }

    pub fn format_text_with_source(&self, source: Option<&str>) -> String {
        let snippet = source.and_then(|src| {
            let line = source_lines(src).nth(self.span.line.checked_sub(1)?)?;
            Some((src, line))
        });
        self.format_snippet(snippet)
    }

    fn format_snippet(&self, snippet: Option<(&str, &str)>) -> String {
        let mut out = format!(
            "{}:{}:{}: {}[{}]: {}",
            self.file,
            self.span.line,
            self.span.col,
            self.severity.as_str(),
            self.code,
            self.message
        );
        if let Some((src, line_str)) = snippet {
            let line_no = self.span.line.to_string();
            let pad = " ".repeat(line_no.len());
            let col_idx = self.span.col.saturating_sub(1);
            let caret_pad: String = line_str
                .chars()
                .take(col_idx)
                .map(|c| if c == '\t' { '\t' } else { ' ' })
                .collect();
            // Spans use byte offsets. Underline scalars on this line only,
            // including for multibyte tokens or multiline interpolations.
            let underline_len = src
                .get(self.span.offset..self.span.offset.saturating_add(self.span.len))
                .and_then(|text| text.lines().next())
                .map_or(1, |text| text.chars().count());
            let carets = if underline_len <= 1 {
                "^".to_string()
            } else {
                format!("^{}", "~".repeat(underline_len - 1))
            };
            out.push_str(&format!(
                "\n  {} | {}\n  {} | {}{}",
                line_no, line_str, pad, caret_pad, carets
            ));
        }
        if let Some(hint) = &self.hint {
            out.push_str(&format!("\n  hint: {}", hint));
        }
        out
    }

    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push('{');
        out.push_str(&format!("\"code\":{},", json_escape(&self.code)));
        out.push_str(&format!(
            "\"severity\":{},",
            json_escape(self.severity.as_str())
        ));
        out.push_str(&format!("\"file\":{},", json_escape(&self.file)));
        out.push_str(&format!("\"line\":{},", self.span.line));
        out.push_str(&format!("\"col\":{},", self.span.col));
        out.push_str(&format!("\"len\":{},", self.span.len));
        out.push_str(&format!("\"message\":{}", json_escape(&self.message)));
        if let Some(hint) = &self.hint {
            out.push_str(&format!(",\"hint\":{}", json_escape(hint)));
        }
        out.push('}');
        out
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.format_text())
    }
}

pub fn format_diagnostics_text(diagnostics: &[Diagnostic]) -> String {
    diagnostics
        .iter()
        .map(Diagnostic::format_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn source_lines(source: &str) -> std::str::Lines<'_> {
    source.strip_prefix('\u{feff}').unwrap_or(source).lines()
}

pub fn format_diagnostics_text_with_sources(
    diagnostics: &[Diagnostic],
    sources: &HashMap<String, String>,
) -> String {
    if let [d] = diagnostics {
        return d.format_text_with_source(sources.get(&d.file).map(String::as_str));
    }
    // Diagnostics may revisit earlier lines or interleave modules. Scan each
    // source only as far as needed and reuse the borrowed lines in input order.
    let mut files = HashMap::new();
    let mut out = String::new();
    for (i, d) in diagnostics.iter().enumerate() {
        let snippet = sources.get(&d.file).and_then(|src| {
            let index = d.span.line.checked_sub(1)?;
            let (seen, rest) = files
                .entry(d.file.as_str())
                .or_insert_with(|| (Vec::new(), source_lines(src)));
            if index >= seen.len() {
                seen.extend(rest.by_ref().take(d.span.line - seen.len()));
            }
            Some((src.as_str(), *seen.get(index)?))
        });
        if i != 0 {
            out.push('\n');
        }
        out.push_str(&d.format_snippet(snippet));
    }
    out
}

pub fn format_diagnostics_json(diagnostics: &[Diagnostic]) -> String {
    let ok = diagnostics.iter().all(|d| d.severity != Severity::Error);
    let items = diagnostics
        .iter()
        .map(Diagnostic::to_json)
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"ok\":{},\"diagnostics\":[{}]}}", ok, items)
}

/// Computes Levenshtein edit distance between two UTF-8 strings.
pub fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    edit_distance(&a, &b, a.len().max(b.len()), &mut Vec::new())
}

// A path costing at most limit edits stays within limit cells of the
// diagonal. Return a larger value as soon as no such path remains.
fn edit_distance(mut a: &[char], mut b: &[char], limit: usize, row: &mut Vec<usize>) -> usize {
    if a.len().abs_diff(b.len()) > limit {
        return limit + 1;
    }
    while !a.is_empty() && a.first() == b.first() {
        a = &a[1..];
        b = &b[1..];
    }
    while !a.is_empty() && a.last() == b.last() {
        a = &a[..a.len() - 1];
        b = &b[..b.len() - 1];
    }
    if a.is_empty() || b.is_empty() {
        return a.len() + b.len();
    }
    row.clear();
    row.extend(0..=b.len());
    for (i, &ca) in a.iter().enumerate() {
        let start = i.saturating_sub(limit);
        let end = (i + 1 + limit).min(b.len());
        let mut diagonal = row[start];
        row[start] = if start == 0 { i + 1 } else { limit + 1 };
        let mut best = row[start];
        for j in start..end {
            let previous = row[j + 1];
            let cost = diagonal + usize::from(ca != b[j]);
            row[j + 1] = cost.min(1 + previous.min(row[j]));
            best = best.min(row[j + 1]);
            diagonal = previous;
        }
        if best > limit {
            return limit + 1;
        }
        if end < b.len() {
            row[end + 1] = limit + 1;
        }
    }
    row[b.len()]
}

/// Finds the closest candidate to `query` within a tight edit-distance threshold for "did you mean?" hints.
pub fn suggest_closest<'a>(
    query: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    let ascii = query.is_ascii();
    let q_lower: Vec<_> = query.chars().map(|ch| ch.to_ascii_lowercase()).collect();
    let mut candidate = Vec::new();
    let mut row = Vec::new();
    let mut max_dist = match q_lower.len() {
        0..=2 => 1,
        3..=6 => 2,
        _ => 3,
    };
    let mut best: Option<(usize, &str)> = None;
    for cand in candidates {
        if cand == query || cand.starts_with("__minst_") {
            continue;
        }
        if ascii && query.len().abs_diff(cand.len()) > max_dist && cand.is_ascii() {
            continue;
        }
        candidate.clear();
        candidate.extend(cand.chars().map(|ch| ch.to_ascii_lowercase()));
        let d = edit_distance(&q_lower, &candidate, max_dist, &mut row);
        if d <= max_dist && best.is_none_or(|old| (d, cand) < old) {
            best = Some((d, cand));
            max_dist = d;
        }
    }
    best.map(|(_, s)| s.to_string())
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    push_json_string_content(&mut out, s);
    out.push('"');
    out
}

pub(crate) fn push_json_string_content(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestion_limits_match_full_distances_and_break_ties_by_name() {
        let words = [
            "",
            "a",
            "ab",
            "abc",
            "acb",
            "xy",
            "abcd",
            "aXbcd",
            "abXXcd",
            "xybc",
            "a한🍊",
            "한🍊",
            "a한x",
            "🍊한",
            "measurements",
            "measurments",
        ];
        let mut row = Vec::new();
        for a in words {
            for b in words {
                let full = levenshtein(a, b);
                let left: Vec<_> = a.chars().collect();
                let right: Vec<_> = b.chars().collect();
                for limit in 0..=3 {
                    let d = edit_distance(&left, &right, limit, &mut row);
                    assert_eq!(d.min(limit + 1), full.min(limit + 1), "{a} {b} {limit}");
                }
            }
        }
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("한글", "한🍊"), 1);
        for names in [["foO", "FOO", "foo"], ["foo", "FOO", "foO"]] {
            assert_eq!(suggest_closest("foo", names).as_deref(), Some("FOO"));
        }
        assert_eq!(suggest_closest("ab", ["cd"]), None);
        assert_eq!(
            suggest_closest("abcdef", ["abxyef"]).as_deref(),
            Some("abxyef")
        );
        assert_eq!(
            suggest_closest("abcdefgh", ["xyzdefgh"]).as_deref(),
            Some("xyzdefgh")
        );
        assert_eq!(suggest_closest("__minst_test", ["__minst_tst"]), None);
    }

    #[test]
    fn batch_snippets_match_individual_diagnostics_in_any_order() {
        let a = "\u{feff}한글\r\n\tone\r\ntwo\r\n";
        let b = "\n🍊x";
        let sources = HashMap::from([
            ("a".to_owned(), a.to_owned()),
            ("b".to_owned(), b.to_owned()),
        ]);
        let diags = [
            Diagnostic::error("E1", "a", Span::new(3, 1, a.find("two").unwrap(), 3), "end"),
            Diagnostic::error("E2", "b", Span::new(2, 1, 1, 5), "scalar"),
            Diagnostic::error("E3", "a", Span::new(1, 1, 3, 6), "start").with_hint("hint"),
            Diagnostic::error("E4", "missing", Span::new(1, 1, 0, 1), "unavailable"),
            Diagnostic::error("E5", "a", Span::new(2, 2, a.find("one").unwrap(), 7), "tab"),
            Diagnostic::error("E6", "b", Span::default(), "no location"),
            Diagnostic::error("E7", "a", Span::new(4, 1, a.len(), 0), "eof"),
            Diagnostic::error("E8", "b", Span::new(2, 2, 5, 1), "again"),
        ];
        for n in 0..=diags.len() {
            let expected = diags[..n]
                .iter()
                .map(|d| d.format_text_with_source(sources.get(&d.file).map(String::as_str)))
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(
                format_diagnostics_text_with_sources(&diags[..n], &sources),
                expected
            );
        }
    }
}
