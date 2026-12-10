package lang

import (
	"fmt"
	"strings"
	"unicode/utf8"
)

type TokKind int

const (
	TEOF TokKind = iota
	TIdent
	TInt
	TFloat
	TText
	TKeyword
	TPunct
)

type Pos struct {
	Line, Col int
}

func (p Pos) String() string { return fmt.Sprintf("%d:%d", p.Line, p.Col) }

type Token struct {
	Kind TokKind
	Text string // identifier name, keyword, punct, or decoded text literal
	Int  int64
	Flt  float64
	Pos  Pos
	// NL is true when a newline separates this token from the previous one.
	// Calls and indexing must start on the same line as their callee.
	NL bool
	// Off and End are the token's byte offsets in the source, after any byte-order mark.
	Off, End int
}

// Comment is a `//` comment: its position and byte offsets (from the slashes to the line's end).
type Comment struct {
	Pos      Pos
	Off, End int
}

var keywords = map[string]bool{
	"namespace": true, "def": true, "private": true, "type": true, "record": true, "union": true,
	"effects": true, "requires": true, "ensures": true, "why": true, "test": true, "body": true,
	"end": true, "if": true, "then": true, "elif": true, "else": true, "match": true, "for": true,
	"in": true, "do": true, "while": true, "break": true, "continue": true, "return": true, "let": true, "var": true,
	"fn": true, "and": true, "or": true, "not": true, "true": true, "false": true, "with": true,
	"const": true, "unit": true,
}

// textPrefixes are other languages' text literal prefixes: f"..." (Python), r"..." (raw), b"..." (bytes).
var textPrefixes = map[string]bool{"f": true, "r": true, "b": true, "fr": true, "rf": true, "br": true, "rb": true}

// punct returns the longest punctuator s starts with, or "".
func punct(s string) string {
	if len(s) >= 3 {
		switch p := s[:3]; p {
		case "++=", "..=", "...", "<<=", ">>=":
			return p
		}
	}
	if len(s) >= 2 {
		switch p := s[:2]; p {
		case "->", "=>", "++", "==", "!=", "<=", ">=", "..", "+=", "-=", "*=", "/=", "%=", "<<", ">>", "&=", "|=",
			"^=":
			return p
		}
	}
	if strings.IndexByte("()[]{},:.+-*/%<>=?|&^~", s[0]) >= 0 {
		return s[:1]
	}
	return ""
}

func Lex(file, src string) ([]Token, *Diag) {
	toks, _, d := LexAll(file, src)
	return toks, d
}

// LexAll is Lex that also returns the comments, which tools need and the parser does not.
func LexAll(file, src string) ([]Token, []Comment, *Diag) {
	src = strings.TrimPrefix(src, "\xef\xbb\xbf") // Windows tools often write a UTF-8 byte-order mark
	// Programs run about one token per 5 bytes; growing the slice from empty copied each token ~2 times.
	toks := make([]Token, 0, len(src)/4+16)
	var comments []Comment
	line, col := 1, 1
	i := 0
	nl := true
	// adv moves past n bytes containing no newline; only """ text spans lines.
	adv := func(n int) {
		i += n
		col += n
	}
	for i < len(src) {
		c := src[i]
		if c == '\n' {
			nl = true
			i++
			line++
			col = 1
			continue
		}
		if c == ' ' || c == '\t' || c == '\r' {
			adv(1)
			continue
		}
		if c == '/' && i+1 < len(src) && src[i+1] == '/' {
			cm := Comment{Pos: Pos{line, col}, Off: i}
			n := strings.IndexByte(src[i:], '\n')
			if n < 0 {
				n = len(src) - i
			}
			adv(n)
			cm.End = i
			comments = append(comments, cm)
			continue
		}
		pos := Pos{line, col}
		tok := Token{Pos: pos, NL: nl, Off: i}
		nl = false
		switch {
		case isIdentStart(c):
			j := i
			for j < len(src) && isIdentChar(src[j]) {
				j++
			}
			word := src[i:j]
			if j < len(src) && src[j] == '"' && textPrefixes[word] {
				return nil, nil, &Diag{Code: "E-LEX-TEXT-PREFIX", Pos: pos, File: file,
					Msg: fmt.Sprintf("text literals take no prefix (`%s\"...\"`)", word),
					Fix: "there is no interpolation or raw text: join with ++, as in \"n = \" ++ str(n)"}
			}
			tok.Text = word
			if keywords[word] {
				tok.Kind = TKeyword
			} else {
				tok.Kind = TIdent
			}
			adv(j - i)
		case c >= '0' && c <= '9':
			j := i
			for j < len(src) && (isDigit(src[j]) || src[j] == '_') {
				j++
			}
			isFloat := false
			if j+1 < len(src) && src[j] == '.' && isDigit(src[j+1]) {
				isFloat = true
				j++
				for j < len(src) && isDigit(src[j]) {
					j++
				}
			}
			lit := strings.ReplaceAll(src[i:j], "_", "")
			if isFloat {
				var f float64
				fmt.Sscanf(lit, "%g", &f)
				tok.Kind, tok.Flt = TFloat, f
			} else {
				var n int64
				for _, d := range lit {
					nn := n*10 + int64(d-'0')
					if nn < n {
						return nil, nil, &Diag{Code: "E-LEX-INT-RANGE", Pos: pos, File: file,
							Msg: "integer literal does not fit in Int (64-bit)"}
					}
					n = nn
				}
				tok.Kind, tok.Int = TInt, n
			}
			tok.Text = src[i:j]
			adv(j - i)
		case c == '"':
			if strings.HasPrefix(src[i:], `"""`) {
				end := strings.Index(src[i+3:], `"""`)
				if end < 0 {
					return nil, nil, &Diag{Code: "E-LEX-UNTERMINATED-TEXT", Pos: pos, File: file,
						Msg: `multi-line text opened with """ is never closed`}
				}
				raw := src[i+3 : i+3+end]
				tok.Kind, tok.Text = TText, dedent(raw)
				if k := strings.LastIndexByte(raw, '\n'); k >= 0 {
					line += strings.Count(raw, "\n")
					col = len(raw) - k + 3 // the closing quotes follow the last line
					i += end + 6
				} else {
					adv(end + 6)
				}
			} else {
				var sb strings.Builder
				j := i + 1
				closed := false
				for j < len(src) {
					ch := src[j]
					if ch == '"' {
						closed = true
						j++
						break
					}
					if ch == '\n' {
						break
					}
					if ch == '\\' && j+1 < len(src) {
						switch src[j+1] {
						case 'n':
							sb.WriteByte('\n')
						case 't':
							sb.WriteByte('\t')
						case '\\':
							sb.WriteByte('\\')
						case '"':
							sb.WriteByte('"')
						case 'r':
							sb.WriteByte('\r')
						default:
							return nil, nil, &Diag{Code: "E-LEX-BAD-ESCAPE", Pos: Pos{line, col + (j - i)}, File: file,
								Msg: fmt.Sprintf(`unknown escape \%c (use \n \t \r \\ \")`, src[j+1])}
						}
						j += 2
						continue
					}
					sb.WriteByte(ch)
					j++
				}
				if !closed {
					return nil, nil, &Diag{Code: "E-LEX-UNTERMINATED-TEXT", Pos: pos, File: file,
						Msg: `text literal is not closed on this line (use """ for multi-line text)`}
				}
				tok.Kind, tok.Text = TText, sb.String()
				adv(j - i)
			}
		default:
			matched := punct(src[i:])
			if matched == "" || matched == "..." || strings.HasPrefix(src[i:], "&&") {
				r, _ := utf8.DecodeRuneInString(src[i:])
				return nil, nil, &Diag{Code: "E-LEX-CHAR", Pos: pos, File: file,
					Msg: fmt.Sprintf("unexpected character %q", r), Fix: charHint(src[i:])}
			}
			tok.Kind, tok.Text = TPunct, matched
			adv(len(matched))
		}
		tok.End = i
		toks = append(toks, tok)
	}
	toks = append(toks, Token{Kind: TEOF, Pos: Pos{line, col}, NL: true, Off: i, End: i})
	return toks, comments, nil
}

func isIdentStart(c byte) bool { return c == '_' || c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' }
func isIdentChar(c byte) bool  { return isIdentStart(c) || isDigit(c) }
func isDigit(c byte) bool      { return c >= '0' && c <= '9' }

// dedent implements """ text: drop the first line break, strip the common indentation,
// and drop a final whitespace-only line (the one holding the closing quotes).
func dedent(raw string) string {
	raw = strings.ReplaceAll(raw, "\r\n", "\n")
	raw = strings.TrimPrefix(raw, "\n")
	lines := strings.Split(raw, "\n")
	if len(lines) > 0 && strings.TrimSpace(lines[len(lines)-1]) == "" {
		lines = lines[:len(lines)-1]
	}
	indent := -1
	for _, l := range lines {
		if strings.TrimSpace(l) == "" {
			continue
		}
		n := len(l) - len(strings.TrimLeft(l, " \t"))
		if indent < 0 || n < indent {
			indent = n
		}
	}
	if indent < 0 {
		indent = 0
	}
	for k, l := range lines {
		if len(l) >= indent {
			lines[k] = l[indent:]
		} else {
			lines[k] = strings.TrimLeft(l, " \t")
		}
	}
	if len(lines) == 0 {
		return ""
	}
	return strings.Join(lines, "\n") + "\n"
}
