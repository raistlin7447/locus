package lang

import (
	"fmt"
	"maps"
	"strings"
)

// Where a None or Err came from (spec/DESIGN.md, "A failure on a None or Err says where it was made").
// Without --release, a def that returns an Option or Result notes each None or Err it returns: the line
// that returned it, unless the value is the result of a call the def returns as its own (under `?` or
// `return`, or the call its body ends in), in which case the def only adds its name to the callee's
// note. A failure on that value in the caller (`unwrap`, a `let Some(..)` / `let Ok(..)`, `fail` in a
// `None` / `Err` arm) that reads the call directly or through a `let` names the line and the defs that
// passed it up.

// provMarks are the calls of one body that take part, found before it is compiled.
type provMarks struct {
	pass  map[*Call]bool // calls whose result the def returns as its own
	read  map[*Call]bool // calls whose result some failure site reads
	sites map[any]*Call  // failure site (an unwrap or fail *Call, a *LetStmt) -> the call it reads
}

// scanProv finds the marks of a def's or test's body; pass is set for a def that returns an Option or
// Result. Lambdas are left out: they run in frames of their own.
func scanProv(b *Block, pass bool) *provMarks {
	m := &provMarks{pass: map[*Call]bool{}, read: map[*Call]bool{}, sites: map[any]*Call{}}
	if pass {
		m.tailBlock(b)
	}
	m.block(b, map[string]*Call{}, pass)
	return m
}

func (m *provMarks) tail(e Expr) {
	switch e := e.(type) {
	case *Call:
		m.pass[e] = true
	case *If:
		for _, b := range e.Thens {
			m.tailBlock(b)
		}
		if e.Else != nil {
			m.tailBlock(e.Else)
		}
	case *Match:
		for _, a := range e.Arms {
			m.tail(a.Body)
		}
	case *BlockExpr:
		m.tailBlock(e.B)
	}
}

func (m *provMarks) tailBlock(b *Block) {
	if n := len(b.Stmts); n > 0 {
		if es, ok := b.Stmts[n-1].(*ExprStmt); ok {
			m.tail(es.X)
		}
	}
}

// callOf is the call whose result x is: x itself, or the call a `let` bound x's name to.
func callOf(x Expr, env map[string]*Call) *Call {
	switch x := x.(type) {
	case *Call:
		return x
	case *Ident:
		return env[x.Name]
	}
	return nil
}

func (m *provMarks) site(key any, c *Call) {
	if c != nil {
		m.sites[key] = c
		m.read[c] = true
	}
}

func isCallTo(e Expr, name string) (*Call, bool) {
	c, ok := e.(*Call)
	if !ok || len(c.Args) != 1 {
		return nil, false
	}
	id, ok := c.Fn.(*Ident)
	return c, ok && id.Name == name
}

func unbind(p Pattern, env map[string]*Call) {
	switch p := p.(type) {
	case *PBind:
		delete(env, p.Name)
	case *PCtor:
		for _, a := range p.Args {
			unbind(a, env)
		}
	case *PText:
		for _, a := range p.Parts {
			unbind(a, env)
		}
	}
}

func (m *provMarks) block(b *Block, env map[string]*Call, pass bool) {
	if b == nil {
		return
	}
	env = maps.Clone(env)
	for _, s := range b.Stmts {
		switch s := s.(type) {
		case *LetStmt:
			m.expr(s.X, env, pass)
			if p, ok := s.Pat.(*PCtor); ok && (p.Name == "Some" || p.Name == "Ok") {
				m.site(s, callOf(s.X, env))
			}
			unbind(s.Pat, env)
			if p, ok := s.Pat.(*PBind); ok && !s.Mutable {
				if c, ok := s.X.(*Call); ok {
					env[p.Name] = c
				}
			}
		case *AssignStmt:
			m.expr(s.Target, env, pass)
			m.expr(s.X, env, pass)
		case *ExprStmt:
			m.expr(s.X, env, pass)
		}
	}
}

func (m *provMarks) expr(e Expr, env map[string]*Call, pass bool) {
	switch e := e.(type) {
	case *Call:
		if c, ok := isCallTo(e, "unwrap"); ok {
			m.site(c, callOf(c.Args[0], env))
		}
		if _, ok := e.Fn.(*Ident); !ok {
			m.expr(e.Fn, env, pass)
		}
		for _, a := range e.Args {
			m.expr(a, env, pass)
		}
	case *Try:
		if c, ok := e.X.(*Call); ok && pass {
			m.pass[c] = true
		}
		m.expr(e.X, env, pass)
	case *Return:
		if pass {
			m.tail(e.X)
		}
		m.expr(e.X, env, pass)
	case *Match:
		m.expr(e.Scrut, env, pass)
		read := callOf(e.Scrut, env)
		for _, a := range e.Arms {
			armEnv := maps.Clone(env)
			unbind(a.Pat, armEnv)
			if p, ok := a.Pat.(*PCtor); ok && read != nil && (p.Name == "None" || p.Name == "Err") {
				m.failSites(a.Body, read)
			}
			if a.Guard != nil {
				m.expr(a.Guard, armEnv, pass)
			}
			m.expr(a.Body, armEnv, pass)
		}
	case *If:
		for _, c := range e.Conds {
			m.expr(c, env, pass)
		}
		for _, b := range e.Thens {
			m.block(b, env, pass)
		}
		m.block(e.Else, env, pass)
	case *BlockExpr:
		m.block(e.B, env, pass)
	case *For:
		m.expr(e.Iter, env, pass)
		inner := maps.Clone(env)
		for _, p := range e.Pats {
			unbind(p, inner)
		}
		m.block(e.Body, inner, pass)
	case *While:
		m.expr(e.Cond, env, pass)
		m.block(e.Body, env, pass)
	case *With:
		m.expr(e.X, env, pass)
		for _, f := range e.Fields {
			m.expr(f.X, env, pass)
		}
	case *ListLit:
		for _, x := range e.Elems {
			m.expr(x, env, pass)
		}
	case *RecordLit:
		for _, f := range e.Fields {
			m.expr(f.X, env, pass)
		}
	case *Field:
		m.expr(e.X, env, pass)
	case *Index:
		m.expr(e.X, env, pass)
		m.expr(e.Idx, env, pass)
	case *Unary:
		m.expr(e.X, env, pass)
	case *Binary:
		m.expr(e.L, env, pass)
		m.expr(e.R, env, pass)
	case *Range:
		m.expr(e.Lo, env, pass)
		m.expr(e.Hi, env, pass)
	}
}

// failSites marks a `fail(..)` that is a `None` or `Err` arm's body, or a statement of it.
func (m *provMarks) failSites(body Expr, read *Call) {
	if c, ok := isCallTo(body, "fail"); ok {
		m.site(c, read)
		return
	}
	if b, ok := body.(*BlockExpr); ok {
		for _, s := range b.B.Stmts {
			if es, ok := s.(*ExprStmt); ok {
				if c, ok := isCallTo(es.X, "fail"); ok {
					m.site(c, read)
				}
			}
		}
	}
}

// provCall records the pcs of a call just compiled that takes part.
func (fs *funcState) provCall(e *Call) {
	m := fs.prov
	if m == nil || len(fs.proto.Code) == 0 {
		return
	}
	pc := int32(len(fs.proto.Code) - 1)
	op := fs.proto.Code[pc].Op
	if (op == OpCall || op == OpCallFn) && (m.pass[e] || m.read[e]) {
		fs.provPC[e] = pc
		if m.pass[e] {
			fs.proto.ProvPass[pc] = true
		}
	}
	if op == OpCallBuiltin {
		fs.provSite(e, pc)
	}
}

// provSite records that the failure at pc reads the call its site key reads, if that call was recorded.
func (fs *funcState) provSite(key any, pc int32) {
	if c := fs.prov.sites[key]; c != nil {
		if at, ok := fs.provPC[c]; ok {
			fs.proto.ProvSites[pc] = at
		}
	}
}

// provenance is the note on the last None or Err a def returned (see the top of this file).
type provenance struct {
	ok    bool
	val   Value
	fn    string   // the def that returned it first
	line  int32    // and the line it returned it at
	via   []string // the defs that passed it up since, without repeats in a row
	depth int      // len(vm.frames) for the frame it was returned to
	proto *Proto   // that frame's proto, nil when the frame was Go code (a builtin calling back)
	call  int32    // the pc of the call in proto that returned it
}

// noteReturn notes, when r is a None or Err, that the top frame returns it at the line its return gives;
// toGo says the frame returns to Go code rather than to the frame below.
//
//go:noinline
func (vm *VM) noteReturn(r Value, line int32, toGo bool) {
	if !isNoneOrErr(r) {
		return
	}
	n := len(vm.frames)
	fr := &vm.frames[n-1]
	p := &vm.prov
	if p.ok && p.depth == n && p.proto == fr.proto && fr.proto.ProvPass[p.call] {
		last := p.fn
		if len(p.via) > 0 {
			last = p.via[len(p.via)-1]
		}
		if last != fr.proto.Name {
			p.via = append(p.via, fr.proto.Name)
		}
	} else {
		*p = provenance{ok: true, fn: fr.proto.Name, line: line, via: p.via[:0]}
	}
	p.val, p.depth, p.proto = r, n-1, nil
	if !toGo && n >= 2 {
		c := &vm.frames[n-2]
		p.proto, p.call = c.proto, int32(c.ip-1)
	}
}

// addProvNote adds to a failure on a None or Err at the top frame's current instruction where the value
// came from, when that is known: `unwrap called on None (returned by ...)`, or for a failure whose message
// does not show the value, `value does not match the `let` pattern (None returned by ...)`.
func (vm *VM) addProvNote(re *RuntimeError) {
	switch re.Code {
	case "E-RT-UNWRAP":
		if s := vm.provNote(); s != "" {
			re.Msg += " (" + s + ")"
		}
	case "E-RT-LET-PATTERN", "E-RT-FAIL":
		if s := vm.provNote(); s != "" {
			re.Msg += " (" + Show(vm.prov.val) + " " + s + ")"
		}
	}
}

// provNote says where the None or Err that a failure at the top frame's current instruction reads came
// from, as "returned by f at line 7, then by g", or is "" when that is not known. A program is one file.
func (vm *VM) provNote() string {
	n := len(vm.frames)
	p := &vm.prov
	if n == 0 || !p.ok || p.depth != n {
		return ""
	}
	fr := &vm.frames[n-1]
	if at, ok := fr.proto.ProvSites[int32(fr.ip-1)]; !ok || p.proto != fr.proto || at != p.call {
		return ""
	}
	s := fmt.Sprintf("returned by %s at line %d", p.fn, p.line)
	if len(p.via) > 0 {
		via := p.via
		more := ""
		if len(via) > 4 {
			via, more = via[:4], fmt.Sprintf(" and %d more", len(p.via)-4)
		}
		s += ", then by " + strings.Join(via, ", ") + more
	}
	return s
}

// isNoneOrErr reports whether v is a None or an Err.
func isNoneOrErr(v Value) bool {
	if v.K() != KData {
		return false
	}
	t := v.tag()
	return t == noneID || t == errID
}
