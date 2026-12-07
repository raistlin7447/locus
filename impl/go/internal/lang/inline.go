package lang

// Higher-order builtins called with a lambda written in place (`xs.map(fn(x) => x * 2)`,
// `xs.filter(_ > 0)`) compile to a loop in the caller: no closure is built, and the body runs in the
// caller's frame instead of a call back into the VM per element. The result is the same as the
// builtin's. Only lambdas whose bodies cannot tell the difference are inlined: no assignment,
// mutating builtin, `return`, `?`, `break`, `continue`, loop or statement block (each of those either
// means something different inside a loop of the caller or needs the lambda's own error checks).

// inlineHO compiles call e to builtin name inline and reports whether it did.
func (fs *funcState) inlineHO(e *Call, name string) bool {
	switch name {
	case "map", "filter", "any", "all", "count", "find":
	default:
		return false
	}
	if len(e.Args) != 2 {
		return false
	}
	lam, ok := e.Args[1].(*Lambda)
	if !ok || len(lam.Params) != 1 || !inlineable(lam.Body) {
		return false
	}
	pos := e.Pos
	fs.push()
	// A List is walked by index, with no iterator object, and its length sizes the result.
	isList := false
	if t := fs.tyAt(e.Args[0]); t != nil && t.name == "List" && !t.rigid {
		isList = true
	}
	fs.expr(e.Args[0])
	src, n, i, it := -1, -1, -1, -1
	if isList {
		src, n, i = fs.newSlot(), fs.newSlot(), fs.newSlot()
		fs.emit(pos, OpStore, src)
		fs.emit(pos, OpLoadB, src)
		fs.emit(pos, OpCallBuiltin, builtinIndex["length"], 1)
		fs.emit(pos, OpStore, n)
		fs.emit(pos, OpConst, fs.constIdx(Int(0)))
		fs.emit(pos, OpStore, i)
	} else {
		it = fs.newSlot()
		fs.emit(pos, OpIterInit, it)
	}
	acc := -1
	switch name {
	case "map", "filter":
		acc = fs.newSlot()
		if isList {
			fs.emit(pos, OpListCap, n)
		} else {
			fs.emit(pos, OpList, 0)
		}
		fs.emit(pos, OpStore, acc)
	case "count":
		acc = fs.newSlot()
		fs.emit(pos, OpConst, fs.constIdx(Int(0)))
		fs.emit(pos, OpStore, acc)
	}
	x := fs.declare(lam.Params[0].Pos, lam.Params[0].Name, false)
	top := fs.here()
	var exit int
	if isList {
		exit = fs.emit(pos, OpForRange, i, n, 0)
		fs.emit(pos, OpIndexLL, src, i)
	} else {
		exit = fs.emit(pos, OpIterNext, it, 1, 0)
	}
	fs.emit(pos, OpStore, x)
	var found []int // jumps out of the loop with the answer on the stack
	switch name {
	case "map":
		fs.expr(lam.Body)
		fs.emit(pos, OpAppend, acc)
	case "filter":
		skip := fs.jumpIf(lam.Body, false)
		fs.emit(pos, OpLoad, x)
		fs.emit(pos, OpAppend, acc)
		for _, j := range skip {
			fs.patch(j)
		}
	case "count":
		skip := fs.jumpIf(lam.Body, false)
		fs.emit(pos, OpIncr, acc)
		for _, j := range skip {
			fs.patch(j)
		}
	case "any", "find":
		skip := fs.jumpIf(lam.Body, false)
		if name == "any" {
			fs.emit(pos, OpTrue)
		} else {
			fs.emit(pos, OpLoad, x)
			fs.emit(pos, OpData, someID, 1)
		}
		found = append(found, fs.emit(pos, OpJmp, 0))
		for _, j := range skip {
			fs.patch(j)
		}
	case "all":
		skip := fs.jumpIf(lam.Body, true)
		fs.emit(pos, OpFalse)
		found = append(found, fs.emit(pos, OpJmp, 0))
		for _, j := range skip {
			fs.patch(j)
		}
	}
	if isList {
		fs.emit(pos, OpIncr, i)
	}
	fs.emit(pos, OpJmp, top)
	fs.patch(exit)
	switch name {
	case "map", "filter", "count":
		fs.emit(pos, OpLoadMove, acc)
	case "any":
		fs.emit(pos, OpFalse)
	case "all":
		fs.emit(pos, OpTrue)
	case "find":
		fs.emit(pos, OpConst, fs.constIdx(fs.c.nullaryValue(fs.c.prog.Ctors["None"])))
	}
	for _, j := range found {
		fs.patch(j)
	}
	fs.pop()
	return true
}

// inlineable reports whether a lambda body means the same when compiled into the caller's frame.
func inlineable(e Expr) bool {
	switch e := e.(type) {
	case *IntLit, *FloatLit, *TextLit, *BoolLit, *Ident:
		return true
	case *ListLit:
		return allInlineable(e.Elems...)
	case *RecordLit:
		for _, f := range e.Fields {
			if !inlineable(f.X) {
				return false
			}
		}
		return true
	case *With:
		for _, f := range e.Fields {
			if !inlineable(f.X) {
				return false
			}
		}
		return inlineable(e.X)
	case *Call:
		if id, ok := e.Fn.(*Ident); ok {
			if bi, ok := builtinIndex[id.Name]; ok && builtinList[bi].Mutates {
				return false
			}
		} else if !inlineable(e.Fn) {
			return false
		}
		return allInlineable(e.Args...)
	case *Field:
		return inlineable(e.X)
	case *Index:
		return inlineable(e.X) && inlineable(e.Idx)
	case *Unary:
		return inlineable(e.X)
	case *Binary:
		return inlineable(e.L) && inlineable(e.R)
	case *Range:
		return inlineable(e.Lo) && inlineable(e.Hi)
	case *If:
		for i, c := range e.Conds {
			if !inlineable(c) || !blockInlineable(e.Thens[i]) {
				return false
			}
		}
		return e.Else == nil || blockInlineable(e.Else)
	case *Match:
		if !inlineable(e.Scrut) {
			return false
		}
		for _, a := range e.Arms {
			if (a.Guard != nil && !inlineable(a.Guard)) || !inlineable(a.Body) {
				return false
			}
		}
		return true
	case *Lambda:
		// A nested lambda is compiled as its own function either way; it only captures from here.
		return true
	}
	return false
}

func allInlineable(es ...Expr) bool {
	for _, e := range es {
		if !inlineable(e) {
			return false
		}
	}
	return true
}

// blockInlineable accepts the one-expression blocks of an `if` written on one line.
func blockInlineable(b *Block) bool {
	if len(b.Stmts) != 1 {
		return false
	}
	s, ok := b.Stmts[0].(*ExprStmt)
	return ok && inlineable(s.X)
}
