//! Positions, compile-time diagnostics, and the JSON objects the CLI prints.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

impl Pos {
    pub const fn new(line: u32, col: u32) -> Pos {
        Pos { line, col }
    }
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// A compile-time diagnostic. Codes are documented in spec/errors.md.
#[derive(Clone, Debug)]
pub struct Diag {
    pub code: String,
    pub file: String,
    pub pos: Pos,
    pub def: String,
    pub msg: String,
    pub fix: String,
}

impl Diag {
    pub fn new(code: &str, file: &str, pos: Pos, msg: String) -> Diag {
        Diag {
            code: code.into(),
            file: file.into(),
            pos,
            def: String::new(),
            msg,
            fix: String::new(),
        }
    }

    pub fn with_fix(mut self, fix: impl Into<String>) -> Diag {
        self.fix = fix.into();
        self
    }

    pub fn json(&self) -> Json {
        let mut m = Json::obj();
        m.set("kind", "diagnostic");
        m.set("code", self.code.as_str());
        m.set("file", self.file.as_str());
        m.set("message", self.msg.as_str());
        if self.pos.line > 0 {
            m.set("span", span(self.pos));
        }
        if !self.def.is_empty() {
            m.set("def", self.def.as_str());
        }
        if !self.fix.is_empty() {
            m.set("fix", self.fix.as_str());
        }
        m
    }
}

pub fn span(p: Pos) -> Json {
    let mut s = Json::obj();
    s.set("line", p.line as i64);
    s.set("col", p.col as i64);
    s
}

impl fmt::Display for Diag {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.pos.line == 0 && !self.file.is_empty() {
            write!(f, "{}: error[{}]: {}", self.file, self.code, self.msg)?;
        } else if self.pos.line == 0 {
            write!(f, "error[{}]: {}", self.code, self.msg)?;
        } else {
            write!(
                f,
                "{}:{}:{}: error[{}]: {}",
                self.file, self.pos.line, self.pos.col, self.code, self.msg
            )?;
        }
        if !self.def.is_empty() {
            write!(f, " (in {})", self.def)?;
        }
        if !self.fix.is_empty() {
            write!(f, "\n  fix: {}", self.fix)?;
        }
        Ok(())
    }
}

/// A JSON value. Objects keep their keys sorted, as Go's encoder writes them.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    pub fn obj() -> Json {
        Json::Obj(BTreeMap::new())
    }

    pub fn set(&mut self, k: &str, v: impl Into<Json>) {
        if let Json::Obj(m) = self {
            m.insert(k.to_string(), v.into());
        }
    }

    pub fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(m) => m.get(k),
            _ => None,
        }
    }

    pub fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Int(n) => out.push_str(&n.to_string()),
            Json::Num(x) => {
                if x.is_finite() {
                    out.push_str(&format!("{x}"))
                } else {
                    out.push_str("null")
                }
            }
            Json::Str(s) => quote_json(s, out),
            Json::Arr(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    x.write(out);
                }
                out.push(']');
            }
            Json::Obj(m) => {
                out.push('{');
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    quote_json(k, out);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut s = String::new();
        self.write(&mut s);
        f.write_str(&s)
    }
}

fn quote_json(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

impl From<&str> for Json {
    fn from(s: &str) -> Json {
        Json::Str(s.to_string())
    }
}
impl From<String> for Json {
    fn from(s: String) -> Json {
        Json::Str(s)
    }
}
impl From<&String> for Json {
    fn from(s: &String) -> Json {
        Json::Str(s.clone())
    }
}
impl From<i64> for Json {
    fn from(n: i64) -> Json {
        Json::Int(n)
    }
}
impl From<usize> for Json {
    fn from(n: usize) -> Json {
        Json::Int(n as i64)
    }
}
impl From<f64> for Json {
    fn from(x: f64) -> Json {
        Json::Num(x)
    }
}
impl From<bool> for Json {
    fn from(b: bool) -> Json {
        Json::Bool(b)
    }
}
impl From<Vec<Json>> for Json {
    fn from(a: Vec<Json>) -> Json {
        Json::Arr(a)
    }
}
impl From<Vec<String>> for Json {
    fn from(a: Vec<String>) -> Json {
        Json::Arr(a.into_iter().map(Json::Str).collect())
    }
}
