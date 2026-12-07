package lang

import "strconv"

// Static types: what the compiler can prove about a value's kind before the program runs. Only facts
// that hold on every run count, so typed instructions can skip the runtime kind checks. The sources:
//   - literals, and the results of operators and builtins that always produce one kind;
//   - parameters, results and record or constructor fields annotated Int, Float, Bool or Text, because
//     those are checked at run time in every mode (calls, returns and construction);
//   - `let` bindings, and `var`s whose every assignment has the same static type;
//   - `for` counters over `a..b`, whose bounds are checked to be Int.
// Everything else is tAny and keeps its runtime checks. Generic element types (`List[Int]`) are not
// tracked yet, and nothing here rejects a program: it only chooses instructions.

type sType uint8

const (
	tAny sType = iota
	tInt
	tFloat
	tBool
	tText
)

var sTypeNames = [...]string{"?", "Int", "Float", "Bool", "Text"}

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

// builtinResult lists builtins whose every successful call returns one kind, whatever the arguments.
var builtinResult = map[string]sType{
	"length": tInt, "count": tInt, "to_int": tInt, "char_code": tInt, "isqrt": tInt, "gcd": tInt, "lcm": tInt,
	"sign": tInt, "floor": tInt, "ceil": tInt, "round": tInt, "trunc": tInt,
	"contains": tBool, "any": tBool, "all": tBool, "is_empty": tBool, "starts_with": tBool, "ends_with": tBool,
	"is_digit": tBool, "is_some": tBool, "is_none": tBool, "is_ok": tBool, "is_err": tBool,
	"str": tText, "show": tText, "join": tText, "upper": tText, "lower": tText, "trim": tText,
	"from_char_code": tText, "replace": tText,
	"sqrt": tFloat, "to_float": tFloat,
}

// arithType is the type of a + - * / % b: the operands must have the same kind, and only Int and
// Float support arithmetic, so one known side decides it.
func arithType(a, b sType) sType {
	for _, t := range []sType{a, b} {
		if t == tInt || t == tFloat {
			return t
		}
	}
	return tAny
}

// binaryType is the static type of `l op r` for every binary operator.
func binaryType(op string, l, r sType) sType {
	switch op {
	case "+", "-", "*", "/", "%":
		return arithType(l, r)
	case "++":
		if l == tText || r == tText {
			return tText
		}
	case "==", "!=", "<", "<=", ">", ">=":
		return tBool
	case "and", "or":
		// The left operand is checked to be a Bool; the right one is the result as it is.
		if r == tBool {
			return tBool
		}
	}
	return tAny
}

// typeOf is the static type of e in the current scope. It resolves names exactly as codegen does.
func (fs *funcState) typeOf(e Expr) sType {
	switch e := e.(type) {
	case *IntLit:
		return tInt
	case *FloatLit:
		return tFloat
	case *TextLit:
		return tText
	case *BoolLit:
		return tBool
	case *Ident:
		if l := fs.lookupLocal(e.Name); l != nil {
			return l.typ
		}
	case *Unary:
		if e.Op == "not" {
			return tBool
		}
		if t := fs.typeOf(e.X); t == tInt || t == tFloat {
			return t
		}
	case *Binary:
		return binaryType(e.Op, fs.typeOf(e.L), fs.typeOf(e.R))
	case *Call:
		return fs.callType(e)
	case *Field:
		return fs.c.fieldTypes[e.Name]
	case *If:
		if e.Else == nil {
			return tAny
		}
		t := fs.blockType(e.Else)
		for _, b := range e.Thens {
			if fs.blockType(b) != t {
				return tAny
			}
		}
		return t
	case *BlockExpr:
		return fs.blockType(e.B)
	}
	return tAny
}

// blockType is the static type of a block that is a single expression. A longer block may declare
// names that typeOf, working in the enclosing scope, would resolve wrongly.
func (fs *funcState) blockType(b *Block) sType {
	if len(b.Stmts) == 1 {
		if es, ok := b.Stmts[0].(*ExprStmt); ok {
			return fs.typeOf(es.X)
		}
	}
	return tAny
}

// callType mirrors call's name resolution.
func (fs *funcState) callType(e *Call) sType {
	id, ok := e.Fn.(*Ident)
	if !ok {
		return tAny
	}
	name := id.Name
	if !e.Method {
		if fs.lookupLocal(name) != nil {
			return tAny
		}
		if _, ok := fs.capIdx[name]; ok || fs.isCapturable(name) {
			return tAny
		}
	}
	if _, ok := fs.c.prog.Defs[name]; ok {
		d := fs.c.defs[name]
		if len(e.Args) != len(d.Params) {
			return tAny
		}
		return scalarType(d.Ret, d.TParams)
	}
	if fs.c.prog.Ctors[name] != nil {
		return tAny
	}
	if _, ok := builtinIndex[name]; ok {
		return builtinResult[name]
	}
	return tAny
}

// registerFieldTypes records, for each field name, the scalar type every constructor with a field of
// that name declares for it. `x.name` then has that type: any value that has the field was checked
// when it was built. The built-in Option, Result and Pair fields are generic, so they stay tAny.
func (c *compiler) registerFieldTypes() {
	c.fieldTypes = map[string]sType{}
	poisoned := map[string]bool{"value": true, "error": true, "first": true, "second": true}
	note := func(name string, t sType) {
		if name == "" || poisoned[name] {
			return
		}
		if old, seen := c.fieldTypes[name]; seen && old != t || t == tAny {
			poisoned[name] = true
			delete(c.fieldTypes, name)
			return
		}
		c.fieldTypes[name] = t
	}
	for _, td := range c.mod.Types {
		var fields []Param
		if td.IsUnion {
			for _, cd := range td.Ctors {
				if ci := c.prog.Ctors[cd.Name]; ci != nil && ci.Type == td.Name {
					fields = append(fields, cd.Fields...)
					ci.FieldTypes = fieldTypesOf(cd.Fields, td.TParams)
				}
			}
		} else if ci := c.prog.Types[td.Name]; ci != nil && ci.Type == td.Name {
			fields = td.Fields
			ci.FieldTypes = fieldTypesOf(td.Fields, td.TParams)
		}
		for _, f := range fields {
			note(f.Name, scalarType(f.Type, td.TParams))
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
