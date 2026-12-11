//! Patch exactly one value of a client body — `model` — without touching a byte
//! around it (HYP-413 §5, AC-2).
//!
//! # Why this is byte surgery and not `serde_json`
//!
//! The router's contract is "the upstream receives the client's body, except that
//! `model` names the upstream model of the target that serves it"
//! (`docs/api.md §1`). A `serde_json::Value` round trip cannot make that promise:
//! it reorders keys (`serde_json` without `preserve_order` is a `BTreeMap`), it
//! normalises numbers (`0.70` → `0.7`), it un-escapes `\u00e9`, and it re-escapes
//! whatever it thinks is non-ASCII. `tests/proxy.rs` pins both planes to
//! byte-identity apart from `model` for that reason; the decision body carries
//! `state` — free-form text or an arbitrary JSON value — so a round trip would also
//! rewrite the payload Verathos reads.
//!
//! So: locate the **top-level** `"model"` member by scanning JSON structure
//! (string / number / object / array nesting only, no value materialisation), then
//! splice the replacement string into the same slice of bytes. Everything else is
//! `&body[..start]` + new string + `&body[end..]`.
//!
//! # What it refuses to do
//!
//! It returns `None` — "I cannot patch this, send the bytes unchanged" — when the
//! structure is not a flat object member it can locate unambiguously. A body the
//! router cannot patch is **not** a body it may rewrite by guessing: the caller
//! then sends the original bytes, which is the pre-HYP-413 behaviour and never
//! worse than it.
//!
//! A `"model"` key that appears **inside** `state` (or any other nested value) is
//! left alone: the scan tracks depth and only accepts depth-1 members.
//!
//! # What the caller guarantees
//!
//! `with_model` is only ever handed a body the proxy has already parsed as a JSON
//! object to route on, so "the whole document is well-formed" is a precondition, not
//! a hope. The scanner still verifies the parts it touches (the key, the colon, the
//! string value, its terminator) and falls back to the original bytes rather than
//! producing a body that differs from the client's in more than the model value.

use axum::body::Bytes;

/// Replace the value of the top-level `"model"` member with `upstream_model`.
///
/// Returns `None` when the member is absent, is not a string, or when the body is
/// not an object this scanner can walk. The caller keeps the original bytes then.
///
/// The replacement is JSON-escaped, so an `upstream_model` containing `"` or `\`
/// (rejected by the admin validator, but the data plane is not the place to trust
/// that) still produces valid JSON rather than a broken body.
pub fn with_model(body: &Bytes, upstream_model: &str) -> Option<Bytes> {
    let (start, end) = model_value_span(body)?;
    let mut out = Vec::with_capacity(body.len() + upstream_model.len() + 2);
    out.extend_from_slice(&body[..start]);
    escape_into(&mut out, upstream_model);
    out.extend_from_slice(&body[end..]);
    Some(Bytes::from(out))
}

/// Byte span **including the quotes** of the top-level `"model"` string value.
fn model_value_span(body: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0usize;
    // Leading whitespace, then the opening brace of the object.
    index = skip_ws(body, index);
    if body.get(index)? != &b'{' {
        return None;
    }
    index += 1;

    loop {
        index = skip_ws(body, index);
        match body.get(index)? {
            b'}' => return None, // walked the whole object without finding `model`
            b',' => {
                index += 1;
                continue;
            }
            b'"' => {}
            _ => return None, // malformed — do not guess
        }

        // Key string.
        let (key_start, key_end) = string_span(body, index)?;
        let is_model = &body[key_start + 1..key_end - 1] == b"model";
        index = skip_ws(body, key_end);
        if body.get(index)? != &b':' {
            return None;
        }
        index = skip_ws(body, index + 1);

        if !is_model {
            // Skip the value by structure, never by materialising it.
            index = skip_value(body, index)?;
            continue;
        }

        // The member we want: it must be a string to be a model name.
        if body.get(index)? != &b'"' {
            return None;
        }
        let (value_start, value_end) = string_span(body, index)?;
        return Some((value_start, value_end));
    }
}

/// Span of the JSON string literal starting at `start` (which must be `"`),
/// ending **just past** the closing quote.
fn string_span(body: &[u8], start: usize) -> Option<(usize, usize)> {
    if body.get(start)? != &b'"' {
        return None;
    }
    let mut index = start + 1;
    while let Some(byte) = body.get(index) {
        match byte {
            // A backslash escapes exactly the next byte, so `\"` cannot end the
            // string. A `\uXXXX` escape is four extra bytes the loop walks anyway.
            b'\\' => index += 2,
            b'"' => return Some((start, index + 1)),
            _ => index += 1,
        }
    }
    None // unterminated
}

/// Advance past one JSON value starting at `start`, honouring nesting and strings.
fn skip_value(body: &[u8], start: usize) -> Option<usize> {
    match body.get(start)? {
        b'"' => string_span(body, start).map(|(_, end)| end),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut index = start;
            while let Some(byte) = body.get(index) {
                match byte {
                    b'"' => {
                        let (_, end) = string_span(body, index)?;
                        index = end;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(index + 1);
                        }
                    }
                    _ => {}
                }
                index += 1;
            }
            None
        }
        _ => {
            // A scalar: run to the next delimiter that is not inside a string.
            let mut index = start;
            while let Some(byte) = body.get(index) {
                match byte {
                    b',' | b'}' | b']' => break,
                    _ => index += 1,
                }
            }
            Some(index)
        }
    }
}

fn skip_ws(body: &[u8], mut index: usize) -> usize {
    while let Some(byte) = body.get(index) {
        if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
            index += 1;
        } else {
            break;
        }
    }
    index
}

/// Minimal JSON string escaping for a model id (`"` and `\` and control chars).
fn escape_into(out: &mut Vec<u8>, value: &str) {
    out.push(b'"');
    for byte in value.bytes() {
        match byte {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            0x00..=0x1f => out.extend_from_slice(format!("\\u{byte:04x}").as_bytes()),
            other => out.push(other),
        }
    }
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(body: &str, model: &str) -> Option<String> {
        with_model(&Bytes::from(body.to_string()), model)
            .map(|bytes| String::from_utf8(bytes.to_vec()).expect("still UTF-8"))
    }

    #[test]
    fn only_the_model_value_changes() {
        // Deliberately hostile: float form, a unicode escape, raw UTF-8, an unknown
        // field and a nested object that also has a `model` key.
        let body = concat!(
            r#"{"model":"d3-mini","#,
            r#""state":"Bạn là 🌏 khách \"tức giận\"","#,
            r#""questions":{"team":{"type":"choice","model":"do-not-touch"}},"#,
            r#""temperature":0.70,"n":12345678901234}"#
        );
        let patched = patch(body, "d3-flash").expect("top-level model is patchable");
        let expected = body.replacen(r#""model":"d3-mini""#, r#""model":"d3-flash""#, 1);
        assert_eq!(patched, expected);
        // The nested `model` is still the client's value — depth 2 is not touched.
        assert!(patched.contains(r#""model":"do-not-touch""#));
    }

    #[test]
    fn key_order_and_whitespace_survive() {
        let body = "{\n  \"state\": \"x\",\n  \"model\" : \"kev-4b\",\n  \"questions\": {}\n}";
        let patched = patch(body, "d3-mini").unwrap();
        assert_eq!(
            patched,
            "{\n  \"state\": \"x\",\n  \"model\" : \"d3-mini\",\n  \"questions\": {}\n}"
        );
    }

    #[test]
    fn model_can_be_the_first_member_and_the_last() {
        assert_eq!(
            patch(r#"{"model":"a","x":1}"#, "b").unwrap(),
            r#"{"model":"b","x":1}"#
        );
        assert_eq!(
            patch(r#"{"x":1,"model":"a"}"#, "b").unwrap(),
            r#"{"x":1,"model":"b"}"#
        );
    }

    #[test]
    fn a_value_that_looks_like_a_model_key_is_not_mistaken_for_one() {
        // `"model"` inside a string value at depth 1 must not be matched.
        let body = r#"{"state":"{\"model\":\"trap\"}","model":"real"}"#;
        let patched = patch(body, "upstream").unwrap();
        assert_eq!(
            patched,
            r#"{"state":"{\"model\":\"trap\"}","model":"upstream"}"#
        );
    }

    #[test]
    fn an_unpatchable_body_is_left_alone() {
        // Not an object / no model / model not a string.
        assert_eq!(patch(r#"["model"]"#, "b"), None);
        assert_eq!(patch(r#"{"x":1}"#, "b"), None);
        assert_eq!(patch(r#"{"model":42}"#, "b"), None);
        assert_eq!(patch(r#"{"model":{"id":"a"}}"#, "b"), None);
        // The model string itself is unterminated: no span, no guess.
        assert_eq!(patch(r#"{"model":"a"#, "b"), None);
        assert_eq!(patch("{\"model\":\"", "b"), None);
        // An unterminated **key** is just as unspliceable.
        assert_eq!(patch("{\"model\"", "b"), None);
        assert_eq!(patch("", "b"), None);
    }

    #[test]
    fn a_truncated_object_with_a_complete_model_string_is_still_a_span() {
        // `{"model":"a"` has a complete string value but no closing brace. The
        // scanner returns the span (it only needs the value's own boundaries), which
        // is harmless **because the caller never reaches here with such a body**: the
        // proxy parses the body as a JSON object before routing and answers
        // `400 invalid_request` otherwise (`docs/api.md §1`). Pinned so the
        // assumption is visible rather than implied.
        assert_eq!(
            patch(r#"{"model":"a""#, "b"),
            Some(r#"{"model":"b""#.into())
        );
    }

    #[test]
    fn the_replacement_is_json_escaped() {
        assert_eq!(
            patch(r#"{"model":"a"}"#, "a\"b\\c").unwrap(),
            r#"{"model":"a\"b\\c"}"#
        );
    }
}
