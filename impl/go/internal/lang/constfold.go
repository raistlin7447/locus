package lang

// A List, record or constructor literal whose parts are all literals is built once, when its def is
// compiled, and every evaluation loads that one value (DESIGN.md, "Constant literals are built once").
// Value semantics make sharing it safe: the List is frozen, so a change copies it first. Option and
// Result constructors are left to OpData, and an empty List is not folded, so `var xs = []` still
// starts a List of its own.

// constValue returns the value literal e always evaluates to, when e is one.
func (fs *funcState) constValue(e Expr) (Value, bool) {
	switch e := e.(type) {
	case *IntLit:
		if t := fs.tyAt(e); t != nil && t.name == "Float" {
			return Float(float64(e.V)), true
		} else if t != nil && t.name == "Frac" {
			return newFrac(e.V, 1), true
		}
		return Int(e.V), true
	case *FloatLit:
		return Float(e.V), true
	case *TextLit:
		return Text(e.V), true
	case *BoolLit:
		return Bool(e.V), true
	case *ListLit:
		if len(e.Elems) == 0 {
			return Value{}, false
		}
		items := make([]Value, len(e.Elems))
		for i, x := range e.Elems {
			v, ok := fs.constValue(x)
			if !ok {
				return Value{}, false
			}
			items[i] = share(v)
		}
		return share(NewList(items)), true
	case *Call:
		id, ok := e.Fn.(*Ident)
		if !ok || e.Method || fs.lookupLocal(id.Name) != nil {
			return Value{}, false
		}
		if _, isDef := fs.c.prog.Defs[id.Name]; isDef {
			return Value{}, false
		}
		ci := fs.c.prog.Ctors[id.Name]
		if ci == nil || len(e.Args) != len(ci.Fields) {
			return Value{}, false
		}
		return fs.constData(ci, e.Args)
	case *RecordLit:
		ci := fs.c.prog.Types[e.Type]
		if ci == nil || len(e.Fields) != len(ci.Fields) {
			return Value{}, false
		}
		args := make([]Expr, len(ci.Fields))
		for _, f := range e.Fields {
			for i, n := range ci.Fields {
				if n == f.Name && args[i] == nil {
					args[i] = f.X
				}
			}
		}
		for _, a := range args {
			if a == nil {
				return Value{}, false
			}
		}
		return fs.constData(ci, args)
	}
	return Value{}, false
}

// constData is constructor ci of the literal args, as OpData builds it.
func (fs *funcState) constData(ci *CtorInfo, args []Expr) (Value, bool) {
	if ci.Type == "Option" || ci.Type == "Result" || len(args) == 0 {
		return Value{}, false
	}
	fields := make([]Value, len(args))
	for i, a := range args {
		v, ok := fs.constValue(a)
		if !ok {
			return Value{}, false
		}
		if i < len(ci.FieldTypes) && !v.is(ci.FieldTypes[i]) {
			return Value{}, false
		}
		fields[i] = v
	}
	return makeData(ci, fields), true
}

// constLit emits e as a constant when it is one of the literals constValue folds.
func (fs *funcState) constLit(e Expr) bool {
	switch e.(type) {
	case *ListLit, *Call, *RecordLit:
	default:
		return false
	}
	v, ok := fs.constValue(e)
	if !ok {
		return false
	}
	fs.emit(e.P(), OpConst, fs.constIdx(v))
	return true
}
