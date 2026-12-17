//! JSON extension — jimtcl-compatible `::rtcl::json::decode` and `::rtcl::json::encode`.
//!
//! ## Commands
//!
//! - `::rtcl::json::decode ?-index? ?-null string? ?-schema? json-string`
//! - `::rtcl::json::encode value ?schema?`
//!
//! Also available as ensemble: `json decode ...`, `json encode ...`.

use crate::error::{Error, ErrorCode, Result};
use crate::interp::Interp;
use crate::value::{DictMap, Value};
use core::fmt::Write as _;

/// Invalid-input runtime error (the shape every JSON failure uses).
fn invalid(msg: impl Into<String>) -> Error {
    Error::runtime(msg, ErrorCode::InvalidOp)
}

fn usage(name: &'static str) -> Error {
    Error::wrong_args_with_usage(name, 1, 0, crate::interp::registry::usage(name))
}

// ── Public entry points ────────────────────────────────────────

/// `json` ensemble — dispatches to `decode` / `encode`.
pub fn cmd_json(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args("json", 2, args.len()));
    }
    match args[1].as_str() {
        "decode" => cmd_json_decode(interp, args),
        "encode" => cmd_json_encode(interp, args),
        other => Err(invalid(format!(
            "unknown json subcommand \"{}\": must be decode or encode",
            other
        ))),
    }
}

/// `::rtcl::json::decode ?-index? ?-null string? ?-schema? json-string`
pub fn cmd_json_decode(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Parse options — skip args[0] ("json") and args[1] ("decode")
    let start = usize::from(args.get(1).is_some_and(|v| v.as_str() == "decode")) + 1;
    let mut index_mode = false;
    let mut null_value = "null".to_string();
    let mut schema_mode = false;
    let mut i = start;
    while let Some(arg) = args.get(i) {
        match arg.as_str() {
            "-index" => index_mode = true,
            "-null" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    return Err(invalid("-null requires a value"));
                };
                null_value = v.as_str().to_string();
            }
            "-schema" => schema_mode = true,
            _ => break,
        }
        i += 1;
    }
    if i >= args.len() {
        return Err(usage("::rtcl::json::decode"));
    }
    let json_str = args[i].as_str();
    if json_str.is_empty() {
        return Err(invalid("empty JSON string"));
    }
    let mut parser = JsonParser::new(json_str, schema_mode);
    let (value, schema) = parser.parse_root(&null_value, index_mode)?;
    if schema_mode {
        Ok(Value::from_list_cached(vec![
            value,
            Value::from_str(&schema),
        ]))
    } else {
        Ok(value)
    }
}

/// `::rtcl::json::encode value ?schema?`
pub fn cmd_json_encode(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let start = usize::from(args.get(1).is_some_and(|v| v.as_str() == "encode")) + 1;
    if args.len() <= start {
        return Err(usage("::rtcl::json::encode"));
    }
    let schema_str = args.get(start + 1).map_or("str", |v| v.as_str());
    let schema = parse_schema(schema_str)?;
    let mut buf = String::new();
    encode_value(&args[start], &schema, &mut buf)?;
    Ok(Value::from_str(&buf))
}

// ═══════════════════════════════════════════════════════════════
// JSON DECODER
// ═══════════════════════════════════════════════════════════════

/// Nesting limit for a decoded document and for encode schema text.
/// Nesting is *data* on both paths: the recursive descents ran the native
/// stack out at about 20,000 levels of `[` (a wasm instance traps far
/// sooner) — the depth of the result itself is no longer a problem, its
/// string form and teardown are iterative (value.rs).
const MAX_JSON_DEPTH: usize = 1000;

type Parsed = (Value, String);

struct JsonParser<'a> {
    text: &'a str,
    input: &'a [u8],
    pos: usize,
    build_schema: bool,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str, build_schema: bool) -> Self {
        JsonParser {
            text,
            input: text.as_bytes(),
            pos: 0,
            build_schema,
            depth: 0,
        }
    }

    /// One level of array/object nesting.
    fn nested(&mut self, f: impl FnOnce(&mut Self) -> Result<Parsed>) -> Result<Parsed> {
        self.depth += 1;
        let r = if self.depth > MAX_JSON_DEPTH {
            Err(invalid(format!(
                "invalid JSON string: nested more than {} levels",
                MAX_JSON_DEPTH
            )))
        } else {
            f(self)
        };
        self.depth -= 1;
        r
    }

    /// Return a schema string only when schema mode is active; empty otherwise.
    #[inline]
    fn schema(&self, s: &str) -> String {
        if self.build_schema {
            s.to_string()
        } else {
            String::new()
        }
    }

    fn schema_list(&self, head: &str, parts: &[String], braces: bool) -> String {
        if self.build_schema {
            join_schema(head, parts, braces)
        } else {
            String::new()
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.input.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.input.get(self.pos).copied()
    }

    fn parse_root(&mut self, null_val: &str, index_mode: bool) -> Result<Parsed> {
        match self.peek() {
            Some(b'{') => self.parse_object(null_val, index_mode),
            Some(b'[') => self.parse_array(null_val, index_mode),
            Some(_) => Err(invalid("root element must be an object or an array")),
            None => Err(invalid("empty JSON string")),
        }
    }

    fn parse_value(&mut self, null_val: &str, index_mode: bool) -> Result<Parsed> {
        match self.peek() {
            Some(b'{') => self.nested(|p| p.parse_object(null_val, index_mode)),
            Some(b'[') => self.nested(|p| p.parse_array(null_val, index_mode)),
            Some(b'"') => {
                let s = self.parse_string()?;
                Ok((Value::from_str(&s), self.schema("str")))
            }
            Some(b't') => self.parse_literal("true", "true", "bool"),
            Some(b'f') => self.parse_literal("false", "false", "bool"),
            Some(b'n') => self.parse_literal("null", null_val, "num"),
            Some(b'I') => self.parse_literal("Infinity", "Inf", "num"),
            Some(b'N') => self.parse_literal("NaN", "NaN", "num"),
            Some(b'-') => {
                if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == b'I' {
                    self.parse_literal("-Infinity", "-Inf", "num")
                } else {
                    self.parse_number()
                }
            }
            Some(c) if c == b'+' || c.is_ascii_digit() => self.parse_number(),
            Some(c) => Err(invalid(format!(
                "invalid JSON: unexpected character '{}'",
                c as char
            ))),
            None => Err(invalid("truncated JSON string")),
        }
    }

    /// Consume `,` (continuing) or the closing bracket (false); anything
    /// else is the generic malformed-JSON error.
    fn next_sep(&mut self, close: u8) -> Result<bool> {
        match self.peek() {
            Some(b',') => {
                self.pos += 1;
                Ok(true)
            }
            Some(b) if b == close => {
                self.pos += 1;
                Ok(false)
            }
            _ => Err(invalid("invalid JSON string")),
        }
    }

    fn parse_object(&mut self, null_val: &str, index_mode: bool) -> Result<Parsed> {
        self.expect(b'{')?;
        let mut entries = DictMap::ordered();
        let mut parts: Vec<String> = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok((Value::from_dict_cached(entries), self.schema("obj")));
        }
        loop {
            let key = self.parse_string()?;
            self.expect(b':')?;
            let (val, val_schema) = self.parse_value(null_val, index_mode)?;
            if self.build_schema {
                parts.push(key.clone());
                parts.push(val_schema);
            }
            entries.insert(key, val);
            if !self.next_sep(b'}')? {
                break;
            }
        }
        let schema = self.schema_list("obj", &parts, true);
        Ok((Value::from_dict_cached(entries), schema))
    }

    fn parse_array(&mut self, null_val: &str, index_mode: bool) -> Result<Parsed> {
        self.expect(b'[')?;
        let mut items: Vec<Value> = Vec::new();
        let mut schemas: Vec<String> = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            let empty = if index_mode {
                Value::from_dict_cached(DictMap::ordered())
            } else {
                Value::from_list_cached(vec![])
            };
            return Ok((empty, self.schema("list")));
        }
        loop {
            let (val, val_schema) = self.parse_value(null_val, index_mode)?;
            items.push(val);
            if self.build_schema {
                schemas.push(val_schema);
            }
            if !self.next_sep(b']')? {
                break;
            }
        }
        let schema = if !self.build_schema {
            String::new()
        } else if let Some(first) = schemas.first() {
            let plain = !["obj", "list", "mixed"]
                .iter()
                .any(|p| first.starts_with(p));
            if plain && schemas.iter().all(|s| s == first) {
                format!("list {first}")
            } else {
                join_schema("mixed", &schemas, false)
            }
        } else {
            "list".to_string()
        };
        if index_mode {
            let dict = DictMap::from_iter_with_order(
                true,
                items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (i.to_string(), v)),
            );
            Ok((Value::from_dict_cached(dict), schema))
        } else {
            Ok((Value::from_list_cached(items), schema))
        }
    }

    fn parse_string(&mut self) -> Result<String> {
        self.expect(b'"')?;
        let mut s = String::new();
        loop {
            let Some(ch) = self.text.get(self.pos..).and_then(|r| r.chars().next()) else {
                return Err(invalid("truncated JSON string"));
            };
            match ch {
                '"' => {
                    self.pos += 1;
                    return Ok(s);
                }
                '\\' => {
                    self.pos += 1;
                    self.parse_escape(&mut s)?;
                }
                c => {
                    s.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    fn parse_escape(&mut self, out: &mut String) -> Result<()> {
        let Some(&c) = self.input.get(self.pos) else {
            return Err(invalid("truncated JSON string"));
        };
        self.pos += 1;
        let mapped = match c {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{08}',
            b'f' => '\u{0C}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let cp = self.parse_hex4()?;
                let scalar = if (0xDC00..=0xDFFF).contains(&cp) {
                    return Err(invalid(format!("lone low surrogate \\u{:04X}", cp)));
                } else if (0xD800..=0xDBFF).contains(&cp) {
                    if self.input.get(self.pos..self.pos + 2) != Some(&b"\\u"[..]) {
                        return Err(invalid(format!("lone high surrogate \\u{:04X}", cp)));
                    }
                    self.pos += 2;
                    let low = self.parse_hex4()?;
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return Err(invalid(format!(
                            "invalid surrogate pair: \\u{:04X}\\u{:04X}",
                            cp, low
                        )));
                    }
                    0x10000 + ((cp as u32 - 0xD800) << 10) + (low as u32 - 0xDC00)
                } else {
                    cp as u32
                };
                char::from_u32(scalar)
                    .ok_or_else(|| invalid(format!("invalid unicode codepoint U+{:04X}", scalar)))?
            }
            c => {
                out.push('\\');
                c as char
            }
        };
        out.push(mapped);
        Ok(())
    }

    fn parse_hex4(&mut self) -> Result<u16> {
        let Some(hex) = self.input.get(self.pos..self.pos + 4) else {
            return Err(invalid("truncated unicode escape"));
        };
        let hex = std::str::from_utf8(hex).map_err(|_| invalid("invalid unicode escape"))?;
        self.pos += 4;
        u16::from_str_radix(hex, 16)
            .map_err(|_| invalid(format!("invalid unicode escape: \\u{hex}")))
    }

    fn skip_digits(&mut self) {
        while self.input.get(self.pos).is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
    }

    fn parse_number(&mut self) -> Result<Parsed> {
        let start = self.pos;
        if matches!(self.input.get(self.pos), Some(b'-' | b'+')) {
            self.pos += 1;
        }
        self.skip_digits();
        if self.input.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            self.skip_digits();
        }
        if matches!(self.input.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.input.get(self.pos), Some(b'-' | b'+')) {
                self.pos += 1;
            }
            self.skip_digits();
        }
        if self.pos == start {
            return Err(invalid("invalid JSON number"));
        }
        let num_str = std::str::from_utf8(&self.input[start..self.pos])
            .map_err(|_| invalid("invalid JSON number"))?;
        // Preserve original representation (jimtcl compat)
        Ok((Value::from_str(num_str), self.schema("num")))
    }

    fn parse_literal(&mut self, expected: &str, tcl_value: &str, schema: &str) -> Result<Parsed> {
        let eb = expected.as_bytes();
        if !self.input[self.pos..].starts_with(eb) {
            return Err(invalid("invalid JSON string"));
        }
        self.pos += eb.len();
        Ok((Value::from_str(tcl_value), self.schema(schema)))
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        self.skip_ws();
        if self.input.get(self.pos) == Some(&byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(invalid("invalid JSON string"))
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// JSON ENCODER
// ═══════════════════════════════════════════════════════════════

/// Append one schema word, brace-quoting it when needed (`braces_in_word`
/// covers `{`/`}` for object field schema words).
fn push_schema_part(out: &mut String, word: &str, braces_in_word: bool) {
    out.push(' ');
    if word.contains(' ') || (braces_in_word && (word.contains('{') || word.contains('}'))) {
        out.push('{');
        out.push_str(word);
        out.push('}');
    } else {
        out.push_str(word);
    }
}

/// `head` followed by space-separated schema parts.
fn join_schema(head: &str, parts: &[String], braces_in_word: bool) -> String {
    let mut out = String::from(head);
    for part in parts {
        push_schema_part(&mut out, part, braces_in_word);
    }
    out
}

/// Schema types for encoding.
#[derive(Debug, Clone)]
enum Schema {
    Str,
    Num,
    Bool,
    Obj(Vec<(String, Schema)>), // named fields + optional wildcard (key="*")
    List(Box<Schema>),
    Mixed(Vec<Schema>),
}

/// Parse a schema string into a Schema tree. The text is script-supplied
/// and `list` nests word by word (`list list list …`): each nesting level
/// is one recursive call, bounded by [`MAX_JSON_DEPTH`].
fn parse_schema(s: &str) -> Result<Schema> {
    parse_schema_at(s, 0)
}

fn parse_schema_at(s: &str, depth: usize) -> Result<Schema> {
    if depth > MAX_JSON_DEPTH {
        return Err(invalid(format!(
            "json: schema nested more than {} levels",
            MAX_JSON_DEPTH
        )));
    }
    let s = s.trim();
    if s.is_empty() {
        return Ok(Schema::Str);
    }
    let (keyword, rest) = split_first_word(s);
    Ok(match keyword {
        "obj" => Schema::Obj(parse_schema_fields(rest, depth)?),
        "list" => Schema::List(Box::new(if rest.is_empty() {
            Schema::Str
        } else {
            parse_schema_at(rest, depth + 1)?
        })),
        "mixed" => Schema::Mixed(
            split_tcl_words(rest)
                .iter()
                .map(|p| parse_schema_at(p, depth))
                .collect::<Result<Vec<_>>>()?,
        ),
        "num" => Schema::Num,
        "bool" => Schema::Bool,
        _ => Schema::Str,
    })
}

fn parse_schema_fields(s: &str, depth: usize) -> Result<Vec<(String, Schema)>> {
    split_tcl_words(s)
        .chunks_exact(2)
        .map(|w| Ok((w[0].clone(), parse_schema_at(&w[1], depth)?)))
        .collect()
}

/// Split a string into first word and remainder.
fn split_first_word(s: &str) -> (&str, &str) {
    let s = s.trim();
    s.find(|c: char| c.is_whitespace())
        .map_or((s, ""), |pos| (&s[..pos], s[pos..].trim_start()))
}

/// Split a string into Tcl-like words (respecting braces).
fn split_tcl_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        let mut word = String::new();
        if c == '{' {
            let mut depth = 1;
            for c in chars.by_ref() {
                match c {
                    '{' => {
                        depth += 1;
                        word.push('{');
                    }
                    '}' if depth == 1 => break,
                    '}' => {
                        depth -= 1;
                        word.push('}');
                    }
                    c => word.push(c),
                }
            }
        } else {
            word.push(c);
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                chars.next();
                word.push(c);
            }
        }
        words.push(word);
    }
    words
}

fn encode_value(value: &Value, schema: &Schema, buf: &mut String) -> Result<()> {
    match schema {
        Schema::Str => encode_string(value.as_str(), buf),
        Schema::Num => encode_num(value.as_str(), buf),
        Schema::Bool => encode_bool(value, buf),
        Schema::Obj(fields) => return encode_object(value, fields, buf),
        Schema::List(elem) => return encode_array(value, None, elem, buf),
        Schema::Mixed(schemas) => return encode_array(value, Some(schemas), &Schema::Str, buf),
    }
    Ok(())
}

fn encode_string(s: &str, buf: &mut String) {
    buf.push('"');
    for c in s.chars() {
        match c {
            '"' => buf.push_str("\\\""),
            '\\' => buf.push_str("\\\\"),
            '/' => buf.push_str("\\/"),
            '\u{08}' => buf.push_str("\\b"),
            '\u{0C}' => buf.push_str("\\f"),
            '\n' => buf.push_str("\\n"),
            '\r' => buf.push_str("\\r"),
            '\t' => buf.push_str("\\t"),
            c if c < '\u{20}' => {
                let _ = write!(buf, "\\u{:04x}", c as u32);
            }
            c => buf.push(c),
        }
    }
    buf.push('"');
}

fn encode_num(s: &str, buf: &mut String) {
    let trimmed = s.trim();
    buf.push_str(match trimmed {
        "Inf" | "inf" => "Infinity",
        "-Inf" | "-inf" => "-Infinity",
        _ => trimmed,
    });
}

fn encode_bool(value: &Value, buf: &mut String) {
    let b = value.as_bool().unwrap_or_else(|| value.is_true());
    buf.push_str(if b { "true" } else { "false" });
}

fn encode_object(value: &Value, fields: &[(String, Schema)], buf: &mut String) -> Result<()> {
    // Try as_dict first (zero-copy if internal rep is already Dict)
    let dict = value.as_dict().unwrap_or_else(|| {
        let items = value.as_list().unwrap_or_default();
        DictMap::from_iter_with_order(
            true,
            items
                .chunks_exact(2)
                .map(|c| (c[0].as_str().to_string(), c[1].clone())),
        )
    });
    // Sort keys alphabetically for deterministic output
    let mut sorted_keys: Vec<&String> = dict.keys().collect();
    sorted_keys.sort_unstable();
    // Build field lookup for named schemas
    let field_map: crate::interp::varmap::FxHashedMap<&str, &Schema> = fields
        .iter()
        .filter(|(name, _)| name != "*")
        .map(|(name, schema)| (name.as_str(), schema))
        .collect();
    let wildcard_schema = fields.iter().find(|(name, _)| name == "*").map(|(_, s)| s);
    buf.push('{');
    for (i, key) in sorted_keys.iter().enumerate() {
        if i > 0 {
            buf.push_str(", ");
        }
        encode_string(key, buf);
        buf.push_str(": ");
        if let Some(val) = dict.get(key) {
            let schema = field_map
                .get(key.as_str())
                .copied()
                .or(wildcard_schema)
                .unwrap_or(&Schema::Str);
            encode_value(val, schema, buf)?;
        }
    }
    buf.push('}');
    Ok(())
}

fn encode_array(
    value: &Value,
    schemas: Option<&[Schema]>,
    elem_schema: &Schema,
    buf: &mut String,
) -> Result<()> {
    let items = value.as_list().unwrap_or_default();
    buf.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            buf.push_str(", ");
        }
        let schema = match schemas {
            Some(s) => s.get(i).unwrap_or(&Schema::Str),
            None => elem_schema,
        };
        encode_value(item, schema, buf)?;
    }
    buf.push(']');
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::error::Result;
    use crate::interp::commands::list::test_helpers::{eq_fresh, eq_test, eq_tests, ev};
    use crate::interp::Interp;
    use crate::value::Value;

    fn decode(interp: &mut Interp, json: &str) -> Result<Value> {
        interp.set_var("_json_", Value::from_str(json))?;
        interp.eval("::rtcl::json::decode $_json_")
    }

    fn decode_opts(interp: &mut Interp, opts: &str, json: &str) -> Result<Value> {
        interp.set_var("_json_", Value::from_str(json))?;
        interp.eval(&format!("::rtcl::json::decode {} $_json_", opts))
    }

    fn dec_get(json: &str, script: &str) -> String {
        let mut i = Interp::new();
        let r = decode(&mut i, json).unwrap();
        i.set_var("r", r).unwrap();
        ev(&mut i, script)
    }

    macro_rules! dec_tests {
        ($($name:ident: $json:expr => { $($script:expr => $expected:expr),* $(,)? })*) => { $(
            #[test]
            fn $name() {
                $(assert_eq!(dec_get($json, $script), $expected, "script: {}", $script);)*
            }
        )* };
    }

    macro_rules! dec_opts_tests {
        ($($name:ident: $opts:expr, $json:expr => $script:expr => $expected:expr;)*) => { $(
            #[test]
            fn $name() {
                let mut i = Interp::new();
                let r = decode_opts(&mut i, $opts, $json).unwrap();
                i.set_var("r", r).unwrap();
                assert_eq!(ev(&mut i, $script), $expected, "script: {}", $script);
            }
        )* };
    }

    macro_rules! dec_err_tests {
        ($($name:ident: $json:expr;)*) => { $(
            #[test]
            fn $name() {
                assert!(decode(&mut Interp::new(), $json).is_err());
            }
        )* };
    }

    macro_rules! dec_contains_tests {
        ($($name:ident: $opts:expr, $json:expr => $script:expr => [$($needle:expr),* $(,)?];)*) => { $(
            #[test]
            fn $name() {
                let mut i = Interp::new();
                let r = decode_opts(&mut i, $opts, $json).unwrap();
                i.set_var("r", r).unwrap();
                let got = ev(&mut i, $script);
                $(assert!(got.contains($needle), "got: {got}");)*
            }
        )* };
    }

    macro_rules! dec_err_list_tests {
        ($($name:ident: [$($json:expr),* $(,)?];)*) => { $(
            #[test]
            fn $name() {
                $(assert!(decode(&mut Interp::new(), $json).is_err(), "json: {}", $json);)*
            }
        )* };
    }

    include!("data/json_test_cases.txt");
    dec_contains_tests! {
        test_decode_schema_mode: "-schema", r#"{"a":1,"b":"hello"}"# => "lindex $r 1" => ["obj"];
        test_roundtrip_object: "", r#"{"name":"test","count":42}"# => r#"::rtcl::json::encode $r {obj count num name str}"# => [r#""count": 42"#, r#""name": "test""#];
        test_roundtrip_with_schema: "-schema", r#"{"x":1,"y":"hello"}"# => "set data [lindex $r 0]; set schema [lindex $r 1]; ::rtcl::json::encode $data $schema" => [r#""x": 1"#, r#""y": "hello""#];
    }
    dec_err_list_tests! {
        test_decode_lone_surrogate_error: [r#"{"x":"\uD83D"}"#, r#"{"x":"\uDE00"}"#, r#"{"x":"\uD83D\u0041"}"#];
    }

    #[test]
    fn test_ensemble_encode() {
        let mut i = Interp::new();
        let _ = i.eval("namespace import ::rtcl::* ::rtcl::json::*");
        assert_eq!(ev(&mut i, r#"json encode "hello""#), r#""hello""#);
    }
}
