//! Minimal JSON codec shared by editor messages and project configuration.
use crate::diagnostic::json_escape;

#[derive(Debug, Clone)]
pub(crate) enum JsonVal {
    Null,
    Bool(bool),
    Num(i64),
    // Preserve decimals and integers outside i64 without rounding protocol data.
    NumberLiteral(String),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    pub(crate) fn obj(entries: Vec<(&str, JsonVal)>) -> Self {
        JsonVal::Obj(
            entries
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    }

    pub(crate) fn get(&self, key: &str) -> Option<&JsonVal> {
        if let JsonVal::Obj(entries) = self {
            entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }

    pub(crate) fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn get_i64(&self, key: &str) -> Option<i64> {
        match self.get(key)? {
            JsonVal::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(xs) => Some(xs),
            _ => None,
        }
    }

    pub(crate) fn to_json_string(&self) -> String {
        match self {
            JsonVal::Null => "null".to_string(),
            JsonVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            JsonVal::Num(n) => n.to_string(),
            JsonVal::NumberLiteral(s) => s.clone(),
            JsonVal::Str(s) => json_escape(s),
            JsonVal::Arr(xs) => {
                let inner: Vec<String> = xs.iter().map(JsonVal::to_json_string).collect();
                format!("[{}]", inner.join(","))
            }
            JsonVal::Obj(entries) => {
                let inner: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| format!("{}:{}", json_escape(k), v.to_json_string()))
                    .collect();
                format!("{{{}}}", inner.join(","))
            }
        }
    }
}

pub(crate) const MAX_JSON_DEPTH: usize = 128;

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

pub(crate) fn parse_json_result(src: &str) -> Result<JsonVal, &'static str> {
    let mut p = JsonParser {
        bytes: src.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let value = p.parse_value()?;
    p.skip_ws();
    if p.pos == p.bytes.len() {
        Ok(value)
    } else {
        Err("trailing characters in JSON")
    }
}

pub(crate) fn parse_json(src: &str) -> Option<JsonVal> {
    parse_json_result(src).ok()
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self) -> Result<JsonVal, &'static str> {
        if self.depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded");
        }
        self.skip_ws();
        let b = *self.bytes.get(self.pos).ok_or("unexpected end of JSON")?;
        match b {
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b'"' => self.parse_str().map(JsonVal::Str),
            b't' if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonVal::Bool(true))
            }
            b'f' if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonVal::Bool(false))
            }
            b'n' if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonVal::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => Err("unexpected JSON token"),
        }
    }

    fn parse_obj(&mut self) -> Result<JsonVal, &'static str> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded");
        }
        self.depth += 1;
        let res = self.parse_obj_body();
        self.depth -= 1;
        res
    }

    fn parse_obj_body(&mut self) -> Result<JsonVal, &'static str> {
        self.pos += 1;
        self.skip_ws();
        let mut out = Vec::new();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonVal::Obj(out));
        }
        loop {
            self.skip_ws();
            let k = self.parse_str()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err("expected ':' in JSON object");
            }
            self.pos += 1;
            let v = self.parse_value()?;
            out.push((k, v));
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(out));
                }
                _ => return Err("expected ',' or '}' in JSON object"),
            }
        }
    }

    fn parse_arr(&mut self) -> Result<JsonVal, &'static str> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded");
        }
        self.depth += 1;
        let res = self.parse_arr_body();
        self.depth -= 1;
        res
    }

    fn parse_arr_body(&mut self) -> Result<JsonVal, &'static str> {
        self.pos += 1;
        self.skip_ws();
        let mut out = Vec::new();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonVal::Arr(out));
        }
        loop {
            let v = self.parse_value()?;
            out.push(v);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(out));
                }
                _ => return Err("expected ',' or ']' in JSON array"),
            }
        }
    }

    fn hex_quad(&mut self) -> Result<u32, &'static str> {
        let digits = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or("truncated unicode escape")?;
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err("invalid hex digits in unicode escape");
        }
        self.pos += 4;
        let s = std::str::from_utf8(digits).map_err(|_| "invalid UTF-8 in unicode escape")?;
        u32::from_str_radix(s, 16).map_err(|_| "invalid hex escape")
    }

    fn parse_str(&mut self) -> Result<String, &'static str> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("expected JSON string");
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            // Quotes, escapes and controls are ASCII. Copy each UTF-8 run once,
            // even for large didOpen and full-text didChange messages.
            let start = self.pos;
            while let Some(&b) = self.bytes.get(self.pos) {
                if matches!(b, b'"' | b'\\' | 0..=31) {
                    break;
                }
                self.pos += 1;
            }
            out.push_str(
                std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| "invalid UTF-8 in JSON string")?,
            );
            let delimiter = *self.bytes.get(self.pos).ok_or("unterminated JSON string")?;
            self.pos += 1;
            match delimiter {
                b'"' => return Ok(out),
                b'\\' => {}
                _ => return Err("unescaped control character in JSON string"),
            }
            let esc = *self
                .bytes
                .get(self.pos)
                .ok_or("unterminated escape in JSON string")?;
            self.pos += 1;
            out.push(match esc {
                b'"' | b'\\' | b'/' => esc as char,
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'b' => '\x08',
                b'f' => '\x0C',
                b'u' => {
                    let code = self.hex_quad()?;
                    let scalar = if (0xd800..=0xdbff).contains(&code) {
                        if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u".as_slice()) {
                            return Err("unpaired high surrogate in JSON string");
                        }
                        self.pos += 2;
                        let low = self.hex_quad()?;
                        if !(0xdc00..=0xdfff).contains(&low) {
                            return Err("invalid low surrogate in JSON string");
                        }
                        0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00)
                    } else {
                        code
                    };
                    char::from_u32(scalar).ok_or("invalid Unicode scalar in JSON string")?
                }
                _ => return Err("invalid escape sequence in JSON string"),
            });
        }
    }

    fn digits(&mut self) -> Result<(), &'static str> {
        let start = self.pos;
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        if self.pos > start {
            Ok(())
        } else {
            Err("expected digits in JSON number")
        }
    }

    fn parse_num(&mut self) -> Result<JsonVal, &'static str> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'0') {
            self.pos += 1;
        } else {
            self.digits()?;
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid UTF-8 in JSON number")?;
        Ok(match slice.parse() {
            Ok(n) => JsonVal::Num(n),
            Err(_) => JsonVal::NumberLiteral(slice.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_documents_preserve_non_integer_numbers_and_text() {
        let text = "편집 내용🚀\n\\\"".repeat(8192);
        let body = format!(
            r#"{{"text":{},"version":-1,"scale":1.25e+2,"big":9223372036854775808}}"#,
            json_escape(&text),
        );
        let message = parse_json(&format!("  {body}\n")).unwrap();
        assert_eq!(message.get_str("text"), Some(text.as_str()));
        assert_eq!(message.get_i64("version"), Some(-1));
        assert_eq!(message.get_i64("scale"), None);
        assert_eq!(message.get_i64("big"), None);
        assert_eq!(message.to_json_string(), body);
    }

    #[test]
    fn reject_incomplete_and_malformed_values() {
        for input in [
            "{} {}",
            "trueX",
            "00",
            "-01",
            "-",
            "1.",
            "1e-",
            "1.e2",
            "[1,]",
            "\"a\nb\"",
            r#""\u+123""#,
            r#""\uDC00""#,
            r#""\uD800""#,
            "\"missing",
        ] {
            assert!(parse_json(input).is_none(), "{input:?}");
        }
    }

    #[test]
    fn enforces_max_nesting_depth_for_arrays_and_objects() {
        let ok_arr = format!(
            "{}{}",
            "[".repeat(MAX_JSON_DEPTH),
            "]".repeat(MAX_JSON_DEPTH)
        );
        assert!(parse_json_result(&ok_arr).is_ok());

        let deep_arr = format!(
            "{}{}",
            "[".repeat(MAX_JSON_DEPTH + 1),
            "]".repeat(MAX_JSON_DEPTH + 1)
        );
        assert_eq!(
            parse_json_result(&deep_arr).unwrap_err(),
            "JSON nesting depth exceeded"
        );
        assert!(parse_json(&deep_arr).is_none());

        let deep_obj = format!(
            "{}1{}",
            r#"{"a":"#.repeat(MAX_JSON_DEPTH + 1),
            "}".repeat(MAX_JSON_DEPTH + 1)
        );
        assert_eq!(
            parse_json_result(&deep_obj).unwrap_err(),
            "JSON nesting depth exceeded"
        );
    }
}
