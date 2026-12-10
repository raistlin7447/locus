package lang

import (
	"fmt"
	"slices"
	"strings"
)

type parser struct {
	file string
	toks []Token
	i    int
	// holes are the `_` placeholders not yet claimed by a call argument (see args).
	holes []*Ident
}

type parseErr struct{ d *Diag }

// Parse turns source text into a Module. It stops at the first syntax error.
func Parse(file, src string) (mod *Module, diag *Diag) {
	toks, d := Lex(file, src)
	if d != nil {
		return nil, d
	}
	p := &parser{file: file, toks: toks}
	defer func() {
		if r := recover(); r != nil {
			if pe, ok := r.(parseErr); ok {
				mod, diag = nil, pe.d
				return
			}
			panic(r)
		}
	}()
	return p.module(), nil
}

func (p *parser) cur() Token  { return p.toks[p.i] }
func (p *parser) peek() Token { return p.toks[min(p.i+1, len(p.toks)-1)] }
func (p *parser) next() Token { t := p.toks[p.i]; p.i++; return t }

func (p *parser) fail(pos Pos, code, format string, args ...any) {
	fix := ""
	if t := p.cur(); t.Pos == pos {
		prev := Token{}
		if p.i > 0 {
			prev = p.toks[p.i-1]
		}
		fix = tokenHint(prev, t)
	}
	panic(parseErr{&Diag{Code: code, File: p.file, Pos: pos, Msg: fmt.Sprintf(format, args...), Fix: fix}})
}

func (p *parser) is(kind TokKind, text string) bool {
	t := p.cur()
	return t.Kind == kind && t.Text == text
}
func (p *parser) isKw(s string) bool    { return p.is(TKeyword, s) }
func (p *parser) isPunct(s string) bool { return p.is(TPunct, s) }

func (p *parser) accept(kind TokKind, text string) bool {
	if p.is(kind, text) {
		p.i++
		return true
	}
	return false
}

func describe(t Token) string {
	switch t.Kind {
	case TEOF:
		return "end of file"
	case TText:
		return "text literal"
	case TInt, TFloat:
		return "number " + t.Text
	}
	return "`" + t.Text + "`"
}

func (p *parser) expectPunct(s string) Token {
	if !p.isPunct(s) {
		p.fail(p.cur().Pos, "E-PARSE-EXPECTED", "expected `%s`, found %s", s, describe(p.cur()))
	}
	return p.next()
}

func (p *parser) expectKw(s string) Token {
	if !p.isKw(s) {
		p.fail(p.cur().Pos, "E-PARSE-EXPECTED", "expected `%s`, found %s", s, describe(p.cur()))
	}
	return p.next()
}

func (p *parser) ident() Token {
	if p.cur().Kind != TIdent {
		p.fail(p.cur().Pos, "E-PARSE-EXPECTED", "expected a name, found %s", describe(p.cur()))
	}
	return p.next()
}

// closeBlock consumes `end <label>`, reporting which construct was left open. It returns the label's
// position.
func (p *parser) closeBlock(label string, opened Pos) Pos {
	t := p.cur()
	fix := "every block closes with `end` and its label: write `end " + label + "`"
	if !p.isKw("end") {
		panic(parseErr{&Diag{Code: "E-PARSE-TERMINATOR", File: p.file, Pos: t.Pos, Fix: fix,
			Msg: fmt.Sprintf("expected `end %s` to close the block opened at %s, found %s", label, opened, describe(t))}})
	}
	p.next()
	lt := p.cur()
	if lt.Text != label || (lt.Kind != TIdent && lt.Kind != TKeyword) {
		panic(parseErr{&Diag{Code: "E-PARSE-TERMINATOR", File: p.file, Pos: lt.Pos, Fix: fix,
			Msg: fmt.Sprintf("expected `end %s` to close the block opened at %s, found `end %s`", label, opened,
				lt.Text)}})
	}
	p.next()
	return lt.Pos
}

// ---- top level ----

func (p *parser) module() *Module {
	m := &Module{File: p.file}
	if p.accept(TKeyword, "namespace") {
		m.Namespace = p.dotted()
	}
	for p.cur().Kind != TEOF {
		private := p.accept(TKeyword, "private")
		switch {
		case p.isKw("def"):
			d := p.def()
			d.Private = private
			m.Defs = append(m.Defs, d)
		case p.isKw("type"):
			m.Types = append(m.Types, p.typeDecl())
		case p.isKw("const"):
			m.Consts = append(m.Consts, p.constDecl())
		case p.isKw("test"):
			m.Tests = append(m.Tests, p.testDecl())
		default:
			p.fail(p.cur().Pos, "E-PARSE-TOPLEVEL", "expected `def`, `type`, `const` or `test` at top level, found %s",
				describe(p.cur()))
		}
		if len(p.holes) > 0 {
			p.failHole(p.holes[0].Pos, "`_` stands for a value only inside a call argument",
				"write `fn(x) => ...`, or use `_` in an argument such as `xs.map(_ * 2)`")
		}
	}
	return m
}

func (p *parser) dotted() string {
	parts := []string{p.ident().Text}
	for p.isPunct(".") {
		p.next()
		parts = append(parts, p.ident().Text)
	}
	return strings.Join(parts, ".")
}

// typeParams parses `[A, B]`; with bounds (a def), each name may take constraints: `[T: Num]`, and
// `T: A + B` parses so the checker can say which one is not a constraint.
func (p *parser) typeParams(bounds *[]TBound) []string {
	var ps []string
	if p.isPunct("[") {
		p.next()
		for !p.isPunct("]") {
			name := p.ident().Text
			ps = append(ps, name)
			if bounds != nil && p.accept(TPunct, ":") {
				for {
					b := p.ident()
					*bounds = append(*bounds, TBound{Param: name, Name: b.Text, Pos: b.Pos})
					if !p.accept(TPunct, "+") {
						break
					}
				}
			}
			if !p.accept(TPunct, ",") {
				break
			}
		}
		p.expectPunct("]")
	}
	return ps
}

func (p *parser) params() []Param {
	p.expectPunct("(")
	var ps []Param
	for !p.isPunct(")") {
		t := p.ident()
		prm := Param{Name: t.Text, Pos: t.Pos}
		if p.accept(TPunct, ":") {
			prm.Type = p.typeExpr()
		}
		ps = append(ps, prm)
		if !p.accept(TPunct, ",") {
			break
		}
	}
	p.expectPunct(")")
	return ps
}

func (p *parser) typeExpr() *TypeExpr {
	t := p.ident()
	te := &TypeExpr{Name: t.Text, Pos: t.Pos}
	if t.Text == "Fn" && p.isPunct("(") {
		p.next()
		for !p.isPunct(")") {
			te.Args = append(te.Args, p.typeExpr())
			if !p.accept(TPunct, ",") {
				break
			}
		}
		p.expectPunct(")")
		p.expectPunct("->")
		te.Args = append(te.Args, p.typeExpr())
		return te
	}
	if p.isPunct("[") && !p.cur().NL {
		p.next()
		for !p.isPunct("]") {
			te.Args = append(te.Args, p.typeExpr())
			if !p.accept(TPunct, ",") {
				break
			}
		}
		p.expectPunct("]")
	}
	return te
}

func (p *parser) def() *Def {
	start := p.expectKw("def").Pos
	name := p.ident()
	d := &Def{Pos: start, NamePos: name.Pos, Name: name.Text}
	d.TParams = p.typeParams(&d.TBounds)
	d.Params = p.params()
	for _, prm := range d.Params {
		if prm.Type == nil {
			p.fail(prm.Pos, "E-PARSE-PARAM-TYPE", "parameter `%s` of `%s` needs a type, as in `%s: Int`",
				prm.Name, d.Name, prm.Name)
		}
	}
	if !p.isPunct("->") {
		p.fail(p.cur().Pos, "E-PARSE-RETURN-TYPE", "`%s` needs a return type, as in `-> Int`, before its clauses",
			d.Name)
	}
	p.next()
	d.Ret = p.typeExpr()
	order := 0
	clause := func(n int, kw string) {
		if n < order {
			p.fail(p.cur().Pos, "E-PARSE-CLAUSE-ORDER",
				"`%s` is out of order; clauses go effects, requires, ensures, why, test, then body", kw)
		}
		order = n
	}
	for !p.isKw("body") {
		t := p.cur()
		switch {
		case p.isKw("effects"):
			clause(1, "effects")
			p.next()
			p.expectPunct("[")
			for !p.isPunct("]") {
				pos := p.cur().Pos
				d.Effects = append(d.Effects, p.dotted())
				d.EffPos = append(d.EffPos, pos)
				if !p.accept(TPunct, ",") {
					break
				}
			}
			p.expectPunct("]")
		case p.isKw("requires"):
			clause(2, "requires")
			p.next()
			d.Requires = append(d.Requires, p.expr())
		case p.isKw("ensures"):
			clause(3, "ensures")
			p.next()
			d.Ensures = append(d.Ensures, p.expr())
		case p.isKw("why"):
			clause(4, "why")
			p.next()
			if p.cur().Kind != TText {
				p.fail(p.cur().Pos, "E-PARSE-EXPECTED", "`why` takes a text literal")
			}
			d.Why = p.next().Text
		case p.isKw("test"):
			clause(5, "test")
			p.next()
			for {
				tt := p.ident()
				d.Tests = append(d.Tests, tt.Text)
				d.TestPos = append(d.TestPos, tt.Pos)
				if !p.accept(TPunct, ",") {
					break
				}
			}
		default:
			p.fail(t.Pos, "E-PARSE-EXPECTED",
				"expected `body` or a clause (effects, requires, ensures, why, test) in `%s`, found %s",
				d.Name, describe(t))
		}
	}
	d.BodyPos = p.next().Pos // body
	d.Body = p.block()
	d.EndPos = p.closeBlock(d.Name, start)
	return d
}

func (p *parser) typeDecl() *TypeDecl {
	start := p.expectKw("type").Pos
	name := p.ident()
	td := &TypeDecl{Pos: start, NamePos: name.Pos, Name: name.Text}
	td.TParams = p.typeParams(nil)
	p.expectPunct("=")
	switch {
	case p.accept(TKeyword, "record"):
		for !p.isKw("end") {
			f := p.ident()
			p.expectPunct(":")
			td.Fields = append(td.Fields, Param{Name: f.Text, Type: p.typeExpr(), Pos: f.Pos})
			p.accept(TPunct, ",")
		}
	case p.accept(TKeyword, "union"):
		td.IsUnion = true
		for !p.isKw("end") {
			c := p.ident()
			cd := CtorDecl{Name: c.Text, Pos: c.Pos}
			if p.isPunct("(") && !p.cur().NL {
				p.next()
				for !p.isPunct(")") {
					if p.cur().Kind == TIdent && p.peek().Kind == TPunct && p.peek().Text == ":" {
						f := p.next()
						p.next()
						cd.Fields = append(cd.Fields, Param{Name: f.Text, Type: p.typeExpr(), Pos: f.Pos})
					} else {
						pos := p.cur().Pos
						cd.Fields = append(cd.Fields, Param{Type: p.typeExpr(), Pos: pos})
					}
					if !p.accept(TPunct, ",") {
						break
					}
				}
				p.expectPunct(")")
			}
			td.Ctors = append(td.Ctors, cd)
			p.accept(TPunct, ",")
		}
	default:
		p.fail(p.cur().Pos, "E-PARSE-EXPECTED", "expected `record` or `union` after `type %s =`", td.Name)
	}
	td.EndPos = p.closeBlock(td.Name, start)
	return td
}

func (p *parser) constDecl() *ConstDecl {
	start := p.expectKw("const").Pos
	name := p.ident()
	c := &ConstDecl{Pos: start, NamePos: name.Pos, Name: name.Text}
	if p.accept(TPunct, ":") {
		c.Type = p.typeExpr()
	}
	p.expectPunct("=")
	c.X = p.expr()
	return c
}

func (p *parser) testDecl() *TestDecl {
	start := p.expectKw("test").Pos
	name := p.ident()
	t := &TestDecl{Pos: start, NamePos: name.Pos, Name: name.Text}
	t.Body = p.block()
	t.EndPos = p.closeBlock(t.Name, start)
	return t
}

// ---- blocks and statements ----

func (p *parser) atBlockEnd() bool {
	t := p.cur()
	return t.Kind == TEOF || t.Kind == TKeyword && (t.Text == "end" || t.Text == "elif" || t.Text == "else")
}

func (p *parser) block() *Block {
	b := &Block{Pos: p.cur().Pos}
	for !p.atBlockEnd() {
		b.Stmts = append(b.Stmts, p.stmt())
	}
	return b
}

func (p *parser) stmt() Stmt {
	t := p.cur()
	switch {
	case p.isKw("let") || p.isKw("var"):
		p.next()
		mutable := t.Text == "var"
		s := &LetStmt{Pos: t.Pos, Mutable: mutable}
		s.Pat = p.pattern()
		if mutable {
			if _, ok := s.Pat.(*PBind); !ok {
				p.fail(s.Pat.P(), "E-PARSE-VAR-PATTERN", "`var` binds a single name; destructure with `let`")
			}
		}
		if p.accept(TPunct, ":") {
			s.Type = p.typeExpr()
		}
		p.expectPunct("=")
		s.X = p.expr()
		return s
	}
	x := p.expr()
	if p.isPunct("=") {
		eq := p.next()
		return &AssignStmt{Pos: eq.Pos, Target: x, X: p.expr(), Op: "="}
	}
	for _, op := range []string{"+=", "-=", "*=", "/=", "%=", "++=", "&=", "|=", "^=", "<<=", ">>="} {
		if p.isPunct(op) {
			eq := p.next()
			return &AssignStmt{Pos: eq.Pos, Target: x, X: p.expr(), Op: strings.TrimSuffix(op, "=")}
		}
	}
	return &ExprStmt{Pos: t.Pos, X: x}
}

// ---- patterns ----

func (p *parser) pattern() Pattern {
	first := p.patternPart()
	if p.isPunct("+") && !p.cur().NL {
		panic(parseErr{&Diag{Code: "E-PARSE-PATTERN", File: p.file, Pos: p.cur().Pos,
			Msg: "text patterns are joined with `++`, not `+`", Fix: "write `++`: `\"move \" ++ rest`"}})
	}
	if !p.isPunct("++") {
		return first
	}
	pt := &PText{Pos: first.P(), Parts: []Pattern{first}}
	for p.accept(TPunct, "++") {
		pt.Parts = append(pt.Parts, p.patternPart())
		if p.isPunct("+") && !p.cur().NL {
			panic(parseErr{&Diag{Code: "E-PARSE-PATTERN", File: p.file, Pos: p.cur().Pos,
				Msg: "text patterns are joined with `++`, not `+`", Fix: "write `++`: `\"move \" ++ rest`"}})
		}
	}
	names, prevName := 0, false
	for _, part := range pt.Parts {
		switch q := part.(type) {
		case *PBind, *PWild:
			if prevName {
				p.fail(q.P(), "E-PARSE-PATTERN", "two names side by side in a text pattern; put a text literal "+
					"between them, such as `a ++ \",\" ++ b`")
			}
			names++
			prevName = true
		case *PLit:
			if _, ok := q.X.(*TextLit); !ok {
				p.fail(q.P(), "E-PARSE-PATTERN", "a text pattern joins text literals and names with `++`")
			}
			prevName = false
		default:
			p.fail(q.P(), "E-PARSE-PATTERN", "a text pattern joins text literals and names with `++`")
		}
	}
	if names == 0 {
		p.fail(pt.Pos, "E-PARSE-PATTERN", "a text pattern needs a name to bind, such as `\"move \" ++ rest`")
	}
	return pt
}

// patternPart parses one pattern that is not a text pattern.
func (p *parser) patternPart() Pattern {
	t := p.cur()
	switch t.Kind {
	case TIdent:
		p.next()
		if t.Text == "_" {
			return &PWild{Pos: t.Pos}
		}
		if isUpper(t.Text) {
			pc := &PCtor{Pos: t.Pos, Name: t.Text}
			if p.isPunct("(") && !p.cur().NL {
				p.next()
				for !p.isPunct(")") {
					pc.Args = append(pc.Args, p.pattern())
					if !p.accept(TPunct, ",") {
						break
					}
				}
				p.expectPunct(")")
			}
			return pc
		}
		return &PBind{Pos: t.Pos, Name: t.Text}
	case TInt:
		p.next()
		return &PLit{Pos: t.Pos, X: &IntLit{Pos: t.Pos, V: t.Int}}
	case TText:
		p.next()
		return &PLit{Pos: t.Pos, X: &TextLit{Pos: t.Pos, V: t.Text}}
	case TKeyword:
		if t.Text == "true" || t.Text == "false" {
			p.next()
			return &PLit{Pos: t.Pos, X: &BoolLit{Pos: t.Pos, V: t.Text == "true"}}
		}
	case TPunct:
		if t.Text == "-" && p.peek().Kind == TInt {
			p.next()
			n := p.next()
			return &PLit{Pos: t.Pos, X: &IntLit{Pos: t.Pos, V: -n.Int}}
		}
	}
	p.fail(t.Pos, "E-PARSE-PATTERN", "expected a pattern (_, a name, a constructor, or a literal), found %s", describe(t))
	return nil
}

// ---- expressions ----

func (p *parser) expr() Expr { return p.orExpr() }

func (p *parser) orExpr() Expr {
	l := p.andExpr()
	for p.isKw("or") {
		t := p.next()
		l = &Binary{Pos: t.Pos, Op: "or", L: l, R: p.andExpr()}
	}
	return l
}

func (p *parser) andExpr() Expr {
	l := p.notExpr()
	for p.isKw("and") {
		t := p.next()
		l = &Binary{Pos: t.Pos, Op: "and", L: l, R: p.notExpr()}
	}
	return l
}

func (p *parser) notExpr() Expr {
	if p.isKw("not") {
		t := p.next()
		return &Unary{Pos: t.Pos, Op: "not", X: p.notExpr()}
	}
	return p.cmpExpr()
}

var cmpOps = map[string]bool{"==": true, "!=": true, "<": true, "<=": true, ">": true, ">=": true}

func (p *parser) cmpExpr() Expr {
	l := p.rangeExpr()
	if p.cur().Kind == TPunct && cmpOps[p.cur().Text] {
		t := p.next()
		l = &Binary{Pos: t.Pos, Op: t.Text, L: l, R: p.rangeExpr()}
		if p.cur().Kind == TPunct && cmpOps[p.cur().Text] {
			p.fail(p.cur().Pos, "E-PARSE-CHAINED-COMPARISON",
				"comparisons do not chain; write `a < b and b < c`")
		}
	}
	return l
}

func (p *parser) rangeExpr() Expr {
	l := p.bitOrExpr()
	if p.isPunct("..") || p.isPunct("..=") {
		t := p.next()
		return &Range{Pos: t.Pos, Lo: l, Hi: p.bitOrExpr(), Inclusive: t.Text == "..="}
	}
	return l
}

// The bit operators bind as in Python and Rust: looser than `+`, tighter than comparisons, so
// `m & 1 << i != 0` is `(m & (1 << i)) != 0`.
func (p *parser) bitOrExpr() Expr  { return p.binLevel(p.bitXorExpr, "|") }
func (p *parser) bitXorExpr() Expr { return p.binLevel(p.bitAndExpr, "^") }
func (p *parser) bitAndExpr() Expr { return p.binLevel(p.shiftExpr, "&") }
func (p *parser) shiftExpr() Expr  { return p.binLevel(p.addExpr, "<<", ">>") }

// binLevel parses a left-associative chain of the operators ops over operands from next.
func (p *parser) binLevel(next func() Expr, ops ...string) Expr {
	l := next()
	for {
		t := p.cur()
		if t.Kind != TPunct || !slices.Contains(ops, t.Text) {
			return l
		}
		p.next()
		l = &Binary{Pos: t.Pos, Op: t.Text, L: l, R: next()}
	}
}

// addExpr reads a `-` that starts a line as the start of a new expression, so a match arm `-1 -> ...`
// is not subtracted from the previous arm.
func (p *parser) addExpr() Expr {
	l := p.mulExpr()
	for p.isPunct("+") || p.isPunct("-") && !p.cur().NL || p.isPunct("++") {
		t := p.next()
		l = &Binary{Pos: t.Pos, Op: t.Text, L: l, R: p.mulExpr()}
	}
	return l
}

func (p *parser) mulExpr() Expr {
	l := p.unaryExpr()
	for p.isPunct("*") || p.isPunct("/") || p.isPunct("%") {
		t := p.next()
		l = &Binary{Pos: t.Pos, Op: t.Text, L: l, R: p.unaryExpr()}
	}
	return l
}

func (p *parser) unaryExpr() Expr {
	if p.isPunct("-") {
		t := p.next()
		x := p.unaryExpr()
		if lit, ok := x.(*IntLit); ok {
			return &IntLit{Pos: t.Pos, V: -lit.V}
		}
		if lit, ok := x.(*FloatLit); ok {
			return &FloatLit{Pos: t.Pos, V: -lit.V}
		}
		return &Unary{Pos: t.Pos, Op: "-", X: x}
	}
	if p.isPunct("~") {
		t := p.next()
		return &Unary{Pos: t.Pos, Op: "~", X: p.unaryExpr()}
	}
	return p.postfix(p.primary())
}

func (p *parser) args() []Expr {
	p.expectPunct("(")
	var as []Expr
	for !p.isPunct(")") {
		as = append(as, p.placeholderArg())
		if !p.accept(TPunct, ",") {
			break
		}
	}
	p.expectPunct(")")
	return as
}

// placeholderArg parses one call argument. An argument that contains a `_` placeholder, other than a
// bare `_`, becomes the lambda `fn(_) => argument`, so each `_` belongs to the innermost argument
// around it. A bare `_` (and a `_` in a method receiver) is left for an enclosing argument:
// `xs.filter(seen.contains(_))` is `xs.filter(fn(x) => seen.contains(x))`.
func (p *parser) placeholderArg() Expr {
	mark := len(p.holes)
	a := p.expr()
	own := p.holes[mark:]
	if len(own) == 0 || (len(own) == 1 && a == Expr(own[0])) {
		return a
	}
	if len(own) > 1 {
		p.failHole(own[1].Pos, "a call argument may use `_` only once", "name the value: `fn(x) => ...`")
	}
	p.holes = p.holes[:mark]
	return &Lambda{Pos: a.P(), Params: []Param{{Name: "_", Pos: own[0].Pos}}, Body: a}
}

func (p *parser) failHole(pos Pos, msg, fix string) {
	panic(parseErr{&Diag{Code: "E-PARSE-PLACEHOLDER", File: p.file, Pos: pos, Msg: msg, Fix: fix}})
}

func (p *parser) fieldInits() []FieldInit {
	p.expectPunct("{")
	var fs []FieldInit
	for !p.isPunct("}") {
		f := p.ident()
		p.expectPunct(":")
		fs = append(fs, FieldInit{Name: f.Text, X: p.expr(), Pos: f.Pos})
		if !p.accept(TPunct, ",") {
			break
		}
	}
	p.expectPunct("}")
	return fs
}

func (p *parser) postfix(x Expr) Expr {
	for {
		t := p.cur()
		switch {
		case p.isPunct("(") && !t.NL:
			x = &Call{Pos: t.Pos, Fn: x, Args: p.args()}
		case p.isPunct("[") && !t.NL:
			p.next()
			idx := p.expr()
			p.expectPunct("]")
			x = &Index{Pos: t.Pos, X: x, Idx: idx}
		case p.isPunct("."):
			p.next()
			name := p.ident()
			if p.isPunct("(") && !p.cur().NL {
				args := p.args()
				x = &Call{Pos: name.Pos, Fn: &Ident{Pos: name.Pos, Name: name.Text},
					Args: append([]Expr{x}, args...), Method: true}
			} else {
				x = &Field{Pos: name.Pos, X: x, Name: name.Text}
			}
		case p.isPunct("?") && !t.NL:
			p.next()
			x = &Try{Pos: t.Pos, X: x}
		case p.isKw("with"):
			p.next()
			x = &With{Pos: t.Pos, X: x, Fields: p.fieldInits()}
		default:
			return x
		}
	}
}

func (p *parser) primary() Expr {
	t := p.cur()
	switch t.Kind {
	case TInt:
		p.next()
		return &IntLit{Pos: t.Pos, V: t.Int}
	case TFloat:
		p.next()
		return &FloatLit{Pos: t.Pos, V: t.Flt}
	case TText:
		p.next()
		return &TextLit{Pos: t.Pos, V: t.Text}
	case TIdent:
		p.next()
		if isUpper(t.Text) && p.isPunct("{") {
			return &RecordLit{Pos: t.Pos, Type: t.Text, Fields: p.fieldInits()}
		}
		id := &Ident{Pos: t.Pos, Name: t.Text}
		if t.Text == "_" {
			p.holes = append(p.holes, id)
		}
		return id
	case TPunct:
		switch t.Text {
		case "(":
			p.next()
			x := p.expr()
			p.expectPunct(")")
			return x
		case "[":
			p.next()
			l := &ListLit{Pos: t.Pos}
			for !p.isPunct("]") {
				l.Elems = append(l.Elems, p.expr())
				if !p.accept(TPunct, ",") {
					break
				}
			}
			p.expectPunct("]")
			return l
		}
	case TKeyword:
		switch t.Text {
		case "true", "false":
			p.next()
			return &BoolLit{Pos: t.Pos, V: t.Text == "true"}
		case "unit":
			// `unit` is the empty block's value, so it needs no node of its own.
			p.next()
			return &BlockExpr{Pos: t.Pos, B: &Block{Pos: t.Pos}}
		case "if":
			return p.ifExpr()
		case "match":
			return p.matchExpr()
		case "do":
			p.next()
			b := p.block()
			p.closeBlock("do", t.Pos)
			return &BlockExpr{Pos: t.Pos, B: b}
		case "for":
			return p.forExpr()
		case "while":
			p.next()
			cond := p.expr()
			p.expectKw("do")
			body := p.block()
			p.closeBlock("while", t.Pos)
			return &While{Pos: t.Pos, Cond: cond, Body: body}
		case "break":
			p.next()
			return &Break{Pos: t.Pos}
		case "continue":
			p.next()
			return &Continue{Pos: t.Pos}
		case "return":
			p.next()
			return &Return{Pos: t.Pos, X: p.expr()}
		case "fn":
			p.next()
			params := p.params()
			p.expectPunct("=>")
			mark := len(p.holes)
			body := p.expr()
			if len(p.holes) > mark {
				p.failHole(p.holes[mark].Pos, "`_` cannot stand for a parameter of an explicit `fn`",
					"name the parameter, or move the `_` into a call argument")
			}
			return &Lambda{Pos: t.Pos, Params: params, Body: body}
		}
	}
	p.fail(t.Pos, "E-PARSE-EXPR", "expected an expression, found %s", describe(t))
	return nil
}

func (p *parser) ifExpr() Expr {
	start := p.expectKw("if").Pos
	e := &If{Pos: start}
	e.Conds = append(e.Conds, p.expr())
	p.expectKw("then")
	e.Thens = append(e.Thens, p.block())
	for p.isKw("elif") {
		p.next()
		e.Conds = append(e.Conds, p.expr())
		p.expectKw("then")
		e.Thens = append(e.Thens, p.block())
	}
	if p.accept(TKeyword, "else") {
		e.Else = p.block()
	}
	p.closeBlock("if", start)
	return e
}

func (p *parser) matchExpr() Expr {
	start := p.expectKw("match").Pos
	m := &Match{Pos: start, Scrut: p.expr()}
	for !p.isKw("end") {
		if p.cur().Kind == TEOF {
			p.closeBlock("match", start)
		}
		if len(m.Arms) > 0 && armStatementStart(p.cur()) {
			p.armBodyFail(p.cur())
		}
		arm := &Arm{Pos: p.cur().Pos, Pat: p.pattern()}
		if len(m.Arms) > 0 && armStatementAfterPattern(p.cur()) {
			p.armBodyFail(p.cur())
		}
		if p.accept(TKeyword, "if") {
			arm.Guard = p.expr()
		}
		p.expectPunct("->")
		arm.Body = p.armBody()
		m.Arms = append(m.Arms, arm)
	}
	p.closeBlock("match", start)
	return m
}

// armBody parses a match arm's body: one expression, or one assignment, whose value is Unit.
func (p *parser) armBody() Expr {
	if t := p.cur(); p.isKw("let") || p.isKw("var") {
		panic(parseErr{&Diag{Code: "E-PARSE-ARM-BODY", File: p.file, Pos: t.Pos,
			Msg: fmt.Sprintf("a match arm's body is one expression or assignment, not a `%s`", t.Text),
			Fix: armBodyFix}})
	}
	switch s := p.stmt().(type) {
	case *AssignStmt:
		pos := s.Target.P()
		return &BlockExpr{Pos: pos, B: &Block{Pos: pos, Stmts: []Stmt{s}}}
	case *ExprStmt:
		return s.X
	}
	panic("unreachable")
}

// armBodyFail reports t, where the next match arm should start, as a second statement of the arm above.
func (p *parser) armBodyFail(t Token) {
	panic(parseErr{&Diag{Code: "E-PARSE-ARM-BODY", File: p.file, Pos: t.Pos,
		Msg: fmt.Sprintf("a match arm's body is one expression or assignment; this line is a second "+
			"statement for the arm above (at %s), not the next arm", describe(t)),
		Fix: armBodyFix}})
}

func (p *parser) forExpr() Expr {
	start := p.expectKw("for").Pos
	f := &For{Pos: start}
	for {
		f.Pats = append(f.Pats, p.pattern())
		if !p.accept(TPunct, ",") {
			break
		}
	}
	if len(f.Pats) > 2 {
		p.fail(start, "E-PARSE-FOR-VARS",
			"`for` binds one or two patterns (`for x in xs`, `for i, x in xs`, `for Pair(a, b) in ps`)")
	}
	p.expectKw("in")
	f.Iter = p.expr()
	p.expectKw("do")
	f.Body = p.block()
	p.closeBlock("for", start)
	return f
}

func isUpper(s string) bool { return len(s) > 0 && s[0] >= 'A' && s[0] <= 'Z' }
