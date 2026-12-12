package lang

import (
	"fmt"
	"strings"
)

// The static checker infers a type for every expression, one top-level definition at a time, by
// unification: signatures are annotated, so inference only fills in locals, lambdas, empty collections
// and the type arguments of generic calls. Builtins are overloaded (`length` takes Text or any
// collection), so a call whose argument types are not known yet waits in `pending` until they are; at
// the end of the definition anything still unknown stays unknown, which only costs typed instructions.
// Errors are E-TYPE-... diagnostics. Name resolution mirrors codegen's in compiler.go exactly.

type checker struct {
	c       *compiler
	owner   string
	from    Sym // the definition being checked, for the references it records
	fn      *tfn
	tenv    map[string]*Ty // the def's type parameters, rigid
	def     *Def           // the def being checked, if any
	lits    []*Ty          // Int literals' variables, when the def has a `T: Num` parameter
	pending []func(final bool) bool
}

// tfn is a def, const, test or lambda body being checked.
type tfn struct {
	parent  *tfn
	scopes  []map[string]*Ty
	ret     *Ty  // what `return` and a failing `?` leave with
	tryFree bool // a test: `?` may leave with anything (the test then fails)
}

func (c *compiler) newChecker(owner string, ret *Ty) *checker {
	return &checker{c: c, owner: owner, fn: &tfn{scopes: []map[string]*Ty{{}}, ret: ret}}
}

// checkProgram types every const, def and test; codegen reads the results from c.exprTy.
func (c *compiler) checkProgram() {
	c.exprTy, c.constTy, c.constBusy = map[Expr]*Ty{}, map[string]*Ty{}, map[string]bool{}
	c.constDecl = map[string]*ConstDecl{}
	for _, k := range c.mod.Consts {
		if _, dup := c.constDecl[k.Name]; !dup {
			c.constDecl[k.Name] = k
		}
	}
	for _, k := range c.mod.Consts {
		if c.constDecl[k.Name] == k {
			c.constType(k.Name)
		}
	}
	for _, d := range c.mod.Defs {
		if idx, ok := c.prog.Defs[d.Name]; ok && c.prog.Protos[idx].Def == d {
			c.checkDef(d)
		}
	}
	for _, t := range c.mod.Tests {
		k := c.newChecker(t.Name, tyBool)
		k.from = Sym{SymTest, t.Name}
		k.fn.tryFree = true
		k.push()
		bt := k.block(t.Body, true)
		k.pop()
		k.expect(lastPos(t.Body, t.Pos), bt, tyBool, "a test must end in a Bool")
		k.solve()
	}
}

func lastPos(b *Block, def Pos) Pos {
	if n := len(b.Stmts); n > 0 {
		return b.Stmts[n-1].P()
	}
	return def
}

// constType is the type of a constant, checked on first use. A constant that depends on itself gets
// an unknown type here; codegen reports the cycle at run time.
func (c *compiler) constType(name string) *Ty {
	if t, ok := c.constTy[name]; ok {
		return t
	}
	decl := c.constDecl[name]
	if decl == nil || c.constBusy[name] {
		return newVar()
	}
	c.constBusy[name] = true
	t := newVar()
	k := c.newChecker(name, t)
	k.from = Sym{SymConst, name}
	if decl.Type != nil {
		k.typeRefs(decl.Type)
		k.expect(decl.Pos, c.tyOf(decl.Type, nil, &k.owner), t, "constant `"+name+"`")
	}
	k.expect(decl.X.P(), k.expr(decl.X), t, "constant `"+name+"`")
	k.solve()
	c.constTy[name] = t
	c.constBusy[name] = false
	return t
}

// defSig instantiates d's signature; env maps its type parameters (rigid inside d, fresh at a call).
func (c *compiler) defSig(d *Def, env map[string]*Ty, owner *string) ([]*Ty, *Ty) {
	var params []*Ty
	for _, p := range d.Params {
		params = append(params, c.tyOf(p.Type, env, owner))
	}
	return params, c.tyOf(d.Ret, env, owner)
}

// instDef instantiates d's signature at a use. It also returns the types its `T: Num`
// parameters take there, in order, which codegen uses to pick the def's instantiation.
func (c *compiler) instDef(d *Def) ([]*Ty, *Ty, []*Ty) {
	env := map[string]*Ty{}
	var nums []*Ty
	for _, tp := range d.TParams {
		env[tp] = newVar()
		if numBound(d, tp) {
			nums = append(nums, env[tp])
		}
	}
	params, ret := c.defSig(d, env, nil)
	return params, ret, nums
}

// numBound reports whether d declares its type parameter tp `tp: Num`. Another language's name for it
// (`T: Numeric`) counts too, after its own diagnostic, so the def's arithmetic reports nothing more.
func numBound(d *Def, tp string) bool {
	for _, b := range d.TBounds {
		if b.Param == tp && (b.Name == "Num" || numericNames[b.Name]) {
			return true
		}
	}
	return false
}

func (c *compiler) checkDef(d *Def) {
	tenv := map[string]*Ty{}
	var nums []*Ty
	for _, tp := range d.TParams {
		tenv[tp] = &Ty{name: tp, rigid: true, num: numBound(d, tp)}
		if tenv[tp].num {
			nums = append(nums, tenv[tp])
		}
	}
	if nums != nil {
		c.numParams[d.Name] = nums
	}
	owner := d.Name
	for _, b := range d.TBounds {
		if b.Name != "Num" {
			c.errAt(b.Pos, owner, "E-TYPE-CONSTRAINT", boundFix(b.Name),
				"`%s` is not a constraint; the one constraint is `Num` (Int, Float or Frac)", b.Name)
		}
	}
	params, ret := c.defSig(d, tenv, &owner)
	k := c.newChecker(d.Name, ret)
	k.tenv = tenv
	k.def = d
	k.from = Sym{SymDef, d.Name}
	for i, p := range d.Params {
		k.typeRefs(p.Type)
		k.declare(p.Name, params[i])
	}
	k.typeRefs(d.Ret)
	for _, r := range d.Requires {
		k.expect(r.P(), k.expr(r), tyBool, "a `requires` clause")
	}
	k.push()
	bt := k.block(d.Body, true)
	k.pop()
	k.expect(lastPos(d.Body, d.Pos), bt, ret, "the result of `"+d.Name+"`")
	k.push()
	k.declare("result", ret)
	for _, e := range d.Ensures {
		k.expect(e.P(), k.expr(e), tyBool, "an `ensures` clause")
	}
	k.pop()
	k.solve()
}

// ---- helpers ----

func (k *checker) err(pos Pos, code, fix, format string, args ...any) {
	k.c.errAt(pos, k.owner, code, fix, format, args...)
}

// expect unifies got with want, reporting E-TYPE-MISMATCH (what names the place) when they differ.
func (k *checker) expect(pos Pos, got, want *Ty, what string) bool {
	return k.expectFix(pos, got, want, what, "")
}

// expectFix is expect with a fix that, when not empty, replaces the one the types suggest.
func (k *checker) expectFix(pos Pos, got, want *Ty, what, hint string) bool {
	if unify(got, want) {
		return true
	}
	fix := ""
	g, w := got.prune(), want.prune()
	switch {
	case g.name == "Int" && w.name == "Float" || g.name == "Float" && w.name == "Int":
		fix = "there are no implicit conversions: use to_float(x), or floor/round/trunc"
	case g.name == "Frac" && w.name == "Float" || g.name == "Float" && w.name == "Frac":
		fix = "a Frac mixes with an Int, not a Float: use to_float(f)"
	case g.name == "Int" && w.name == "Frac":
		fix = "frac(n) makes an Int a Frac"
	case g.name == "Frac" && w.name == "Int":
		fix = "to_int(f) for a whole Frac, or floor/ceil/round/trunc"
	case g.num && w.name == "Int" && !w.rigid || w.num && g.name == "Int" && !g.rigid:
		fix = "an Int literal can be a `T: Num`, but an Int value cannot; there is no conversion to T"
	case g.num && w.name == "Float" && !w.rigid || w.num && g.name == "Float" && !g.rigid:
		fix = "a `T: Num` may be Int, so it does not mix with a Float; take the value as a T parameter"
	}
	if hint != "" {
		fix = hint
	}
	k.err(pos, "E-TYPE-MISMATCH", fix, "%s: expected %s, got %s", what, want, got)
	return false
}

// whenKnown runs f with t's outermost form as soon as that is known: now, or later in the definition.
// f never runs if t stays unknown.
func (k *checker) whenKnown(t *Ty, f func(t *Ty)) {
	if p := t.prune(); !p.isVar() {
		f(p)
		return
	}
	k.pending = append(k.pending, func(final bool) bool {
		if p := t.prune(); !p.isVar() {
			f(p)
			return true
		}
		return final
	})
}

// solve settles the pending checks. When none can make progress, Int literals still unknown become
// Int; if there are none, the oldest check is told it is final (it gives up, or takes a default),
// which may unblock the others.
func (k *checker) solve() {
	defer k.defaultLits()
	for len(k.pending) > 0 {
		progress := false
		for i := 0; i < len(k.pending); i++ {
			p := k.pending[i]
			if p(false) {
				k.pending = append(k.pending[:i:i], k.pending[i+1:]...)
				i--
				progress = true
			}
		}
		if !progress && k.defaultLits() {
			continue
		}
		if !progress {
			p := k.pending[0]
			k.pending = k.pending[1:]
			p(true)
		}
	}
}

// defaultLits makes the Int literals whose type is still unknown Int, and reports whether there were any.
func (k *checker) defaultLits() bool {
	found := false
	for _, v := range k.lits {
		if p := v.prune(); p.isVar() {
			p.ref = tyInt
			found = true
		}
	}
	k.lits = nil
	return found
}

func (k *checker) push() { k.fn.scopes = append(k.fn.scopes, map[string]*Ty{}) }
func (k *checker) pop()  { k.fn.scopes = k.fn.scopes[:len(k.fn.scopes)-1] }

func (k *checker) declare(name string, t *Ty) { k.fn.scopes[len(k.fn.scopes)-1][name] = t }

// lookup finds a local of this function or of an enclosing one (a capture).
func (k *checker) lookup(name string) *Ty {
	for f := k.fn; f != nil; f = f.parent {
		for i := len(f.scopes) - 1; i >= 0; i-- {
			if t, ok := f.scopes[i][name]; ok {
				return t
			}
		}
	}
	return nil
}

// isNum reports whether t is Int, Float, Frac or a type parameter declared `T: Num`.
func isNum(t *Ty) bool {
	return t.num || !t.rigid && (t.name == "Int" || t.name == "Float" || t.name == "Frac")
}

// numeric requires t to be Int, Float or Frac, for the operator or builtin named by what.
func (k *checker) numeric(pos Pos, t *Ty, what string) {
	k.whenKnown(t, func(t *Ty) {
		if !isNum(t) {
			fix := k.numFix(t)
			if t.name == "Text" && what == "`+`" {
				fix = "join text with ++"
			}
			k.err(pos, "E-TYPE-OPERAND", fix, "%s needs Int, Float or Frac, got %s", what, t)
		}
	})
}

// numFix is the fix for arithmetic on t when t is a type parameter of the def being checked without
// `Num`: the def's brackets with the constraint added.
func (k *checker) numFix(t *Ty) string {
	if !t.rigid || k.def == nil {
		return ""
	}
	var ps []string
	for _, tp := range k.def.TParams {
		if tp == t.name || numBound(k.def, tp) {
			tp += ": Num"
		}
		ps = append(ps, tp)
	}
	return fmt.Sprintf("declare `%s: Num` to use %s as a number: `def %s[%s](...)`", t.name, t.name, k.def.Name,
		strings.Join(ps, ", "))
}

// numericNames are constraints from other languages that mean `Num`.
var numericNames = map[string]bool{"Numeric": true, "Number": true, "Integer": true, "Integral": true, "Real": true,
	"Fractional": true, "Float": true, "Int": true, "Add": true, "Sub": true, "Mul": true, "Div": true, "Rem": true,
	"Neg": true, "Sum": true, "Arithmetic": true, "Signed": true, "Zero": true, "AdditiveArithmetic": true,
	"BinaryInteger": true, "FloatingPoint": true, "SignedNumeric": true}

// boundFix is the fix for a constraint that does not exist.
func boundFix(name string) string {
	if numericNames[name] {
		return "write `Num` for arithmetic: `T: Num`"
	}
	return "remove `: " + name + "`: every type already has `==`, `<`, `str` and works as a Map key; " +
		"`Num` is only for arithmetic"
}

// elemOf is the element type of a sequence (List, Set, Map keys, Range), for the builtin named by what.
func (k *checker) elemOf(pos Pos, t *Ty, what string) *Ty {
	e := newVar()
	k.whenKnown(t, func(t *Ty) {
		switch {
		case t.rigid:
		case t.name == "List" || t.name == "Set" || t.name == "Map":
			unify(e, t.args[0])
			return
		case t.name == "Range":
			unify(e, tyInt)
			return
		}
		k.err(pos, "E-TYPE-OPERAND", "", "%s needs a List, Set, Map or Range, got %s", what, t)
	})
	return e
}

// ---- statements ----

// block checks statements in a new scope's worth of names (the caller pushes it). With want, the
// block's value is used: it is its final expression's, or Unit.
func (k *checker) block(b *Block, want bool) *Ty {
	result := tyUnit
	for i, s := range b.Stmts {
		last := i == len(b.Stmts)-1
		switch s := s.(type) {
		case *LetStmt:
			xt := k.expr(s.X)
			if s.Type != nil {
				k.typeRefs(s.Type)
				at := k.c.tyOf(s.Type, k.tenv, &k.owner)
				k.expect(s.X.P(), xt, at, "the value of this `let`")
				xt = at
			}
			k.pattern(s.Pat, xt)
		case *AssignStmt:
			k.assign(s)
		case *ExprStmt:
			t := k.exprW(s.X, last && want)
			if last {
				result = t
			}
		}
		if last {
			if _, ok := s.(*ExprStmt); !ok {
				result = tyUnit
			}
		}
	}
	return result
}

func (k *checker) assign(s *AssignStmt) {
	tt := k.expr(s.Target)
	vt := k.expr(s.X)
	if s.Op == "=" {
		k.expect(s.X.P(), vt, tt, "assigned value")
		return
	}
	k.expect(s.X.P(), k.binop(s.Pos, s.Op, tt, vt), tt, "`"+s.Op+"=` result")
}

func (k *checker) pattern(p Pattern, t *Ty) {
	switch p := p.(type) {
	case *PBind:
		k.declare(p.Name, t)
	case *PLit:
		k.expect(p.Pos, t, k.expr(p.X), "pattern")
	case *PText:
		k.expect(p.Pos, t, tyText, "text pattern")
		for _, part := range p.Parts {
			if b, ok := part.(*PBind); ok {
				k.declare(b.Name, tyText)
			}
		}
	case *PCtor:
		ci := k.c.prog.Ctors[p.Name]
		if ci == nil {
			return
		}
		k.ref(Sym{SymCtor, p.Name}, p.Pos, UsePattern)
		res, fields := k.c.ctorType(ci)
		k.expect(p.Pos, t, res, "pattern `"+p.Name+"`")
		if len(p.Args) == len(fields) {
			for i, a := range p.Args {
				k.pattern(a, fields[i])
			}
		}
	}
}

// ---- expressions ----

func (k *checker) expr(e Expr) *Ty { return k.exprW(e, true) }

// exprW checks e and records its type. want is false when e's value is discarded, so the branches of
// an `if` or `match` need not agree.
func (k *checker) exprW(e Expr, want bool) *Ty {
	t := k.infer(e, want)
	k.c.exprTy[e] = t
	return t
}

func (k *checker) infer(e Expr, want bool) *Ty {
	switch e := e.(type) {
	case *IntLit:
		if k.def != nil && k.c.numParams[k.def.Name] != nil {
			v := &Ty{lit: true}
			k.lits = append(k.lits, v)
			return v
		}
		return tyInt
	case *FloatLit:
		return tyFloat
	case *TextLit:
		return tyText
	case *BoolLit:
		return tyBool
	case *Ident:
		return k.ident(e)
	case *ListLit:
		el := newVar()
		for _, x := range e.Elems {
			k.expect(x.P(), k.expr(x), el, "list elements must have one type")
		}
		return con("List", el)
	case *RecordLit:
		ci := k.c.prog.Types[e.Type]
		if ci == nil {
			for _, f := range e.Fields {
				k.expr(f.X)
			}
			return newVar()
		}
		k.ref(Sym{SymCtor, e.Type}, e.Pos, UseRecord)
		res, fields := k.c.ctorType(ci)
		for _, f := range e.Fields {
			ft := k.expr(f.X)
			for i, n := range ci.Fields {
				if n == f.Name && i < len(fields) {
					k.ref(fieldSym(e.Type, f.Name), f.Pos, UseFieldInit)
					k.expect(f.X.P(), ft, fields[i], "field `"+f.Name+"` of "+e.Type)
				}
			}
		}
		return res
	case *Call:
		return k.call(e)
	case *Field:
		xt := k.expr(e.X)
		r := newVar()
		k.whenKnown(xt, func(t *Ty) { k.field(e.Pos, t, e.Name, r, UseField) })
		return r
	case *Index:
		ct, it := k.expr(e.X), k.expr(e.Idx)
		r := newVar()
		k.whenKnown(ct, func(t *Ty) {
			switch {
			case t.name == "List" && !t.rigid:
				k.expect(e.Idx.P(), it, tyInt, "list index")
				unify(r, t.args[0])
			case t.name == "Map" && !t.rigid:
				k.expect(e.Idx.P(), it, t.args[0], "map key")
				unify(r, t.args[1])
			case t.name == "Grid" && !t.rigid:
				// An Int index is most likely `g[r][c]`; the element type stays unknown then, so the
				// second index reports nothing more.
				if !unify(it, tyPos) {
					k.err(e.Idx.P(), "E-TYPE-MISMATCH", "index a Grid with a Pos: `g[Pos(r, c)]`",
						"grid index: expected Pos, got %s", it)
					return
				}
				unify(r, t.args[0])
			default:
				fix := ""
				switch {
				case t.name == "Text":
					fix = "use chars(t)[i] or slice(t, a, b)"
				case t.name == "Pos":
					fix = "index a Grid with the whole Pos: `g[Pos(r, c)]`, not `g[r][c]`"
				}
				k.err(e.Pos, "E-TYPE-OPERAND", fix, "only a List, Map or Grid can be indexed, got %s", t)
			}
		})
		return r
	case *Unary:
		xt := k.expr(e.X)
		if e.Op == "not" {
			k.expect(e.X.P(), xt, tyBool, "`not`")
			return tyBool
		}
		if e.Op == "~" {
			if !k.bitOperand(e.Pos, "~", xt) {
				return newVar()
			}
			return tyInt
		}
		k.whenKnown(xt, func(t *Ty) {
			if !isNum(t) && !isPos(t) {
				k.err(e.Pos, "E-TYPE-OPERAND", k.numFix(t), "unary `-` needs Int, Float, Frac or Pos, got %s", t)
			}
		})
		return xt
	case *Binary:
		return k.binop(e.Pos, e.Op, k.expr(e.L), k.expr(e.R))
	case *Range:
		k.expect(e.Lo.P(), k.expr(e.Lo), tyInt, "range bound")
		k.expect(e.Hi.P(), k.expr(e.Hi), tyInt, "range bound")
		return tyRange
	case *If:
		r := newVar()
		for i, cond := range e.Conds {
			k.expect(cond.P(), k.expr(cond), tyBool, "`if` condition")
			k.branch(e.Thens[i], want && e.Else != nil, r)
		}
		if e.Else == nil {
			return tyUnit
		}
		k.branch(e.Else, want, r)
		if !want {
			return tyUnit
		}
		return r
	case *Match:
		st := k.expr(e.Scrut)
		r := newVar()
		for _, arm := range e.Arms {
			k.push()
			k.pattern(arm.Pat, st)
			if arm.Guard != nil {
				k.expect(arm.Guard.P(), k.expr(arm.Guard), tyBool, "guard")
			}
			bt := k.exprW(arm.Body, want)
			if want {
				k.expect(arm.Body.P(), bt, r, "`match` arms must have one type")
			}
			k.pop()
		}
		if !want {
			return tyUnit
		}
		return r
	case *BlockExpr:
		k.push()
		t := k.block(e.B, want)
		k.pop()
		return t
	case *For:
		k.forExpr(e)
		return tyUnit
	case *While:
		k.expect(e.Cond.P(), k.expr(e.Cond), tyBool, "`while` condition")
		k.push()
		k.block(e.Body, false)
		k.pop()
		return tyUnit
	case *Break, *Continue:
		return newVar()
	case *Lambda:
		return k.lambda(e)
	case *With:
		xt := k.expr(e.X)
		for _, f := range e.Fields {
			ft := k.expr(f.X)
			k.whenKnown(xt, func(t *Ty) { k.field(f.Pos, t, f.Name, ft, UseFieldInit) })
		}
		return xt
	case *Try:
		xt := k.expr(e.X)
		r := newVar()
		fn := k.fn
		k.whenKnown(xt, func(t *Ty) {
			switch {
			case t.name == "Option" && !t.rigid:
				unify(r, t.args[0])
				if !fn.tryFree {
					k.expect(e.Pos, fn.ret, con("Option", newVar()), "`?` on an Option leaves with None, so the result")
				}
			case t.name == "Result" && !t.rigid:
				unify(r, t.args[0])
				if !fn.tryFree {
					k.expect(e.Pos, fn.ret, con("Result", newVar(), t.args[1]),
						"`?` on a Result leaves with its Err, so the result")
				}
			default:
				k.err(e.Pos, "E-TYPE-OPERAND", "", "`?` needs an Option or Result, got %s", t)
			}
		})
		return r
	case *Return:
		xt := k.expr(e.X)
		k.expect(e.X.P(), xt, k.fn.ret, "`return` value")
		return newVar()
	}
	panic(fmt.Sprintf("checker: unhandled expression %T", e))
}

// branch checks one branch of an `if`; with want, its value must have type r.
func (k *checker) branch(b *Block, want bool, r *Ty) {
	k.push()
	t := k.block(b, want)
	k.pop()
	if want {
		k.expect(lastPos(b, b.Pos), t, r, "`if` branches must have one type")
	}
}

// field unifies r with the type of field name of a value of type t; use says how the field is named.
func (k *checker) field(pos Pos, t *Ty, name string, r *Ty, use string) {
	ft, consistent := k.c.fieldOf(t, name)
	if ft == nil {
		k.err(pos, "E-TYPE-FIELD", fieldHint(name), "%s has no field `%s`", t, name)
		return
	}
	k.ref(fieldSym(t.name, name), pos, use)
	if !consistent {
		k.err(pos, "E-TYPE-FIELD", "", "the constructors of %s give field `%s` different types", t.name, name)
	}
	k.expect(pos, r, ft, "field `"+name+"`")
}

func (k *checker) binop(pos Pos, op string, l, r *Ty) *Ty {
	switch op {
	case "and", "or":
		k.expect(pos, l, tyBool, "`"+op+"`")
		k.expect(pos, r, tyBool, "`"+op+"`")
		return tyBool
	case "+", "-", "*", "/", "%":
		return k.arithop(pos, op, l, r)
	case "&", "|", "^", "<<", ">>":
		if !k.bitOperand(pos, op, l) || !k.bitOperand(pos, op, r) {
			return newVar() // one error, not a second one about the result
		}
		return tyInt
	case "++":
		k.expect(pos, r, l, "both sides of `"+op+"` must have one type")
		k.whenKnown(l, func(t *Ty) {
			if t.rigid || t.name != "Text" && t.name != "List" {
				k.err(pos, "E-TYPE-OPERAND", "convert with str(x)", "`++` joins two Texts or two Lists, got %s", t)
			}
		})
		return l
	}
	k.cmpop(pos, op, l, r)
	return tyBool
}

// boolBitFixes are the fixes for a bit operator on a Bool: the logical operator it was meant as.
var boolBitFixes = map[string]string{"&": "write `and` for Bools", "|": "write `or` for Bools",
	"^": "write `!=` for Bools", "~": "write `not` for Bools"}

// bitOperand checks an operand of `& | ^ << >> ~`, which take Ints only, and reports whether it is one.
func (k *checker) bitOperand(pos Pos, op string, t *Ty) bool {
	p := t.prune()
	if p.isVar() {
		return k.expect(pos, t, tyInt, "`"+op+"`")
	}
	if p.name == "Int" && !p.rigid {
		return true
	}
	fix := ""
	if p.name == "Bool" && !p.rigid {
		fix = boolBitFixes[op]
	}
	k.err(pos, "E-TYPE-OPERAND", fix, "`%s` needs Int, got %s", op, p)
	return false
}

func isPos(t *Ty) bool  { return t.name == "Pos" && !t.rigid }
func isFrac(t *Ty) bool { return t.name == "Frac" && !t.rigid }

// mixable reports whether t is Int or Frac, the two types an operator mixes (`f * 2`, `f == 0`).
func mixable(t *Ty) bool { return isFrac(t) || t.name == "Int" && !t.rigid }

// mixed reports whether l and r are an Int and a Frac, in either order.
func mixed(l, r *Ty) bool { return mixable(l) && mixable(r) && isFrac(l) != isFrac(r) }

// arithop types `+ - * / %`: two Ints, Floats or Fracs, or an Int with a Frac (exact, so the result is
// a Frac); `+` and `-` on two Pos; and a Pos scaled by an Int (`k * p`, `p * k`, `p / k`, `p % k`).
// While a side is unknown (a lambda parameter) and the other is an Int or Frac, or could be scaled, the
// check waits; a side that stays unknown takes the plain rule: both sides one type.
func (k *checker) arithop(pos Pos, op string, l, r *Ty) *Ty {
	res := newVar()
	scale := op == "*" || op == "/" || op == "%"
	try := func(final bool) bool {
		lt, rt, ft := l.prune(), r.prune(), res.prune()
		result := func(t *Ty) { k.expect(pos, t, res, "`"+op+"` result") }
		switch {
		case scale && isPos(lt) && isPos(rt):
			k.err(pos, "E-TYPE-OPERAND", "apply it to each field: `Pos(a.r "+op+" b.r, a.c "+op+" b.c)`",
				"`%s` scales a Pos by an Int, not by another Pos", op)
			result(tyPos)
		case scale && isPos(lt):
			k.expect(pos, r, tyInt, "a Pos scales by an Int")
			result(tyPos)
		case scale && isPos(rt) && op == "*":
			k.expect(pos, l, tyInt, "a Pos scales by an Int")
			result(tyPos)
		case scale && isPos(rt):
			k.err(pos, "E-TYPE-OPERAND", "", "`%s` needs the Pos on the left and an Int on the right: `p %s k`, "+
				"got %s %s Pos", op, op, lt, op)
			result(tyPos)
		case mixed(lt, rt):
			result(tyFrac)
		case !final && (ft.isVar() || isPos(ft) || isFrac(ft)) &&
			(scale && (lt.isVar() || rt.isVar() && op == "*") || lt.isVar() && mixable(rt) || rt.isVar() && mixable(lt)):
			return false
		default:
			k.expect(pos, r, l, "both sides of `"+op+"` must have one type")
			k.whenKnown(l, func(t *Ty) {
				if isNum(t) || !scale && isPos(t) {
					return
				}
				fix := k.numFix(t)
				if t.name == "Text" && op == "+" {
					fix = "join text with ++"
				}
				if !scale && t.name != "Text" && !t.rigid && k.c.prog.Types[t.name] != nil {
					fix = "`+` and `-` work on Int, Float and the built-in `Pos { r: Int, c: Int }`"
				}
				if scale {
					k.err(pos, "E-TYPE-OPERAND", fix, "`%s` needs Int, Float or Frac, got %s", op, t)
				} else {
					k.err(pos, "E-TYPE-OPERAND", fix, "`%s` needs Int, Float, Frac or Pos, got %s", op, t)
				}
			})
			result(l)
		}
		return true
	}
	if !try(false) {
		k.pending = append(k.pending, try)
	}
	return res
}

// cmpop types a comparison: both sides one type, or an Int and a Frac. A side that is unknown while
// the other is an Int or Frac waits, as in arithop.
func (k *checker) cmpop(pos Pos, op string, l, r *Ty) {
	try := func(final bool) bool {
		lt, rt := l.prune(), r.prune()
		switch {
		case mixed(lt, rt):
		case !final && (lt.isVar() && mixable(rt) || rt.isVar() && mixable(lt)):
			return false
		default:
			k.expect(pos, r, l, "both sides of `"+op+"` must have one type")
		}
		return true
	}
	if !try(false) {
		k.pending = append(k.pending, try)
	}
}

func (k *checker) ident(e *Ident) *Ty {
	name := e.Name
	if t := k.lookup(name); t != nil {
		return t
	}
	if _, ok := k.c.prog.GlobalIdx[name]; ok {
		k.ref(Sym{SymConst, name}, e.Pos, UseValue)
		return k.c.constType(name)
	}
	if _, ok := k.c.prog.Defs[name]; ok {
		k.ref(Sym{SymDef, name}, e.Pos, UseValue)
		params, ret, nums := k.c.instDef(k.c.defs[name])
		k.numArgs(e.Pos, e, k.c.defs[name], nums)
		return fnTy(params, ret)
	}
	if ci := k.c.prog.Ctors[name]; ci != nil {
		k.ref(Sym{SymCtor, name}, e.Pos, UseValue)
		if len(ci.Fields) == 0 {
			t, _ := k.c.ctorType(ci)
			return t
		}
		return newVar()
	}
	if bi, ok := builtinIndex[name]; ok && !strings.HasPrefix(name, "__") {
		k.ref(Sym{SymBuiltin, name}, e.Pos, UseValue)
		return k.builtinValue(e.Pos, builtinList[bi])
	}
	return newVar()
}

func (k *checker) args(as []Expr) []*Ty {
	var ts []*Ty
	for _, a := range as {
		ts = append(ts, k.expr(a))
	}
	return ts
}

func (k *checker) call(e *Call) *Ty {
	id, isIdent := e.Fn.(*Ident)
	if !isIdent {
		return k.apply(e, k.expr(e.Fn), k.args(e.Args))
	}
	name := id.Name
	if !e.Method {
		if t := k.lookup(name); t != nil {
			k.c.exprTy[id] = t
			return k.apply(e, t, k.args(e.Args))
		}
	}
	if _, ok := k.c.prog.Defs[name]; ok {
		k.ref(Sym{SymDef, name}, id.Pos, UseCall)
		d := k.c.defs[name]
		params, ret, nums := k.c.instDef(d)
		args := k.args(e.Args)
		defer k.numArgs(e.Pos, e, d, nums)
		if len(args) == len(params) {
			hidden := hiddenBuiltinFix(name)
			for i, a := range args {
				k.expectFix(e.Args[i].P(), a, params[i], fmt.Sprintf("argument `%s` of `%s`", d.Params[i].Name, name),
					hidden)
			}
		}
		return ret
	}
	if ci := k.c.prog.Ctors[name]; ci != nil {
		k.ref(Sym{SymCtor, name}, id.Pos, UseCall)
		res, fields := k.c.ctorType(ci)
		args := k.args(e.Args)
		if len(args) == len(fields) {
			for i, a := range args {
				what := fmt.Sprintf("field %d of `%s`", i+1, name)
				if ci.Fields[i] != "" {
					what = fmt.Sprintf("field `%s` of `%s`", ci.Fields[i], name)
				}
				k.expect(e.Args[i].P(), a, fields[i], what)
			}
		}
		return res
	}
	args := k.args(e.Args)
	if bi, ok := builtinIndex[name]; ok && !strings.HasPrefix(name, "__") {
		k.ref(Sym{SymBuiltin, name}, id.Pos, UseCall)
		b := builtinList[bi]
		r := newVar()
		if len(args) >= b.Min && len(args) <= b.Max {
			k.builtin(e.Pos, name, args, r)
		}
		return r
	}
	return newVar()
}

// numArgs records the types a use of d gives its `T: Num` parameters, and checks that each is numeric.
func (k *checker) numArgs(pos Pos, e Expr, d *Def, nums []*Ty) {
	if nums == nil {
		return
	}
	k.c.inst[e] = nums
	i := 0
	for _, tp := range d.TParams {
		if !numBound(d, tp) {
			continue
		}
		tp := tp
		k.whenKnown(nums[i], func(t *Ty) {
			if !isNum(t) {
				k.err(pos, "E-TYPE-CONSTRAINT", k.numFix(t), "`%s` needs %s: Num (Int, Float or Frac), got %s",
					d.Name, tp, t)
			}
		})
		i++
	}
}

// apply calls a function value of type ft.
func (k *checker) apply(e *Call, ft *Ty, args []*Ty) *Ty {
	r := newVar()
	if ft.prune().isVar() {
		unify(ft, fnTy(args, r))
		return r
	}
	k.whenKnown(ft, func(t *Ty) {
		if t.name != "Fn" || t.rigid {
			k.err(e.Pos, "E-TYPE-OPERAND", "", "only a function can be called, got %s", t)
			return
		}
		if len(t.args)-1 != len(args) {
			k.err(e.Pos, "E-TYPE-MISMATCH", "", "this function takes %d arguments, got %d", len(t.args)-1, len(args))
			return
		}
		for i, a := range args {
			k.expect(e.Args[i].P(), a, t.args[i], fmt.Sprintf("argument %d", i+1))
		}
		unify(r, t.args[len(t.args)-1])
	})
	return r
}

// builtinValue types a builtin used as a value. Its arity, when it has a choice (min, max), comes
// from how the value is used.
func (k *checker) builtinValue(pos Pos, b *Builtin) *Ty {
	mk := func(n int) *Ty {
		params := make([]*Ty, n)
		for i := range params {
			params[i] = newVar()
		}
		r := newVar()
		k.builtin(pos, b.Name, params, r)
		return fnTy(params, r)
	}
	if b.Min == b.Max {
		return mk(b.Min)
	}
	f := newVar()
	k.pending = append(k.pending, func(final bool) bool {
		p := f.prune()
		if p.isVar() && !final {
			return false
		}
		n := b.Min
		if !p.isVar() && p.name == "Fn" && len(p.args)-1 >= b.Min && len(p.args)-1 <= b.Max {
			n = len(p.args) - 1
		}
		k.expect(pos, f, mk(n), "`"+b.Name+"` used as a value")
		return true
	})
	return f
}

// builtin types a call of a builtin with arguments of types args, unifying its result with r. The
// alternative is chosen as soon as the argument types single one out.
func (k *checker) builtin(pos Pos, name string, args []*Ty, r *Ty) {
	if customBuiltins[name] {
		k.customBuiltin(pos, name, args, r)
		return
	}
	var alts []bsig
	for _, s := range builtinSigs(name) {
		if len(s.params) == len(args) {
			alts = append(alts, s)
		}
	}
	try := func(final bool) bool {
		var cands []bsig
		allSure, best := true, -1
		bestLoose := 0
		for _, s := range alts {
			ok, sure, loose := true, true, 0
			for i, p := range s.params {
				o, su, l := fit(p, args[i])
				ok, sure, loose = ok && o, sure && su, loose+l
			}
			if !ok {
				continue
			}
			cands = append(cands, s)
			allSure = allSure && sure
			if best < 0 || loose < bestLoose {
				best, bestLoose = len(cands)-1, loose
			}
		}
		switch {
		case len(cands) == 0:
			var got []string
			for _, a := range args {
				got = append(got, a.String())
			}
			fix := "it takes " + sigList(name)
			if h := gridHints[name]; h != "" && len(args) > 0 && args[0].prune().name == "Grid" {
				fix = h
			}
			if h := mapHints[name]; h != "" && len(args) > 0 && args[0].prune().name == "Map" {
				fix = h
			}
			if h := floatHints[name]; h != "" && len(args) > 0 && args[0].prune().name == "Float" {
				fix = h
			}
			if h := argHints[name]; h != "" {
				fix = h
			}
			k.err(pos, "E-TYPE-OPERAND", fix, "`%s` does not take (%s)", name, strings.Join(got, ", "))
			return true
		case len(cands) > 1 && !allSure && !final:
			return false
		case len(cands) > 1 && !allSure:
			return true
		}
		s := cands[best]
		// A type parameter can stand for any type at run time, so it cannot pick the catch-all
		// alternative over a specific one: `repeat(x, n)` with `x: T` would repeat text when T is Text.
		for i, p := range s.params {
			if !args[i].prune().rigid || !(len(p.Args) == 0 && isTypeVar(p.Name)) {
				continue
			}
			for _, o := range alts {
				if q := o.params[i]; !(len(q.Args) == 0 && isTypeVar(q.Name)) {
					k.err(pos, "E-TYPE-OPERAND", "it takes "+sigList(name),
						"`%s` does different things for different types, so its argument %d cannot be the type "+
							"parameter %s", name, i+1, args[i])
					return true
				}
			}
		}
		env := map[string]*Ty{}
		for i, p := range s.params {
			k.expect(pos, args[i], sigTy(p, env), fmt.Sprintf("argument %d of `%s`", i+1, name))
		}
		unify(r, sigTy(s.ret, env))
		if n, ok := env["N"]; ok {
			k.numeric(pos, n, "`"+name+"`")
		}
		return true
	}
	if !try(false) {
		k.pending = append(k.pending, try)
	}
}

func (k *checker) customBuiltin(pos Pos, name string, args []*Ty, r *Ty) {
	what := "`" + name + "`"
	switch name {
	case "flat_map": // (Seq[T], Fn(T) -> Seq[U]) -> List[U]
		t, res := k.elemOf(pos, args[0], what), newVar()
		k.expect(pos, args[1], fnTy([]*Ty{t}, res), "argument 2 of `flat_map`")
		unify(r, con("List", k.elemOf(pos, res, "the function passed to `flat_map`")))
	case "flatten": // (Seq[Seq[T]]) -> List[T]
		unify(r, con("List", k.elemOf(pos, k.elemOf(pos, args[0], what), what)))
	case "transpose": // (Seq[Seq[T]]) -> List[List[T]]
		unify(r, con("List", con("List", k.elemOf(pos, k.elemOf(pos, args[0], what), what))))
	case "bfs": // (T or List[T] or Set[T], Fn(T) -> List[T][, Int]) -> Map[T, Int]
		s := newVar()
		k.expect(pos, args[1], fnTy([]*Ty{s}, con("List", s)), "argument 2 of `bfs`")
		if len(args) == 3 {
			k.expect(pos, args[2], tyInt, "argument 3 of `bfs`")
		}
		unify(r, con("Map", s, tyInt))
		k.starts(pos, name, args[0], s)
	case "shortest", "dijkstra":
		// shortest: (T or List[T] or Set[T], Fn(T) -> List[T], Fn(T) -> Bool or T[, Fn(T) -> Int]) -> Option[Int]
		// dijkstra: the same with Fn(T) -> List[Pair[T, Int]], or only its first two -> Map[T, Int]
		s := newVar()
		step := s
		if name == "dijkstra" {
			step = newVar()
		}
		k.expect(pos, args[1], fnTy([]*Ty{s}, con("List", step)), "argument 2 of `"+name+"`")
		if name == "dijkstra" {
			// A step is a (state, cost) Pair. Wait until what next gives is known, so that bare states
			// are named as such rather than reported inside next.
			k.pending = append(k.pending, func(final bool) bool {
				if !ground(step) && !final {
					return false
				}
				k.expectFix(pos, step, con("Pair", s, tyInt), "a step of `dijkstra`", dijkstraStepFix)
				return true
			})
		}
		if len(args) == 4 {
			k.expect(pos, args[3], fnTy([]*Ty{s}, tyInt), "argument 4 of `"+name+"`")
		}
		k.starts(pos, name, args[0], s)
		if len(args) == 2 {
			unify(r, con("Map", s, tyInt))
			return
		}
		unify(r, con("Option", tyInt))
		// The third argument is a test of a state when it is a function (a state never is), else a goal.
		k.pending = append(k.pending, func(final bool) bool {
			d := args[2].prune()
			if d.isVar() && !final {
				return false
			}
			if !d.isVar() && d.name == "Fn" {
				k.expect(pos, args[2], fnTy([]*Ty{s}, tyBool), "argument 3 of `"+name+"`")
			} else {
				k.expect(pos, args[2], s, "argument 3 of `"+name+"`")
			}
			return true
		})
	}
}

const dijkstraStepFix = "next gives `pair(state, cost)` for each step; when every step costs 1, use `bfs` or " +
	"`shortest`"

// ground reports whether t has no unknowns left.
func ground(t *Ty) bool {
	t = t.prune()
	if t.isVar() {
		return false
	}
	for _, a := range t.args {
		if !ground(a) {
			return false
		}
	}
	return true
}

// starts types the first argument of `bfs`, `shortest` or `dijkstra`: one state of type s, or a List or Set of
// them when it could not be one itself. While both readings fit, it waits; if they still do at the
// end, it is one state.
func (k *checker) starts(pos Pos, name string, arg, s *Ty) {
	k.pending = append(k.pending, func(final bool) bool {
		a := arg.prune()
		one := mayEqual(a, s)
		many := !a.isVar() && !a.rigid && (a.name == "List" || a.name == "Set") && mayEqual(a.args[0], s)
		if one && many && !final || a.isVar() && !final {
			return false
		}
		if many && !one {
			k.expect(pos, a.args[0], s, "a start of `"+name+"`")
		} else {
			k.expect(pos, arg, s, "argument 1 of `"+name+"`")
		}
		return true
	})
}

// mayEqual reports whether a and b could be made the same type: unknowns match anything.
func mayEqual(a, b *Ty) bool {
	a, b = a.prune(), b.prune()
	if a == b || a.isVar() || b.isVar() {
		return true
	}
	if a.rigid || b.rigid || a.name != b.name || len(a.args) != len(b.args) {
		return false
	}
	for i := range a.args {
		if !mayEqual(a.args[i], b.args[i]) {
			return false
		}
	}
	return true
}

func (k *checker) lambda(e *Lambda) *Ty {
	fn := &tfn{parent: k.fn, scopes: []map[string]*Ty{{}}, ret: newVar()}
	k.fn = fn
	var params []*Ty
	for _, p := range e.Params {
		t := newVar()
		if p.Type != nil {
			k.typeRefs(p.Type)
			t = k.c.tyOf(p.Type, k.tenv, &k.owner)
		}
		k.declare(p.Name, t)
		params = append(params, t)
	}
	k.expect(e.Body.P(), k.expr(e.Body), fn.ret, "the result of this `fn`")
	k.fn = fn.parent
	return fnTy(params, fn.ret)
}

func (k *checker) forExpr(e *For) {
	it := k.expr(e.Iter)
	elems := make([]*Ty, len(e.Pats))
	for i := range elems {
		elems[i] = newVar()
	}
	k.whenKnown(it, func(t *Ty) {
		var got []*Ty
		switch {
		case t.rigid:
		case t.name == "List" || t.name == "Set":
			got = []*Ty{tyInt, t.args[0]}
		case t.name == "Map":
			got = []*Ty{t.args[0], t.args[1]}
		case t.name == "Range":
			got = []*Ty{tyInt, tyInt}
		case t.name == "Grid":
			got = []*Ty{tyPos, t.args[0]}
		}
		if got == nil {
			k.err(e.Iter.P(), "E-TYPE-OPERAND", "", "`for` iterates over a List, Set, Map, Range or Grid, got %s", t)
			return
		}
		if len(elems) == 1 {
			if t.name == "Map" || t.name == "Grid" {
				unify(elems[0], got[0]) // a Map iterates by key, a Grid by position
			} else {
				unify(elems[0], got[1])
			}
			return
		}
		unify(elems[0], got[0])
		unify(elems[1], got[1])
	})
	k.push()
	for i, p := range e.Pats {
		k.pattern(p, elems[i])
	}
	k.push()
	k.block(e.Body, false)
	k.pop()
	k.pop()
}
