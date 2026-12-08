package lang

import (
	"strconv"
	"strings"
)

// Static types. check.go infers one for every expression before codegen; the compiler then reads them
// (typeOf) to choose typed instructions, which skip runtime kind checks. A type is a constructor with
// arguments (`Int`, `List[Text]`, `Fn(Int, Int) -> Bool`, `Point`), a variable that inference binds,
// or a rigid type parameter, which inside its own generic def equals only itself.

type Ty struct {
	name  string // constructor or type parameter name; "" for a variable
	args  []*Ty  // constructor arguments; for Fn, the parameters then the result
	ref   *Ty    // what a bound variable stands for
	rigid bool   // a type parameter of the def being checked
	num   bool   // a rigid type parameter declared `T: Num`
	lit   bool   // a variable for an Int literal in a def with a `T: Num` parameter: Int or such a T
}

var (
	tyInt   = &Ty{name: "Int"}
	tyFloat = &Ty{name: "Float"}
	tyBool  = &Ty{name: "Bool"}
	tyText  = &Ty{name: "Text"}
	tyUnit  = &Ty{name: "Unit"}
	tyRange = &Ty{name: "Range"}
	tyPos   = &Ty{name: "Pos"}
	tyFrac  = &Ty{name: "Frac"}
)

func con(name string, args ...*Ty) *Ty { return &Ty{name: name, args: args} }

func fnTy(params []*Ty, ret *Ty) *Ty {
	return &Ty{name: "Fn", args: append(append([]*Ty{}, params...), ret)}
}

func newVar() *Ty { return &Ty{} }

// prune follows bound variables to what they stand for. While codegen compiles one numeric
// instantiation of a generic def, that def's `T: Num` parameters are bound too (compiler.go).
func (t *Ty) prune() *Ty {
	for t.ref != nil {
		t = t.ref
	}
	return t
}

func (t *Ty) isVar() bool { return t.name == "" }

func (t *Ty) String() string {
	t = t.prune()
	switch {
	case t.isVar() && t.lit:
		return "Int"
	case t.isVar():
		return "_"
	case t.name == "Fn" && len(t.args) > 0:
		var ps []string
		for _, a := range t.args[:len(t.args)-1] {
			ps = append(ps, a.String())
		}
		return "Fn(" + strings.Join(ps, ", ") + ") -> " + t.args[len(t.args)-1].String()
	case len(t.args) == 0:
		return t.name
	}
	var as []string
	for _, a := range t.args {
		as = append(as, a.String())
	}
	return t.name + "[" + strings.Join(as, ", ") + "]"
}

func occurs(v, t *Ty) bool {
	t = t.prune()
	if t == v {
		return true
	}
	for _, a := range t.args {
		if occurs(v, a) {
			return true
		}
	}
	return false
}

// unify makes a and b the same type by binding variables, and reports whether it could. A failed
// unification may leave some variables bound.
func unify(a, b *Ty) bool {
	a, b = a.prune(), b.prune()
	switch {
	case a == b:
		return true
	case a.isVar():
		if occurs(a, b) {
			return false
		}
		if a.lit {
			if b.isVar() {
				b.lit = true
			} else if !b.num && (b.rigid || b.name != "Int") {
				return false
			}
		}
		a.ref = b
		return true
	case b.isVar():
		return unify(b, a)
	case a.rigid || b.rigid || a.name != b.name || len(a.args) != len(b.args):
		return false
	}
	for i := range a.args {
		if !unify(a.args[i], b.args[i]) {
			return false
		}
	}
	return true
}

// typeArity is the number of arguments a built-in type takes (Fn: any), or -1 for other names.
func typeArity(name string) int {
	switch name {
	case "Int", "Float", "Bool", "Text", "Unit", "Range", "Pos", "Frac":
		return 0
	case "List", "Set", "Option", "Grid":
		return 1
	case "Map", "Heap", "Result", "Pair":
		return 2
	}
	return -1
}

// tyOf converts an annotation to a type. env maps type parameters in scope to their types. With
// owner non-nil, unknown names and wrong argument counts are reported (once per annotation).
func (c *compiler) tyOf(te *TypeExpr, env map[string]*Ty, owner *string) *Ty {
	if te == nil {
		return newVar()
	}
	if t, ok := env[te.Name]; ok && len(te.Args) == 0 {
		return t
	}
	report := func(code, fix, format string, args ...any) {
		if owner != nil {
			c.errAt(te.Pos, *owner, code, fix, format, args...)
		}
	}
	var args []*Ty
	for _, a := range te.Args {
		args = append(args, c.tyOf(a, env, owner))
	}
	if te.Name == "Fn" {
		if len(args) == 0 {
			report("E-TYPE-ARGS", "write it as `Fn(Int) -> Int`", "`Fn` needs parameter and result types")
			return newVar()
		}
		return &Ty{name: "Fn", args: args}
	}
	arity := typeArity(te.Name)
	if td := c.tdecls[te.Name]; td != nil && arity < 0 {
		arity = len(td.TParams)
	}
	if arity < 0 {
		if len(te.Name) == 1 && isUpper(te.Name) {
			report("E-TYPE-UNKNOWN", "declare it: `def f["+te.Name+"](...)`", "type parameter `%s` is not declared",
				te.Name)
		} else {
			report("E-TYPE-UNKNOWN", "", "unknown type `%s`", te.Name)
		}
		return newVar()
	}
	if len(args) != arity {
		plural := "s"
		if arity == 1 {
			plural = ""
		}
		report("E-TYPE-ARGS", "", "`%s` takes %d type argument%s, got %d", te.Name, arity, plural, len(args))
		args = args[:min(len(args), arity)]
		for len(args) < arity {
			args = append(args, newVar())
		}
	}
	return con(te.Name, args...)
}

// registerTypeDecls records the declaration behind every type and constructor, including the built-in
// Option, Result and Pair, so check.go can instantiate them.
func (c *compiler) registerTypeDecls() {
	tp := func(n string) *TypeExpr { return &TypeExpr{Name: n} }
	builtin := []*TypeDecl{
		{Name: "Option", TParams: []string{"T"}, IsUnion: true, Ctors: []CtorDecl{
			{Name: "Some", Fields: []Param{{Name: "value", Type: tp("T")}}}, {Name: "None"}}},
		{Name: "Result", TParams: []string{"T", "E"}, IsUnion: true, Ctors: []CtorDecl{
			{Name: "Ok", Fields: []Param{{Name: "value", Type: tp("T")}}},
			{Name: "Err", Fields: []Param{{Name: "error", Type: tp("E")}}}}},
		{Name: "Pair", TParams: []string{"A", "B"}, Fields: []Param{{Name: "first", Type: tp("A")},
			{Name: "second", Type: tp("B")}}},
		{Name: "Pos", Fields: []Param{{Name: "r", Type: tp("Int")}, {Name: "c", Type: tp("Int")}}},
	}
	c.tdecls, c.ctorDecls = map[string]*TypeDecl{}, map[string][]Param{}
	for i, td := range append(builtin, c.mod.Types...) {
		// registerTypes rejects a user type named like a built-in one, and keeps the first of two.
		if i >= len(builtin) && (builtinTypeNames[td.Name] || c.tdecls[td.Name] != nil) {
			continue
		}
		c.tdecls[td.Name] = td
		if !td.IsUnion {
			c.ctorDecls[td.Name] = td.Fields
		}
		for _, cd := range td.Ctors {
			if ci := c.prog.Ctors[cd.Name]; ci != nil && ci.Type == td.Name {
				if _, dup := c.ctorDecls[cd.Name]; !dup {
					c.ctorDecls[cd.Name] = cd.Fields
				}
			}
		}
	}
	// Field annotations are checked once here; instantiation later converts them silently.
	for _, td := range c.mod.Types {
		if c.tdecls[td.Name] != td {
			continue
		}
		env := map[string]*Ty{}
		for _, p := range td.TParams {
			env[p] = &Ty{name: p, rigid: true}
		}
		fields := td.Fields
		for _, cd := range td.Ctors {
			fields = append(append([]Param{}, fields...), cd.Fields...)
		}
		owner := td.Name
		for _, f := range fields {
			c.tyOf(f.Type, env, &owner)
		}
	}
}

// ctorType instantiates a constructor: the type of the values it builds and of its fields.
func (c *compiler) ctorType(ci *CtorInfo) (*Ty, []*Ty) {
	td := c.tdecls[ci.Type]
	if td == nil {
		return newVar(), nil
	}
	env := map[string]*Ty{}
	var args []*Ty
	for _, p := range td.TParams {
		v := newVar()
		env[p] = v
		args = append(args, v)
	}
	var fields []*Ty
	for _, f := range c.ctorDecls[ci.Name] {
		fields = append(fields, c.tyOf(f.Type, env, nil))
	}
	return con(td.Name, args...), fields
}

// fieldOf is the type of field `name` of a value of type t (a record or union), or nil when no
// constructor of t has that field. Constructors of a union that share a field name must agree on it.
func (c *compiler) fieldOf(t *Ty, name string) (*Ty, bool) {
	td := c.tdecls[t.name]
	if td == nil || t.rigid {
		return nil, false
	}
	env := map[string]*Ty{}
	for i, p := range td.TParams {
		if i < len(t.args) {
			env[p] = t.args[i]
		}
	}
	var ft *Ty
	consistent := true
	fieldLists := [][]Param{td.Fields}
	for _, cd := range td.Ctors {
		fieldLists = append(fieldLists, cd.Fields)
	}
	for _, fs := range fieldLists {
		for _, f := range fs {
			if f.Name != name {
				continue
			}
			t := c.tyOf(f.Type, env, nil)
			if ft == nil {
				ft = t
			} else if !unify(ft, t) {
				consistent = false
			}
		}
	}
	return ft, consistent
}

// ---- scalar facts for typed instructions ----

type sType uint8

const (
	tAny sType = iota
	tInt
	tFloat
	tBool
	tText
)

var sTypeNames = [...]string{"?", "Int", "Float", "Bool", "Text"}

// scalarOf is the scalar kind a static type promises, if any.
func scalarOf(t *Ty) sType {
	if t == nil {
		return tAny
	}
	t = t.prune()
	if t.rigid {
		return tAny
	}
	switch t.name {
	case "Int":
		return tInt
	case "Float":
		return tFloat
	case "Bool":
		return tBool
	case "Text":
		return tText
	}
	return tAny
}

// typeOf is the scalar kind check.go proved for e (tAny when it proved none).
func (fs *funcState) typeOf(e Expr) sType { return scalarOf(fs.c.exprTy[e]) }

// tyAt is the full static type check.go inferred for e, or nil.
func (fs *funcState) tyAt(e Expr) *Ty {
	if t := fs.c.exprTy[e]; t != nil {
		return t.prune()
	}
	return nil
}

// isFracAt reports whether e has static type Frac (`sum` and `product` then start from frac(0), frac(1)).
func (fs *funcState) isFracAt(e Expr) bool {
	t := fs.tyAt(e)
	return t != nil && t.name == "Frac" && !t.rigid
}

// scalarType is the static type an annotation guarantees, if it names a checked scalar.
func scalarType(t *TypeExpr, tparams []string) sType {
	if t == nil || len(t.Args) > 0 {
		return tAny
	}
	for _, tp := range tparams {
		if tp == t.Name {
			return tAny
		}
	}
	switch t.Name {
	case "Int":
		return tInt
	case "Float":
		return tFloat
	case "Bool":
		return tBool
	case "Text":
		return tText
	}
	return tAny
}

// is reports whether v has the kind t promises (tAny promises nothing).
func (v Value) is(t sType) bool {
	switch t {
	case tInt:
		return v.IsInt()
	case tFloat:
		return v.IsFloat()
	case tBool:
		return v.IsBool()
	case tText:
		return v.K() == KText
	}
	return true
}

// registerFieldTypes records each constructor's scalar field annotations, which the VM checks whenever
// a value is built (defence in depth: the static checker already proves them).
func (c *compiler) registerFieldTypes() {
	for _, td := range c.mod.Types {
		if td.IsUnion {
			for _, cd := range td.Ctors {
				if ci := c.prog.Ctors[cd.Name]; ci != nil && ci.Type == td.Name {
					ci.FieldTypes = fieldTypesOf(cd.Fields, td.TParams)
				}
			}
		} else if ci := c.prog.Types[td.Name]; ci != nil && ci.Type == td.Name {
			ci.FieldTypes = fieldTypesOf(td.Fields, td.TParams)
		}
	}
}

func fieldTypesOf(fields []Param, tparams []string) []sType {
	var ts []sType
	any := false
	for _, f := range fields {
		t := scalarType(f.Type, tparams)
		ts = append(ts, t)
		any = any || t != tAny
	}
	if !any {
		return nil
	}
	return ts
}

// checkFields aborts unless each field of a value being built by ci has its declared scalar kind.
func checkFields(ci *CtorInfo, fields []Value) {
	for i, t := range ci.FieldTypes {
		if !fields[i].is(t) {
			name := ci.Fields[i]
			if name == "" {
				name = strconv.Itoa(i + 1)
			}
			panic(rtErr("E-RT-TYPE", "field `%s` of %s should be %s, got %s", name, ci.Name, sTypeNames[t],
				Show(fields[i])))
		}
	}
}

// sameType reports whether a and b are the same type once solved; unknowns are equal only to themselves.
func sameType(a, b *Ty) bool {
	a, b = a.prune(), b.prune()
	if a == b {
		return true
	}
	if a.isVar() || b.isVar() || a.rigid || b.rigid || a.name != b.name || len(a.args) != len(b.args) {
		return false
	}
	for i := range a.args {
		if !sameType(a.args[i], b.args[i]) {
			return false
		}
	}
	return true
}
