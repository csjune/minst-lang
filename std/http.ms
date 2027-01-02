// std.http — HTTP/HTTPS client backed on-demand by lml/http (OpenSSL 3 on Linux, WinHTTP on Windows)

use std.str

pub type ParsedUrl {
    pub secure: bool
    pub host: str
    pub port: u16
    pub target: str
}

pub type HttpResponse {
    pub status: i32
    pub body: [u8]

    pub fn body_text(self) -> Result<str, str> {
        return str.from_bytes(self.body)
    }
}

pub fn parse_url(url: str) -> Result<ParsedUrl, str> {
    if !str.is_c_string(url) {
        return err("invalid URL")
    }
    var secure = false
    var rest = ""
    if str.starts_with(url, "https://") {
        secure = true
        rest = str.slice(url, 8, len(url)) ?? ""
    } else if str.starts_with(url, "http://") {
        secure = false
        rest = str.slice(url, 7, len(url)) ?? ""
    } else {
        return err("url must start with http:// or https://")
    }
    if len(rest) == 0 {
        return err("url missing host")
    }

    // Only literal separators count: keep percent-encoded octets untouched.
    let end = str.index_of(rest, "#") ?? len(rest)
    var split = end
    let slash = str.index_of(rest, "/") ?? end
    if slash < split {
        split = slash
    }
    let query = str.index_of(rest, "?") ?? end
    if query < split {
        split = query
    }

    let authority = str.slice(rest, 0, split) ?? ""
    var target = "/"
    if split < end {
        let suffix = str.slice(rest, split, end) ?? ""
        if split == query {
            target = "/{suffix}"
        } else {
            target = suffix
        }
    }

    // A colon in a bracketed literal belongs to the host. Only the
    // separator after the closing bracket can start a decimal port.
    let bracketed = str.starts_with(authority, "[")
    var host_end = len(authority)
    if bracketed {
        let some(close) = str.index_of(authority, "]") else {
            return err("unterminated ipv6 host bracket")
        }
        host_end = close + 1
        if host_end < len(authority) && str.byte_at(authority, host_end) != some(58) {
            return err("invalid ipv6 authority")
        }
    } else {
        host_end = str.index_of(authority, ":") ?? len(authority)
    }
    if host_end == 0 || (bracketed && host_end == 2) {
        return err("invalid host or port")
    }
    for i in 0..host_end {
        let b = str.byte_at(authority, i) ?? 0
        if b <= 32 ||
        b == 127 ||
        b == 34 ||
        b == 60 ||
        b == 62 ||
        b == 64 ||
        b == 92 ||
        b == 94 ||
        b == 96 ||
        b == 123 ||
        b == 124 ||
        b == 125 ||
        (b == 91 && i != 0) ||
        (b == 93 && (!bracketed || i != host_end - 1)) {
            return err("invalid host or port")
        }
    }
    let host = str.slice(authority, 0, host_end) ?? ""
    var port: u16 = 80
    if secure {
        port = 443
    }
    if host_end < len(authority) {
        let text = str.slice(authority, host_end + 1, len(authority)) ?? ""
        for i in 0..len(text) {
            let b = str.byte_at(text, i) ?? 0
            if b < 48 || b > 57 {
                return err("invalid host or port")
            }
        }
        port = parse<u16>(text)?
        if port == 0 {
            return err("invalid host or port")
        }
    }

    for i in 0..len(target) {
        let b = str.byte_at(target, i) ?? 0
        if b <= 32 || b == 127 {
            return err("invalid URL target")
        }
    }

    return ok(ParsedUrl {
            secure,
            host,
            port,
            target
        })
}

extern fn __minst_http_request(
    method: str,
    host: str,
    port: u16,
    secure: bool,
    target: str,
    headers: str,
    body: [u8],
    timeout_ms: i32,
    mut status: i32
) -> Result<[u8], str>

pub fn request(
    method: str,
    url: str,
    headers: str,
    body: [u8],
    timeout_ms: i32
) -> Result<HttpResponse, str> {
    if !str.is_c_string(method) || !str.is_c_string(headers) || len(body) > 2147483647 {
        return err("invalid HTTP request")
    }
    let parsed = parse_url(url)?
    var status: i32 = 0
    let resp_body = __minst_http_request(
        method,
        parsed.host,
        parsed.port,
        parsed.secure,
        parsed.target,
        headers,
        body,
        timeout_ms,
        mut status
    )?
    return ok(HttpResponse { status, body: resp_body })
}

pub fn get(url: str) -> Result<HttpResponse, str> {
    let empty: [u8] = []
    return request("GET", url, "", empty, 30000)
}

pub fn post(url: str, body: str, content_type: str) -> Result<HttpResponse, str> {
    var hdrs = ""
    if len(content_type) > 0 {
        for i in 0..len(content_type) {
            let b = str.byte_at(content_type, i) ?? 0
            if b < 32 || b == 127 {
                return err("invalid content type")
            }
        }
        hdrs = "Content-Type: {content_type}\r\n"
    }
    return request("POST", url, hdrs, str.to_bytes(body), 30000)
}
