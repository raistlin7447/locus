//! Tokens and comments from source text.

use crate::diag::{Diag, Pos};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokKind {
    Eof,
    Ident,
    Int,
    Float,
    Text,
    Keyword,
    Punct,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: TokKind,
    /// Identifier name, keyword, punctuator, number as written, or decoded text literal.
    pub text: String,
    pub int: i64,
    pub flt: f64,
    pub pos: Pos,
    /// A newline separates this token from the previous one.
    pub nl: bool,
    /// Byte offsets in the source, after any byte-order mark.
    pub off: usize,
    pub end: usize,
}

/// A `//` comment: its byte offsets (from the slashes to the line's end).
#[derive(Clone, Copy, Debug)]
pub struct Comment {
    pub off: usize,
    pub end: usize,
}

pub const KEYWORDS: &[&str] = &[
    "namespace",
    "def",
    "private",
    "type",
    "record",
    "union",
    "effects",
    "requires",
    "ensures",
    "why",
    "test",
    "body",
    "end",
    "if",
    "then",
    "elif",
    "else",
    "match",
    "for",
    "in",
    "do",
    "while",
    "break",
    "continue",
    "return",
    "let",
    "var",
    "fn",
    "and",
    "or",
    "not",
    "true",
    "false",
    "with",
    "const",
    "unit",
];

pub fn is_keyword(s: &str) -> bool {
    KEYWORDS.contains(&s)
}

/// Other languages' text literal prefixes: f"..." (Python), r"..." (raw), b"..." (bytes).
const TEXT_PREFIXES: &[&str] = &["f", "r", "b", "fr", "rf", "br", "rb"];

/// The longest punctuator `s` starts with.
fn punct(s: &str) -> Option<&str> {
    if let Some(p @ ("++=" | "..=" | "..." | "<<=" | ">>=")) = s.get(..3) {
        return Some(p);
    }
    if let Some(
        p @ ("->" | "=>" | "++" | "==" | "!=" | "<=" | ">=" | ".." | "+=" | "-=" | "*=" | "/=" | "%=" | "<<" | ">>"
        | "&=" | "|=" | "^="),
    ) = s.get(..2)
    {
        return Some(p);
    }
    s.get(..1).filter(|p| "()[]{},:.+-*/%<>=?|&^~".contains(*p))
}

/// Strips a UTF-8 byte-order mark, which Windows tools often write.
pub fn strip_bom(src: &str) -> &str {
    src.strip_prefix('\u{feff}').unwrap_or(src)
}

pub fn lex(file: &str, src: &str) -> Result<Vec<Token>, Diag> {
    lex_all(file, src).map(|(t, _)| t)
}

/// `lex` that also returns the comments, which tools need and the parser does not.
pub fn lex_all(file: &str, src: &str) -> Result<(Vec<Token>, Vec<Comment>), Diag> {
    let src = strip_bom(src);
    let b = src.as_bytes();
    // Programs run about one token per 5 bytes; growing the Vec from empty copied each token ~2 times.
    let mut toks = Vec::with_capacity(src.len() / 4 + 16);
    let mut comments = Vec::new();
    let (mut line, mut col) = (1u32, 1u32);
    let mut i = 0usize;
    let mut nl = true;
    // Moves past n bytes containing no newline; only """ text spans lines.
    macro_rules! adv {
        ($n:expr) => {{
            let n = $n;
            i += n;
            col += n as u32;
        }};
    }
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            nl = true;
            i += 1;
            line += 1;
            col = 1;
            continue;
        }
        if c == b' ' || c == b'\t' || c == b'\r' {
            adv!(1);
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            let off = i;
            adv!(src[i..].find('\n').unwrap_or(b.len() - i));
            comments.push(Comment { off, end: i });
            continue;
        }
        let pos = Pos::new(line, col);
        let mut tok = Token {
            kind: TokKind::Eof,
            text: String::new(),
            int: 0,
            flt: 0.0,
            pos,
            nl,
            off: i,
            end: i,
        };
        nl = false;
        if is_ident_start(c) {
            let mut j = i;
            while j < b.len() && is_ident_char(b[j]) {
                j += 1;
            }
            let word = &src[i..j];
            if j < b.len() && b[j] == b'"' && TEXT_PREFIXES.contains(&word) {
                return Err(Diag::new(
                    "E-LEX-TEXT-PREFIX",
                    file,
                    pos,
                    format!("text literals take no prefix (`{word}\"...\"`)"),
                )
                .with_fix("there is no interpolation or raw text: join with ++, as in \"n = \" ++ str(n)"));
            }
            tok.text = word.to_string();
            tok.kind = if is_keyword(word) {
                TokKind::Keyword
            } else {
                TokKind::Ident
            };
            adv!(j - i);
        } else if c.is_ascii_digit() {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b'_') {
                j += 1;
            }
            let mut is_float = false;
            if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
                is_float = true;
                j += 1;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
            }
            let lit: String = src[i..j].chars().filter(|&c| c != '_').collect();
            if is_float {
                tok.kind = TokKind::Float;
                tok.flt = lit.parse().unwrap_or(0.0);
            } else {
                let mut n: i64 = 0;
                for d in lit.bytes() {
                    match n.checked_mul(10).and_then(|x| x.checked_add((d - b'0') as i64)) {
                        Some(nn) => n = nn,
                        None => {
                            return Err(Diag::new(
                                "E-LEX-INT-RANGE",
                                file,
                                pos,
                                "integer literal does not fit in Int (64-bit)".into(),
                            ));
                        }
                    }
                }
                tok.kind = TokKind::Int;
                tok.int = n;
            }
            tok.text = src[i..j].to_string();
            adv!(j - i);
        } else if c == b'"' {
            if src[i..].starts_with("\"\"\"") {
                let Some(end) = src[i + 3..].find("\"\"\"") else {
                    return Err(Diag::new(
                        "E-LEX-UNTERMINATED-TEXT",
                        file,
                        pos,
                        "multi-line text opened with \"\"\" is never closed".into(),
                    ));
                };
                let raw = &src[i + 3..i + 3 + end];
                tok.kind = TokKind::Text;
                tok.text = dedent(raw);
                if let Some(k) = raw.rfind('\n') {
                    line += raw.matches('\n').count() as u32;
                    col = (raw.len() - k + 3) as u32; // the closing quotes follow the last line
                    i += end + 6;
                } else {
                    adv!(end + 6);
                }
            } else {
                let mut sb: Vec<u8> = Vec::new();
                let mut j = i + 1;
                let mut closed = false;
                while j < b.len() {
                    let ch = b[j];
                    if ch == b'"' {
                        closed = true;
                        j += 1;
                        break;
                    }
                    if ch == b'\n' {
                        break;
                    }
                    if ch == b'\\' && j + 1 < b.len() {
                        let e = match b[j + 1] {
                            b'n' => b'\n',
                            b't' => b'\t',
                            b'\\' => b'\\',
                            b'"' => b'"',
                            b'r' => b'\r',
                            _ => {
                                let ch = src[j + 1..].chars().next().unwrap_or('?');
                                return Err(Diag::new(
                                    "E-LEX-BAD-ESCAPE",
                                    file,
                                    Pos::new(line, col + (j - i) as u32),
                                    format!("unknown escape \\{ch} (use \\n \\t \\r \\\\ \\\")"),
                                ));
                            }
                        };
                        sb.push(e);
                        j += 2;
                        continue;
                    }
                    sb.push(ch);
                    j += 1;
                }
                if !closed {
                    return Err(Diag::new(
                        "E-LEX-UNTERMINATED-TEXT",
                        file,
                        pos,
                        "text literal is not closed on this line (use \"\"\" for multi-line text)".into(),
                    ));
                }
                tok.kind = TokKind::Text;
                tok.text = String::from_utf8(sb).unwrap_or_default();
                adv!(j - i);
            }
        } else {
            let rest = &src[i..];
            match punct(rest) {
                Some(p) if p != "..." && !rest.starts_with("&&") => {
                    tok.kind = TokKind::Punct;
                    tok.text = p.to_string();
                    adv!(p.len());
                }
                _ => {
                    let r = rest.chars().next().unwrap_or('?');
                    let mut d = Diag::new(
                        "E-LEX-CHAR",
                        file,
                        pos,
                        format!("unexpected character {}", go_quote_rune(r)),
                    );
                    let fix = char_hint(rest);
                    if !fix.is_empty() {
                        d = d.with_fix(fix);
                    }
                    return Err(d);
                }
            }
        }
        tok.end = i;
        toks.push(tok);
    }
    toks.push(Token {
        kind: TokKind::Eof,
        text: String::new(),
        int: 0,
        flt: 0.0,
        pos: Pos::new(line, col),
        nl: true,
        off: i,
        end: i,
    });
    Ok((toks, comments))
}

fn go_quote_rune(r: char) -> String {
    match r {
        '\'' => "'\\''".into(),
        '\\' => "'\\\\'".into(),
        c if (c as u32) < 0x20 || c as u32 == 0x7f => format!("'\\x{:02x}'", c as u32),
        c => format!("'{c}'"),
    }
}

pub fn is_ident_start(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphabetic()
}

pub fn is_ident_char(c: u8) -> bool {
    is_ident_start(c) || c.is_ascii_digit()
}

/// `"""` text: drop the first line break, strip the common indentation, and drop a final
/// whitespace-only line (the one holding the closing quotes).
pub fn dedent(raw: &str) -> String {
    let raw = raw.replace("\r\n", "\n");
    let raw = raw.strip_prefix('\n').unwrap_or(&raw);
    let mut lines: Vec<&str> = raw.split('\n').collect();
    if lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let mut indent: Option<usize> = None;
    for l in &lines {
        if l.trim().is_empty() {
            continue;
        }
        let n = l.len() - l.trim_start_matches([' ', '\t']).len();
        if indent.is_none_or(|i| n < i) {
            indent = Some(n);
        }
    }
    let indent = indent.unwrap_or(0);
    if lines.is_empty() {
        return String::new();
    }
    let out: Vec<&str> = lines
        .iter()
        .map(|l| {
            if l.len() >= indent && l.is_char_boundary(indent) {
                &l[indent..]
            } else {
                l.trim_start_matches([' ', '\t'])
            }
        })
        .collect();
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// The fix for a character that Locus does not use at all.
pub fn char_hint(src: &str) -> &'static str {
    let b = src.as_bytes();
    match b.first() {
        Some(b'&') => "write `and`",
        Some(b'!') => "write `not` (on an Int, `~n` flips its bits)",
        Some(b'\'') => "text literals use double quotes: \"a\"",
        Some(b';') => "statements need no separator; put each on its own line",
        Some(b'#') => "comments start with `//`",
        Some(b'`') => "text literals use double quotes; `\"\"\"` for multi-line text",
        _ => "",
    }
}
