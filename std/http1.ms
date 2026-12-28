// Static plaintext HTTP/1. For HTTPS, use std.http instead.
use std.str

extern fn __minst_http1_post_json(url: str, body: str) -> str?

pub fn post_json(url: str, body: str) -> Result<str, str> {
    if !str.is_c_string(url) || !str.starts_with(url, "http://") || len(body) > 2147483647 {
        return err("invalid plaintext HTTP request")
    }
    match __minst_http1_post_json(url, body) {
        some(response) => {
            if !__minst_text_valid(response) {
                return err("invalid UTF-8")
            }
            return ok(response)
        }
        none => return err("HTTP/1 request failed or non-2xx response")
    }
}
