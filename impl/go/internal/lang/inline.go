package lang

// Higher-order builtins called with a lambda written in place (`xs.map(fn(x) => x * 2)`,
// `xs.filter(_ > 0)`) compile to a loop in the caller: no closure is built, and the body runs in the
// caller's frame instead of a call back into the VM per element. The result is the same as the
// builtin's. Only lambdas whose bodies cannot tell the difference are inlined: no assignment,
// mutating builtin, `return`, `?`, `break`, `continue`, loop or statement block (each of those either
// means something different inside a loop of the caller or needs the lambda's own error checks).

// stage is one `map` or `filter` of a pipeline compiled as a single loop.
type stage struct {
	name string
	lam  *Lambda
}

// inlineLambda returns call e's lambda argument when e calls builtin name (one of the inlined ones)
// with a one-parameter lambda written in place whose body can run in the caller's frame.
func (fs *funcState) inlineLambda(e Expr) (string, *Lambda, bool) {
	c, ok := e.(*Call)
	if !ok || len(c.Args) != 2 {
		return "", nil, false
	}
	id, ok := c.Fn.(*Ident)
	if !ok {
		return "", nil, false
	}
	switch id.Name {
	case "map", "filter", "any", "all", "count", "find":
	default:
		return "", nil, false
	}
	if !fs.callsBuiltin(c, id.Name, 2) {
		return "", nil, false
	}
	lam, ok := c.Args[1].(*Lambda)
	if !ok || len(lam.Params) != 1 || !inlineable(lam.Body) {
		return "", nil, false
	}
	return id.Name, lam, true
}

// inlineHO compiles call e to builtin name inline and reports whether it did. A chain of inlined
// `map` and `filter` calls under it (`xs.map(f).filter(g).count(h)`) joins the same loop, so no
// intermediate list is built.
func (fs *funcState) inlineHO(e *Call, name string) bool {
	sink, lam, ok := fs.inlineLambda(e)
	if !ok {
		return false
	}
	stages := []stage{{sink, lam}}
	src := e.Args[0]
	// Fusing runs the stages element by element instead of one after another. That is invisible when
	// their bodies have no effects and every element reaches the sink, so `any`, `all` and `find`, which
	// stop early, take no stages (an unfused `map` would have hit a failure in a later element).
	if fs.pure(lam.Body) && sink != "any" && sink != "all" && sink != "find" {
		for {
			n, l, ok := fs.inlineLambda(src)
			if !ok || (n != "map" && n != "filter") || !fs.pure(l.Body) {
				break
			}
			stages = append(stages, stage{n, l})
			src = src.(*Call).Args[0]
		}
	}
	for i, j := 0, len(stages)-1; i < j; i, j = i+1, j-1 {
		stages[i], stages[j] = stages[j], stages[i]
	}
	collect := sink == "map" || sink == "filter"
	if collect {
		sink = "list"
	} else {
		stages = stages[:len(stages)-1] // the sink's lambda is its predicate
	}
	pos := e.Pos
	fs.push()
	// A List is walked by index, with no iterator object, and its length sizes the result.
	isList := false
	if t := fs.tyAt(src); t != nil && t.name == "List" && !t.rigid {
		isList = true
	}
	fs.expr(src)
	srcSlot, n, i, it := -1, -1, -1, -1
	if isList {
		srcSlot, i = fs.newSlot(), fs.newSlot()
		fs.emit(pos, OpStore, srcSlot)
		if collect {
			n = fs.newSlot()
			fs.emit(pos, OpLoadB, srcSlot)
			fs.emit(pos, OpCallBuiltin, builtinIndex["length"], 1)
			fs.emit(pos, OpStore, n)
		}
		fs.emit(pos, OpConst, fs.constIdx(Int(0)))
		fs.emit(pos, OpStore, i)
	} else {
		it = fs.newSlot()
		fs.emit(pos, OpIterInit, it)
	}
	acc := -1
	switch sink {
	case "list":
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
	// Each stage's parameter is its own local; the element enters as the first stage's (or the sink's).
	firstLam := lam
	if len(stages) > 0 {
		firstLam = stages[0].lam
	}
	x := fs.declare(firstLam.Params[0].Pos, firstLam.Params[0].Name, false)
	var top, exit int
	if isList {
		exit = fs.emit(pos, OpJmp, 0) // to the first LIST_NEXT
		top = fs.here()
	} else {
		top = fs.here()
		exit = fs.emit(pos, OpIterNext, it, 1, 0)
		fs.emit(pos, OpStore, x)
	}
	var next []int // jumps to the loop step: an element a filter dropped
	cur := x       // slot holding the current element
	for k, st := range stages {
		switch st.name {
		case "map":
			fs.expr(st.lam.Body)
		case "filter":
			next = append(next, fs.jumpIf(st.lam.Body, false)...)
			fs.emit(pos, OpLoad, cur)
		}
		fs.pop()
		fs.push()
		// The value on the stack becomes the next stage's parameter (or the sink's).
		var to *Lambda
		if k+1 < len(stages) {
			to = stages[k+1].lam
		} else if !collect {
			to = lam
		}
		if to == nil {
			break
		}
		cur = fs.declare(to.Params[0].Pos, to.Params[0].Name, false)
		fs.emit(pos, OpStore, cur)
	}
	var found []int // jumps out of the loop with the answer on the stack
	switch sink {
	case "list":
		if len(stages) == 0 {
			fs.emit(pos, OpLoad, cur)
		}
		fs.emit(pos, OpAppend, acc)
	case "count":
		next = append(next, fs.jumpIf(lam.Body, false)...)
		fs.emit(pos, OpIncr, acc)
	case "any", "find":
		skip := fs.jumpIf(lam.Body, false)
		if sink == "any" {
			fs.emit(pos, OpTrue)
		} else {
			fs.emit(pos, OpLoad, cur)
			fs.emit(pos, OpData, someID, 1)
		}
		found = append(found, fs.emit(pos, OpJmp, 0))
		next = append(next, skip...)
	case "all":
		skip := fs.jumpIf(lam.Body, true)
		fs.emit(pos, OpFalse)
		found = append(found, fs.emit(pos, OpJmp, 0))
		next = append(next, skip...)
	}
	for _, j := range next {
		fs.patch(j)
	}
	if isList {
		fs.patch(exit)
		fs.emit(pos, OpListNext, srcSlot, i, top, x)
	} else {
		fs.emit(pos, OpJmp, top)
		fs.patch(exit)
	}
	switch sink {
	case "list", "count":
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

// pure reports whether an inlineable body calls nothing with an effect (`trace` included) and builds
// no lambda, so running it earlier or later than written cannot be observed.
func (fs *funcState) pure(e Expr) bool {
	ok := true
	var walk func(e Expr)
	walk = func(e Expr) {
		switch e := e.(type) {
		case *ListLit:
			for _, x := range e.Elems {
				walk(x)
			}
		case *RecordLit:
			for _, f := range e.Fields {
				walk(f.X)
			}
		case *With:
			walk(e.X)
			for _, f := range e.Fields {
				walk(f.X)
			}
		case *Call:
			if id, isId := e.Fn.(*Ident); isId {
				if d, isDef := fs.c.defs[id.Name]; isDef && len(d.Effects) > 0 {
					ok = false
				}
				if bi, isB := builtinIndex[id.Name]; isB && (builtinList[bi].Effect != "" || id.Name == "trace") {
					ok = false
				}
			} else {
				walk(e.Fn)
			}
			for _, a := range e.Args {
				walk(a)
			}
		case *Field:
			walk(e.X)
		case *Index:
			walk(e.X)
			walk(e.Idx)
		case *Unary:
			walk(e.X)
		case *Binary:
			walk(e.L)
			walk(e.R)
		case *Range:
			walk(e.Lo)
			walk(e.Hi)
		case *If:
			for i, c := range e.Conds {
				walk(c)
				walk(e.Thens[i].Stmts[0].(*ExprStmt).X)
			}
			if e.Else != nil {
				walk(e.Else.Stmts[0].(*ExprStmt).X)
			}
		case *Match:
			walk(e.Scrut)
			for _, a := range e.Arms {
				if a.Guard != nil {
					walk(a.Guard)
				}
				walk(a.Body)
			}
		case *Lambda:
			ok = false
		}
	}
	walk(e)
	return ok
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
