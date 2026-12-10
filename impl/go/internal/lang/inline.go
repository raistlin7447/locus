package lang

// Higher-order builtins called with a lambda written in place (`xs.map(fn(x) => x * 2)`,
// `xs.filter(_ > 0)`) compile to a loop in the caller: no closure is built, and the body runs in the
// caller's frame instead of a call back into the VM per element. The result is the same as the
// builtin's. Only lambdas whose bodies cannot tell the difference are inlined: no assignment,
// mutating builtin, `return`, `?`, `break`, `continue`, loop, or statement block other than `let`s and
// then an expression (each of those either means something different inside a loop of the caller or
// needs the lambda's own error checks).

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
	if t := fs.tyAt(c.Args[0]); t != nil && t.name == "Grid" { // `count(g, f)` passes cells, not positions
		return "", nil, false
	}
	lam, ok := c.Args[1].(*Lambda)
	if !ok || len(lam.Params) != 1 || !inlineable(lam.Body) {
		return "", nil, false
	}
	return id.Name, lam, true
}

// inlineFold returns call e's lambda argument and initial value when e calls `fold` or `scan` with a
// two-parameter lambda written in place whose body can run in the caller's frame.
func (fs *funcState) inlineFold(e Expr) (string, *Lambda, Expr, bool) {
	c, ok := e.(*Call)
	if !ok || len(c.Args) != 3 {
		return "", nil, nil, false
	}
	id, ok := c.Fn.(*Ident)
	if !ok || (id.Name != "fold" && id.Name != "scan") || !fs.callsBuiltin(c, id.Name, 3) {
		return "", nil, nil, false
	}
	lam, ok := c.Args[2].(*Lambda)
	if !ok || len(lam.Params) != 2 || !inlineable(lam.Body) {
		return "", nil, nil, false
	}
	return id.Name, lam, c.Args[1], true
}

// inlineHO compiles call e to builtin name inline and reports whether it did. A chain of inlined
// `map` and `filter` calls under it (`xs.map(f).filter(g).count(h)`) joins the same loop, so no
// intermediate list is built.
func (fs *funcState) inlineHO(e *Call, name string) bool {
	sink, lam, ok := fs.inlineLambda(e)
	var init Expr // fold and scan: the initial value; lam's first parameter is the accumulator
	if !ok {
		sink, lam, init, ok = fs.inlineFold(e)
	}
	// elem is a lambda's element parameter: the second of fold's and scan's.
	elem := func(l *Lambda) Param {
		if init != nil && l == lam {
			return l.Params[1]
		}
		return l.Params[0]
	}
	var stages []stage
	if ok {
		stages = []stage{{sink, lam}}
	} else if sink, ok = fs.reduceSink(e, name); !ok {
		return false
	}
	src := e.Args[0]
	// Fusing runs the stages element by element instead of one after another. That is invisible when
	// their bodies have no effects and every element reaches the sink, so `any`, `all` and `find`, which
	// stop early, take no stages (an unfused `map` would have hit a failure in a later element).
	// `sum`, `product`, `min` and `max` have no lambda of their own: they are only inlined over stages.
	if (lam == nil || fs.pure(lam.Body)) && sink != "any" && sink != "all" && sink != "find" {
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
	} else if lam != nil {
		stages = stages[:len(stages)-1] // the sink's lambda is its predicate
	}
	pos := e.Pos
	fs.push()
	// The first lambda's parameter. For `enumerate(xs)` it is a Pair that is only built when the
	// body uses it whole: `.first` and `.second` read the loop's counter and element.
	firstLam := lam
	if len(stages) > 0 {
		firstLam = stages[0].lam
	}
	enum := false
	if inner, ok := fs.enumerateArg(src); ok && !hasLambda(firstLam.Body) {
		enum, src = true, inner
	}
	// A List is walked by index and `chars(t)` by byte offset, with no iterator object or list of
	// characters; the length sizes the result.
	mode := "iter"
	if t, ok := fs.charsArg(src); ok {
		mode, src = "chars", t
	} else if t := fs.tyAt(src); t != nil && t.name == "List" && !t.rigid {
		mode = "list"
	}
	if enum && mode == "iter" {
		panic("inlineHO: enumerate of a source that is not walked by index")
	}
	isList := mode != "iter"
	fs.expr(src)
	srcSlot, n, i, it, count := -1, -1, -1, -1, -1
	if isList {
		srcSlot, i = fs.newSlot(), fs.newSlot()
		count = i // LIST_NEXT leaves the next index in i
		if mode == "chars" {
			count = fs.newSlot() // CHARS_NEXT keeps the byte offset in i and the count in i+1
		}
		fs.emit(pos, OpStore, srcSlot)
		if collect || sink == "scan" {
			n = fs.newSlot()
			fs.emit(pos, OpLoadB, srcSlot)
			fs.emit(pos, OpCallBuiltin, builtinIndex["length"], 1)
			if sink == "scan" { // the initial state, then one per element
				fs.emit(pos, OpConst, fs.constIdx(Int(1)))
				fs.emit(pos, OpAdd)
			}
			fs.emit(pos, OpStore, n)
		}
		fs.emit(pos, OpConst, fs.constIdx(Int(0)))
		fs.emit(pos, OpStore, i)
		if count != i {
			fs.emit(pos, OpConst, fs.constIdx(Int(0)))
			fs.emit(pos, OpStore, count)
		}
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
	case "count", "sum", "product":
		acc = fs.newSlot()
		start := Int(0)
		switch {
		case fs.isFracAt(e):
			start = mkFrac(0, 1)
			if sink == "product" {
				start = mkFrac(1, 1)
			}
		case sink == "product":
			start = Int(1)
		case sink == "sum" && fs.typeOf(e) == tFloat:
			start = Float(0)
		}
		fs.emit(pos, OpConst, fs.constIdx(start))
		fs.emit(pos, OpStore, acc)
	}
	states := -1 // scan: the List of states
	if init != nil {
		// The initial value is evaluated after the source, as the builtin's arguments are.
		acc = fs.newSlot()
		fs.expr(init)
		fs.emit(pos, OpStore, acc)
		if sink == "scan" {
			states = fs.newSlot()
			if isList {
				fs.emit(pos, OpListCap, n)
			} else {
				fs.emit(pos, OpList, 0)
			}
			fs.emit(pos, OpStore, states)
		}
	}
	have := -1 // min and max: whether acc holds an element yet
	if sink == "min" || sink == "max" {
		acc, have = fs.newSlot(), fs.newSlot()
		fs.emit(pos, OpFalse)
		fs.emit(pos, OpStore, have)
	}
	// Each stage's parameter is its own local; the element enters as the first stage's (or the sink's).
	x := fs.declare(elem(firstLam).Pos, elem(firstLam).Name, false)
	if enum {
		fs.lookupLocal(elem(firstLam).Name).enumOf = count
	}
	loadCur := func(cur int) {
		if cur == x && enum {
			fs.loadEnumPair(pos, count, x)
		} else {
			fs.emit(pos, OpLoad, cur)
		}
	}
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
			loadCur(cur)
		}
		fs.pop()
		fs.push()
		// The value on the stack becomes the next stage's parameter (or the sink's).
		var to *Lambda
		if k+1 < len(stages) {
			to = stages[k+1].lam
		} else if !collect {
			to = lam // nil for a reduction, which takes the value from the stack
		}
		if to == nil {
			break
		}
		cur = fs.declare(elem(to).Pos, elem(to).Name, false)
		fs.emit(pos, OpStore, cur)
	}
	var found []int // jumps out of the loop with the answer on the stack
	switch sink {
	case "list":
		if len(stages) == 0 {
			loadCur(cur)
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
			loadCur(cur)
			fs.emit(pos, OpData, someID, 1)
		}
		found = append(found, fs.emit(pos, OpJmp, 0))
		next = append(next, skip...)
	case "all":
		skip := fs.jumpIf(lam.Body, true)
		fs.emit(pos, OpFalse)
		found = append(found, fs.emit(pos, OpJmp, 0))
		next = append(next, skip...)
	case "fold", "scan":
		// scan keeps each state before the step, and the last one after the loop.
		if sink == "scan" {
			fs.emit(pos, OpLoad, acc)
			fs.emit(pos, OpAppend, states)
		}
		// The accumulator's name, unless the element's is the same (the later parameter wins).
		if a := lam.Params[0]; a.Name != lam.Params[1].Name {
			fs.c.checkSnake(a.Pos, fs.owner, "variable", a.Name)
			fs.scopes[len(fs.scopes)-1][a.Name] = &local{slot: acc, enumOf: -1}
		}
		fs.expr(lam.Body)
		fs.emit(pos, OpStore, acc)
	case "sum", "product":
		// acc + x: Int + and * commute, overflow included, and so does Float + (the builtin adds in order).
		fs.emit(pos, OpLoad, acc)
		if sink == "sum" {
			fs.emit(pos, OpAdd)
		} else {
			fs.emit(pos, OpMul)
		}
		fs.emit(pos, OpStore, acc)
	case "min", "max":
		// The first element starts acc; later ones go through the builtin's two-argument form, which
		// keeps the earlier of equal elements, as the one-argument form does.
		x := fs.newSlot()
		fs.emit(pos, OpStore, x)
		fs.emit(pos, OpLoad, have)
		first := fs.emit(pos, OpJmpF, 0)
		if fs.typeOf(e) == tInt {
			// Ints compare in one instruction: acc stays unless x is strictly better.
			fs.emit(pos, OpLoad, x)
			fs.emit(pos, OpLoad, acc)
			op := OpJmpFGtI
			if sink == "min" {
				op = OpJmpFLtI
			}
			next = append(next, fs.emit(pos, op, 0))
			fs.emit(pos, OpLoad, x)
			fs.emit(pos, OpStore, acc)
		} else {
			fs.emit(pos, OpLoad, acc)
			fs.emit(pos, OpLoad, x)
			fs.emit(pos, OpCallBuiltin, builtinIndex[sink], 2)
			fs.emit(pos, OpStore, acc)
		}
		next = append(next, fs.emit(pos, OpJmp, 0))
		fs.patch(first)
		fs.emit(pos, OpLoad, x)
		fs.emit(pos, OpStore, acc)
		fs.emit(pos, OpTrue)
		fs.emit(pos, OpStore, have)
	}
	for _, j := range next {
		fs.patch(j)
	}
	if isList {
		fs.patch(exit)
		if mode == "chars" {
			fs.emit(pos, OpCharsNext, srcSlot, i, top, x)
		} else {
			fs.emit(pos, OpListNext, srcSlot, x, top, fs.here()+1)
		}
	} else {
		fs.emit(pos, OpJmp, top)
		fs.patch(exit)
	}
	switch sink {
	case "list", "count", "sum", "product", "fold":
		fs.emit(pos, OpLoadMove, acc)
	case "scan":
		fs.emit(pos, OpLoadMove, acc)
		fs.emit(pos, OpAppend, states)
		fs.emit(pos, OpLoadMove, states)
	case "min", "max":
		// No element: the builtin on an empty List fails as `min(xs)` would.
		fs.emit(pos, OpLoad, have)
		empty := fs.emit(pos, OpJmpF, 0)
		fs.emit(pos, OpLoadMove, acc)
		found = append(found, fs.emit(pos, OpJmp, 0))
		fs.patch(empty)
		fs.emit(pos, OpList, 0)
		fs.emit(pos, OpCallBuiltin, builtinIndex[sink], 1)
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

// reduceSink returns name when e is the builtin `sum`, `product`, `min` or `max` of one argument that
// is an inlined `map` or `filter` with a pure lambda, so the reduction joins that loop and no List is
// built: `xs.map(f).max()`.
func (fs *funcState) reduceSink(e *Call, name string) (string, bool) {
	switch name {
	case "sum", "product", "min", "max":
	default:
		return "", false
	}
	if !fs.callsBuiltin(e, name, 1) {
		return "", false
	}
	n, l, ok := fs.inlineLambda(e.Args[0])
	if !ok || (n != "map" && n != "filter") || !fs.pure(l.Body) {
		return "", false
	}
	return name, true
}

// enumerateArg returns xs when e is the builtin `enumerate(xs)` over a List or `chars(t)`, which a
// fused loop walks by index, and Pair is the built-in record.
func (fs *funcState) enumerateArg(e Expr) (Expr, bool) {
	c, ok := e.(*Call)
	if !ok || len(c.Args) != 1 || !fs.callsBuiltin(c, "enumerate", 1) {
		return nil, false
	}
	if pc := fs.c.prog.Ctors["Pair"]; pc == nil || pc.Type != "Pair" {
		return nil, false
	}
	xs := c.Args[0]
	if _, ok := fs.charsArg(xs); ok {
		return xs, true
	}
	if t := fs.tyAt(xs); t != nil && t.name == "List" && !t.rigid {
		return xs, true
	}
	return nil, false
}

// charsArg returns t when e is the builtin `chars(t)` on a Text.
func (fs *funcState) charsArg(e Expr) (Expr, bool) {
	c, ok := e.(*Call)
	if !ok || len(c.Args) != 1 || !fs.callsBuiltin(c, "chars", 1) || fs.typeOf(c.Args[0]) != tText {
		return nil, false
	}
	return c.Args[0], true
}

// loadEnumPair pushes the Pair(index, element) of an enumerate loop: count holds index + 1.
func (fs *funcState) loadEnumPair(pos Pos, count, elem int) {
	fs.emit(pos, OpAddLK, count, -1)
	fs.emit(pos, OpLoad, elem)
	fs.emit(pos, OpData, fs.c.prog.Ctors["Pair"].ID, 2)
}

// hasLambda reports whether an inlineable body contains a lambda, which could capture a local by its
// slot.
func hasLambda(e Expr) bool {
	switch e := e.(type) {
	case *Lambda:
		return true
	case *ListLit:
		return anyLambda(e.Elems...)
	case *RecordLit:
		for _, f := range e.Fields {
			if hasLambda(f.X) {
				return true
			}
		}
	case *With:
		for _, f := range e.Fields {
			if hasLambda(f.X) {
				return true
			}
		}
		return hasLambda(e.X)
	case *Call:
		return hasLambda(e.Fn) || anyLambda(e.Args...)
	case *Field:
		return hasLambda(e.X)
	case *Index:
		return hasLambda(e.X) || hasLambda(e.Idx)
	case *Unary:
		return hasLambda(e.X)
	case *Binary:
		return hasLambda(e.L) || hasLambda(e.R)
	case *Range:
		return hasLambda(e.Lo) || hasLambda(e.Hi)
	case *If:
		for i, c := range e.Conds {
			if hasLambda(c) || hasLambda(e.Thens[i].Stmts[0].(*ExprStmt).X) {
				return true
			}
		}
		return e.Else != nil && hasLambda(e.Else.Stmts[0].(*ExprStmt).X)
	case *Match:
		if hasLambda(e.Scrut) {
			return true
		}
		for _, a := range e.Arms {
			if (a.Guard != nil && hasLambda(a.Guard)) || hasLambda(a.Body) {
				return true
			}
		}
	case *BlockExpr:
		return anyLambda(blockExprs(e.B)...)
	}
	return false
}

func anyLambda(es ...Expr) bool {
	for _, e := range es {
		if hasLambda(e) {
			return true
		}
	}
	return false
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
		case *BlockExpr:
			for _, x := range blockExprs(e.B) {
				walk(x)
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
	case *BlockExpr:
		return letsInlineable(e.B)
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

// letsInlineable accepts a `do` block of `let name = x` statements and then one expression: its names
// are locals of the caller's frame in a scope of their own, which nothing else can see or change.
func letsInlineable(b *Block) bool {
	for i, s := range b.Stmts {
		if i == len(b.Stmts)-1 {
			x, ok := s.(*ExprStmt)
			return ok && inlineable(x.X)
		}
		l, ok := s.(*LetStmt)
		if !ok || l.Mutable || !inlineable(l.X) {
			return false
		}
		if _, bind := l.Pat.(*PBind); !bind {
			return false
		}
	}
	return false
}

// blockExprs are the expressions of a block letsInlineable accepts, in order.
func blockExprs(b *Block) []Expr {
	xs := make([]Expr, len(b.Stmts))
	for i, s := range b.Stmts {
		switch s := s.(type) {
		case *LetStmt:
			xs[i] = s.X
		case *ExprStmt:
			xs[i] = s.X
		}
	}
	return xs
}

// blockInlineable accepts the one-expression blocks of an `if` written on one line.
func blockInlineable(b *Block) bool {
	if len(b.Stmts) != 1 {
		return false
	}
	s, ok := b.Stmts[0].(*ExprStmt)
	return ok && inlineable(s.X)
}
