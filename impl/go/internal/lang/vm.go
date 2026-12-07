package lang

import (
	"fmt"
	"io"
	"math"
	"os"
	"strings"
)

// RuntimeError is an RT-1 failure: it aborts the program and cannot be caught.
type RuntimeError struct {
	Code  string
	Msg   string
	Stack []string // innermost first: "def_name (file:line)"
	Extra string   // argument values, test operands
}

func (e *RuntimeError) Error() string {
	var sb strings.Builder
	fmt.Fprintf(&sb, "runtime error[%s]: %s", e.Code, e.Msg)
	if e.Extra != "" {
		sb.WriteString("\n  " + strings.ReplaceAll(e.Extra, "\n", "\n  "))
	}
	for _, s := range e.Stack {
		sb.WriteString("\n    at " + s)
	}
	return sb.String()
}

func rtErr(code, format string, args ...any) *RuntimeError {
	return &RuntimeError{Code: code, Msg: fmt.Sprintf(format, args...)}
}

type Closure struct {
	proto *Proto
	caps  []Value
}

type iterState struct {
	items []Value // list / set elements, map keys
	vals  []Value // map values
	i     int
	isMap bool
	lo    int64 // range
	hi    int64
	rng   bool
}

type frame struct {
	proto      *Proto
	ip         int
	base       int
	caps       []Value
	dropCallee bool
}

type VM struct {
	prog       *Program
	stack      []Value
	sp         int
	frames     []frame
	globals    []Value
	gstate     []uint8 // 0 = not started, 1 = initializing, 2 = ready
	Out        io.Writer
	Err        io.Writer
	Release    bool // skip contracts and trace
	MaxDepth   int
	lastTestEq string
	Steps      int64
}

func NewVM(prog *Program) *VM {
	return &VM{prog: prog, stack: make([]Value, 1024), globals: make([]Value, len(prog.Globals)),
		gstate: make([]uint8, len(prog.Globals)), Out: os.Stdout, Err: os.Stderr, MaxDepth: 1_000_000}
}

func (vm *VM) push(v Value) {
	if vm.sp >= len(vm.stack) {
		vm.grow(vm.sp + 1)
	}
	vm.stack[vm.sp] = v
	vm.sp++
}

func (vm *VM) grow(n int) {
	sz := len(vm.stack) * 2
	for sz < n {
		sz *= 2
	}
	ns := make([]Value, sz)
	copy(ns, vm.stack[:vm.sp])
	vm.stack = ns
}

func (vm *VM) popv() Value {
	vm.sp--
	return vm.stack[vm.sp]
}

// CallName calls a top-level definition by name, converting runtime failures into errors.
func (vm *VM) CallName(name string, args ...Value) (res Value, err error) {
	idx, ok := vm.prog.Defs[name]
	if !ok {
		return Value{}, fmt.Errorf("no definition named %s", name)
	}
	return vm.Protect(func() Value { return vm.callProto(vm.prog.Protos[idx], nil, args) })
}

// RunTest runs a test proto; it returns the test's Bool and a note describing a failed ==.
func (vm *VM) RunTest(t TestInfo) (bool, string, error) {
	vm.lastTestEq = ""
	v, err := vm.Protect(func() Value { return vm.callProto(vm.prog.Protos[t.Proto], nil, nil) })
	if err != nil {
		return false, "", err
	}
	if v.K != KBool {
		return false, "", fmt.Errorf("test %s must end in a Bool, got %s", t.Name, Show(v))
	}
	return v.B(), vm.lastTestEq, nil
}

func (vm *VM) Protect(f func() Value) (res Value, err error) {
	depth, sp := len(vm.frames), vm.sp
	defer func() {
		if r := recover(); r != nil {
			re, ok := r.(*RuntimeError)
			if !ok {
				panic(r)
			}
			if re.Stack == nil {
				for i := len(vm.frames) - 1; i >= depth; i-- {
					fr := vm.frames[i]
					line := int32(0)
					if fr.ip > 0 && fr.ip <= len(fr.proto.Lines) {
						line = fr.proto.Lines[fr.ip-1]
					}
					re.Stack = append(re.Stack, fmt.Sprintf("%s (%s:%d)", fr.proto.Name, vm.prog.File, line))
				}
			}
			vm.frames, vm.sp = vm.frames[:depth], sp
			err = re
		}
	}()
	return f(), nil
}

// callValue invokes a function value from Go (used by higher-order builtins).
func (vm *VM) callValue(fn Value, args ...Value) Value {
	switch f := fn.O.(type) {
	case *Closure:
		return vm.callProto(f.proto, f.caps, args)
	case *Builtin:
		return f.Fn(vm, args)
	}
	panic(rtErr("E-RT-TYPE", "%s is not a function", Show(fn)))
}

func (vm *VM) callProto(p *Proto, caps []Value, args []Value) Value {
	if len(args) != p.NParams {
		panic(rtErr("E-RT-ARITY", "%s takes %d arguments, got %d", p.Name, p.NParams, len(args)))
	}
	base := vm.sp
	for _, a := range args {
		vm.push(a)
	}
	vm.enter(p, base, caps, false)
	return vm.run(len(vm.frames) - 1)
}

func (vm *VM) enter(p *Proto, base int, caps []Value, dropCallee bool) {
	if len(vm.frames) >= vm.MaxDepth {
		panic(rtErr("E-RT-DEPTH", "recursion deeper than %d calls", vm.MaxDepth))
	}
	top := base + p.NLocals
	if top+64 > len(vm.stack) {
		vm.grow(top + 64)
	}
	for i := base + p.NParams; i < top; i++ {
		vm.stack[i] = Unit
	}
	vm.sp = top
	vm.frames = append(vm.frames, frame{proto: p, base: base, caps: caps, dropCallee: dropCallee})
	if !vm.Release {
		for i, tc := range p.ParamCheck {
			if !tc.skip && !matchesCheck(vm.stack[base+i], tc) {
				name := "?"
				if p.Def != nil {
					name = p.Def.Params[i].Name
				}
				panic(rtErr("E-RT-TYPE", "argument `%s` of %s should be %s, got %s", name, p.Name,
					checkName(tc), Show(vm.stack[base+i])))
			}
		}
	}
}

func matchesCheck(v Value, tc typeCheck) bool {
	if v.K != tc.kind {
		return false
	}
	if tc.kind == KData && tc.typeName != "" {
		return v.D().ctor.Type == tc.typeName
	}
	return true
}

func checkName(tc typeCheck) string {
	if tc.typeName != "" {
		return tc.typeName
	}
	return tc.kind.String()
}

func (vm *VM) argsString(fr *frame) string {
	if fr.proto.Def == nil {
		return ""
	}
	var parts []string
	for i, prm := range fr.proto.Def.Params {
		parts = append(parts, prm.Name+" = "+Show(vm.stack[fr.base+i]))
	}
	return "arguments: " + strings.Join(parts, ", ")
}

// run executes until the frame at index stopAt returns, and yields its result.
func (vm *VM) run(stopAt int) Value {
	fr := &vm.frames[len(vm.frames)-1]
	code := fr.proto.Code
	for {
		in := code[fr.ip]
		fr.ip++
		switch in.Op {
		case OpConst:
			vm.push(fr.proto.Consts[in.A])
		case OpUnit:
			vm.push(Unit)
		case OpTrue:
			vm.push(Bool(true))
		case OpFalse:
			vm.push(Bool(false))
		case OpLoad:
			vm.push(share(vm.stack[fr.base+int(in.A)]))
		case OpLoadB, OpLoadMove:
			vm.push(vm.stack[fr.base+int(in.A)])
		case OpStore:
			vm.sp--
			vm.stack[fr.base+int(in.A)] = vm.stack[vm.sp]
		case OpLoadCap:
			vm.push(fr.caps[in.A])
		case OpGlobal:
			vm.push(vm.global(int(in.A)))
			fr = &vm.frames[len(vm.frames)-1]
		case OpFunc:
			vm.push(Value{K: KFunc, O: &Closure{proto: vm.prog.Protos[in.A]}})
		case OpBuiltin:
			vm.push(Value{K: KFunc, O: builtinList[in.A]})
		case OpPop:
			vm.sp--
		case OpAdd, OpSub, OpMul, OpDiv, OpMod:
			b := vm.popv()
			a := vm.stack[vm.sp-1]
			vm.stack[vm.sp-1] = arith(in.Op, a, b)
		case OpNeg:
			a := vm.stack[vm.sp-1]
			switch a.K {
			case KInt:
				if a.N == math.MinInt64 {
					panic(rtErr("E-RT-OVERFLOW", "integer overflow negating %d", a.N))
				}
				vm.stack[vm.sp-1] = Int(-a.N)
			case KFloat:
				vm.stack[vm.sp-1] = Float(-a.F())
			default:
				panic(rtErr("E-RT-TYPE", "cannot negate %s", Show(a)))
			}
		case OpConcat:
			b := vm.popv()
			a := vm.stack[vm.sp-1]
			vm.stack[vm.sp-1] = concat(a, b)
		case OpNot:
			a := vm.stack[vm.sp-1]
			if a.K != KBool {
				panic(rtErr("E-RT-TYPE", "`not` needs a Bool, got %s", Show(a)))
			}
			vm.stack[vm.sp-1] = Bool(!a.B())
		case OpEq:
			b := vm.popv()
			vm.stack[vm.sp-1] = Bool(equal(vm.stack[vm.sp-1], b))
		case OpNe:
			b := vm.popv()
			vm.stack[vm.sp-1] = Bool(!equal(vm.stack[vm.sp-1], b))
		case OpLt, OpLe, OpGt, OpGe:
			b := vm.popv()
			vm.stack[vm.sp-1] = Bool(ordered(in.Op, vm.stack[vm.sp-1], b))
		case OpJmp:
			fr.ip = int(in.A)
		case OpJmpRelease:
			if vm.Release {
				fr.ip = int(in.A)
			}
		case OpJmpF:
			vm.sp--
			c := vm.stack[vm.sp]
			if c.K != KBool {
				panic(rtErr("E-RT-TYPE", "condition must be a Bool, got %s", Show(c)))
			}
			if !c.B() {
				fr.ip = int(in.A)
			}
		case OpJmpFKeep, OpJmpTKeep:
			c := vm.stack[vm.sp-1]
			if c.K != KBool {
				panic(rtErr("E-RT-TYPE", "`and`/`or` need Bool operands, got %s", Show(c)))
			}
			if c.B() == (in.Op == OpJmpTKeep) {
				fr.ip = int(in.A)
			} else {
				vm.sp--
			}
		case OpCall:
			argc := int(in.A)
			fn := vm.stack[vm.sp-argc-1]
			switch f := fn.O.(type) {
			case *Closure:
				if argc != f.proto.NParams {
					panic(rtErr("E-RT-ARITY", "%s takes %d arguments, got %d", f.proto.Name, f.proto.NParams, argc))
				}
				vm.enter(f.proto, vm.sp-argc, f.caps, true)
				fr = &vm.frames[len(vm.frames)-1]
				code = fr.proto.Code
			case *Builtin:
				if argc < f.Min || argc > f.Max {
					panic(rtErr("E-RT-ARITY", "%s takes %d to %d arguments, got %d", f.Name, f.Min, f.Max, argc))
				}
				args := make([]Value, argc)
				copy(args, vm.stack[vm.sp-argc:vm.sp])
				vm.sp -= argc + 1
				r := f.Fn(vm, args)
				vm.push(r)
				fr = &vm.frames[len(vm.frames)-1]
			default:
				panic(rtErr("E-RT-TYPE", "%s is not a function", Show(fn)))
			}
		case OpCallFn:
			p := vm.prog.Protos[in.A]
			vm.enter(p, vm.sp-int(in.B), nil, false)
			fr = &vm.frames[len(vm.frames)-1]
			code = fr.proto.Code
		case OpCallBuiltin:
			b := builtinList[in.A]
			argc := int(in.B)
			args := vm.stack[vm.sp-argc : vm.sp : vm.sp]
			r := b.Fn(vm, args)
			vm.sp -= argc
			vm.push(r)
			fr = &vm.frames[len(vm.frames)-1]
		case OpMut:
			vm.mutate(fr, in)
		case OpRet:
			r := vm.popv()
			done := len(vm.frames) - 1
			vm.sp = fr.base
			if fr.dropCallee {
				vm.sp--
			}
			vm.frames = vm.frames[:done]
			if done == stopAt {
				return r
			}
			vm.push(r)
			fr = &vm.frames[len(vm.frames)-1]
			code = fr.proto.Code
		case OpList:
			n := int(in.A)
			items := make([]Value, n)
			copy(items, vm.stack[vm.sp-n:vm.sp])
			vm.sp -= n
			vm.push(NewList(items))
		case OpData:
			n := int(in.B)
			d := newData(vm.prog.CtorList[in.A], n)
			copy(d.fields, vm.stack[vm.sp-n:vm.sp])
			vm.sp -= n
			vm.push(Value{K: KData, O: d})
		case OpRange:
			hi := vm.popv()
			lo := vm.stack[vm.sp-1]
			if lo.K != KInt || hi.K != KInt {
				panic(rtErr("E-RT-TYPE", "range bounds must be Int"))
			}
			h := hi.N
			if in.A == 1 {
				h++
			}
			vm.stack[vm.sp-1] = Value{K: KRange, O: &RangeObj{lo: lo.N, hi: h}}
		case OpGetField:
			x := vm.stack[vm.sp-1]
			vm.stack[vm.sp-1] = share(getField(x, fr.proto.Consts[in.A].S()))
		case OpWith:
			n := int(in.B)
			names := fr.proto.NameLists[in.A]
			rec := vm.stack[vm.sp-n-1]
			if rec.K != KData || !rec.D().ctor.IsRecord {
				panic(rtErr("E-RT-TYPE", "`with` needs a record, got %s", Show(rec)))
			}
			d := rec.D()
			nd := newData(d.ctor, len(d.fields))
			nf := nd.fields
			for i, f := range d.fields {
				nf[i] = share(f)
			}
			for k, name := range names {
				fi := fieldIndex(d.ctor, name)
				if fi < 0 {
					panic(rtErr("E-RT-FIELD", "%s has no field %s", d.ctor.Name, name))
				}
				nf[fi] = vm.stack[vm.sp-n+k]
			}
			vm.sp -= n
			vm.stack[vm.sp-1] = Value{K: KData, O: nd}
		case OpIndex:
			idx := vm.popv()
			vm.stack[vm.sp-1] = share(index(vm.stack[vm.sp-1], idx))
		case OpTry:
			x := vm.stack[vm.sp-1]
			if x.K != KData || (x.D().ctor.Type != "Option" && x.D().ctor.Type != "Result") {
				panic(rtErr("E-RT-TYPE", "`?` needs an Option or Result, got %s", Show(x)))
			}
			d := x.D()
			if d.ctor.Name == "Some" || d.ctor.Name == "Ok" {
				vm.stack[vm.sp-1] = d.fields[0]
			} else {
				vm.sp = fr.base + fr.proto.NLocals
				vm.push(x)
				fr.ip = int(in.A)
			}
		case OpJmpT:
			vm.sp--
			c := vm.stack[vm.sp]
			if c.K != KBool {
				panic(rtErr("E-RT-TYPE", "condition must be a Bool, got %s", Show(c)))
			}
			if c.B() {
				fr.ip = int(in.A)
			}
		case OpJmpFEq, OpJmpFNe:
			a, b := vm.stack[vm.sp-2], vm.stack[vm.sp-1]
			vm.sp -= 2
			var eq bool
			if a.K == KInt && b.K == KInt {
				eq = a.N == b.N
			} else {
				eq = equal(a, b)
			}
			if eq != (in.Op == OpJmpFEq) {
				fr.ip = int(in.A)
			}
		case OpJmpFLt, OpJmpFLe, OpJmpFGt, OpJmpFGe:
			a, b := vm.stack[vm.sp-2], vm.stack[vm.sp-1]
			vm.sp -= 2
			if !ordered(in.Op-OpJmpFLt+OpLt, a, b) {
				fr.ip = int(in.A)
			}
		case OpJmpNotTag:
			x := vm.stack[fr.base+int(in.B)]
			if x.K != KData || x.D().ctor.ID != int(in.C) {
				fr.ip = int(in.A)
			}
		case OpCheckTag:
			x := vm.stack[fr.base+int(in.A)]
			if x.K != KData || x.D().ctor.ID != int(in.B) {
				panic(rtErr(fr.proto.Consts[in.D].S(), "%s", fr.proto.Consts[in.C].S()))
			}
		case OpFieldStore:
			vm.stack[fr.base+int(in.C)] = share(vm.stack[fr.base+int(in.A)].D().fields[in.B])
		case OpSetIndex:
			slot := &vm.stack[fr.base+int(in.A)]
			if isFrozen(*slot) {
				*slot = cloneShallow(*slot)
			}
			idx, v := vm.stack[vm.sp-2], vm.stack[vm.sp-1]
			vm.sp -= 2
			switch slot.K {
			case KList:
				l := slot.L()
				l.items[listIndex(l, idx)] = v
			case KMap:
				slot.M().set(idx, v)
			default:
				panic(rtErr("E-RT-TYPE", "cannot assign into %s by index", Show(*slot)))
			}
		case OpReturn:
			x := vm.stack[vm.sp-1]
			vm.sp = fr.base + fr.proto.NLocals
			vm.push(x)
			fr.ip = int(in.A)
		case OpClosure:
			n := int(in.B)
			caps := make([]Value, n)
			copy(caps, vm.stack[vm.sp-n:vm.sp])
			vm.sp -= n
			vm.push(Value{K: KFunc, O: &Closure{proto: vm.prog.Protos[in.A], caps: caps}})
		case OpIterInit:
			vm.sp--
			vm.stack[fr.base+int(in.A)] = Value{O: newIter(share(vm.stack[vm.sp]))}
		case OpIterNext:
			it := vm.stack[fr.base+int(in.A)].O.(*iterState)
			if !vm.iterNext(it, int(in.B)) {
				fr.ip = int(in.C)
			}
		case OpForRange:
			if vm.stack[fr.base+int(in.A)].N >= vm.stack[fr.base+int(in.B)].N {
				fr.ip = int(in.C)
			}
		case OpIncr:
			vm.stack[fr.base+int(in.A)].N++
		case OpTestTag:
			x := vm.stack[vm.sp-1]
			vm.stack[vm.sp-1] = Bool(x.K == KData && x.D().ctor.ID == int(in.A))
		case OpFieldAt:
			x := vm.stack[vm.sp-1]
			vm.stack[vm.sp-1] = share(x.D().fields[in.A])
		case OpFail:
			panic(rtErr(fr.proto.Consts[in.B].S(), "%s", fr.proto.Consts[in.A].S()))
		case OpRequire, OpEnsure:
			c := vm.popv()
			if vm.Release {
				break
			}
			if c.K != KBool || !c.B() {
				kind, code, clauses := "requires", "E-RT-REQUIRES", fr.proto.Def.Requires
				if in.Op == OpEnsure {
					kind, code, clauses = "ensures", "E-RT-ENSURES", fr.proto.Def.Ensures
				}
				e := rtErr(code, "%s clause %d of %s failed", kind, in.A+1, fr.proto.Name)
				e.Extra = vm.argsString(fr)
				_ = clauses
				if in.Op == OpEnsure {
					e.Extra += "\nresult = " + Show(vm.stack[fr.base+fr.proto.ResultSlot])
				}
				panic(e)
			}
		case OpTestEq:
			b := vm.popv()
			a := vm.stack[vm.sp-1]
			ok := equal(a, b)
			if !ok {
				vm.lastTestEq = fmt.Sprintf("left:  %s\nright: %s", Show(a), Show(b))
			}
			vm.stack[vm.sp-1] = Bool(ok)
		case OpMark:
			vm.stack[fr.base+int(in.A)] = Int(int64(vm.sp))
		case OpReset:
			vm.sp = int(vm.stack[fr.base+int(in.A)].N)
		case OpCheckRet:
			if !vm.Release && !fr.proto.RetCheck.skip {
				r := vm.stack[fr.base+fr.proto.ResultSlot]
				if !matchesCheck(r, fr.proto.RetCheck) {
					panic(rtErr("E-RT-TYPE", "%s should return %s, got %s", fr.proto.Name,
						checkName(fr.proto.RetCheck), Show(r)))
				}
			}
		default:
			panic(fmt.Sprintf("vm: unknown op %v", in.Op))
		}
	}
}

func (vm *VM) global(i int) Value {
	switch vm.gstate[i] {
	case 2:
		return vm.globals[i]
	case 1:
		panic(rtErr("E-RT-CONST-CYCLE", "constant %s depends on itself", vm.prog.Globals[i].Name))
	}
	vm.gstate[i] = 1
	v := vm.callProto(vm.prog.Protos[vm.prog.Globals[i].Proto], nil, nil)
	vm.globals[i] = share(v)
	vm.gstate[i] = 2
	return vm.globals[i]
}

// mutate applies a mutating builtin to a var (or an element path inside it) in place,
// copying any shared collection on the path first.
func (vm *VM) mutate(fr *frame, in Instr) {
	b := builtinList[in.C]
	depth, argc := int(in.B), int(in.D)
	slot := &vm.stack[fr.base+int(in.A)]
	if isFrozen(*slot) {
		*slot = cloneShallow(*slot)
	}
	target := *slot
	pathStart := vm.sp - argc - depth
	for k := 0; k < depth; k++ {
		target = uniqueChild(target, vm.stack[pathStart+k])
	}
	// The builtin's arguments are laid out above the stack top instead of in a new slice; mutating
	// builtins never call back into the VM, so nothing else writes there meanwhile.
	if need := vm.sp + argc + 1; need > len(vm.stack) {
		vm.grow(need)
	}
	args := vm.stack[vm.sp : vm.sp+argc+1]
	args[0] = target
	copy(args[1:], vm.stack[vm.sp-argc:vm.sp])
	vm.sp = pathStart
	vm.push(b.Fn(vm, args))
}

// uniqueChild returns the element at idx, copying it into place first if it is shared.
func uniqueChild(c Value, idx Value) Value {
	switch c.K {
	case KList:
		l := c.L()
		i := listIndex(l, idx)
		if isFrozen(l.items[i]) {
			l.items[i] = cloneShallow(l.items[i])
		}
		return l.items[i]
	case KMap:
		m := c.M()
		i, ok := m.idx[keyOf(idx)]
		if !ok {
			panic(rtErr("E-RT-KEY", "key %s is not in the map", Show(idx)))
		}
		if isFrozen(m.vals[i]) {
			m.vals[i] = cloneShallow(m.vals[i])
		}
		return m.vals[i]
	}
	panic(rtErr("E-RT-TYPE", "cannot index into %s", Show(c)))
}

func listIndex(l *ListObj, idx Value) int {
	if idx.K != KInt {
		panic(rtErr("E-RT-TYPE", "list index must be Int, got %s", Show(idx)))
	}
	i := idx.N
	if i < 0 || i >= int64(len(l.items)) {
		panic(rtErr("E-RT-INDEX", "index %d is out of range for a list of length %d", i, len(l.items)))
	}
	return int(i)
}

func index(c, idx Value) Value {
	switch c.K {
	case KList:
		return c.L().items[listIndex(c.L(), idx)]
	case KMap:
		v, ok := c.M().get(idx)
		if !ok {
			panic(rtErr("E-RT-KEY", "key %s is not in the map (use get or get_or)", Show(idx)))
		}
		return v
	case KText:
		panic(rtErr("E-RT-TYPE", "text cannot be indexed; use chars(t)[i] or slice(t, a, b)"))
	}
	panic(rtErr("E-RT-TYPE", "cannot index into %s", Show(c)))
}

func fieldIndex(ci *CtorInfo, name string) int {
	for i, f := range ci.Fields {
		if f == name {
			return i
		}
	}
	return -1
}

func getField(x Value, name string) Value {
	if x.K != KData {
		panic(rtErr("E-RT-FIELD", "%s has no field %s", Show(x), name))
	}
	d := x.D()
	i := fieldIndex(d.ctor, name)
	if i < 0 {
		panic(rtErr("E-RT-FIELD", "%s has no field %s", d.ctor.Name, name))
	}
	return d.fields[i]
}

func newIter(v Value) *iterState {
	switch v.K {
	case KList:
		return &iterState{items: v.L().items}
	case KSet:
		return &iterState{items: v.St().items}
	case KMap:
		return &iterState{items: v.M().keys, vals: v.M().vals, isMap: true}
	case KRange:
		return &iterState{rng: true, lo: v.R().lo, hi: v.R().hi}
	}
	panic(rtErr("E-RT-TYPE", "cannot iterate over %s (lists, sets, maps and ranges are iterable)", Show(v)))
}

func (vm *VM) iterNext(it *iterState, nvars int) bool {
	if it.rng {
		if it.lo >= it.hi {
			return false
		}
		if nvars == 2 {
			vm.push(Int(int64(it.i)))
		}
		vm.push(Int(it.lo))
		it.lo++
		it.i++
		return true
	}
	if it.i >= len(it.items) {
		return false
	}
	i := it.i
	it.i++
	if nvars == 2 {
		if it.isMap {
			vm.push(share(it.items[i]))
			vm.push(share(it.vals[i]))
		} else {
			vm.push(Int(int64(i)))
			vm.push(share(it.items[i]))
		}
		return true
	}
	vm.push(share(it.items[i]))
	return true
}

func arith(op Op, a, b Value) Value {
	if a.K == KInt && b.K == KInt {
		x, y := a.N, b.N
		switch op {
		case OpAdd:
			r := x + y
			if (x > 0 && y > 0 && r < 0) || (x < 0 && y < 0 && r >= 0) {
				panic(rtErr("E-RT-OVERFLOW", "integer overflow: %d + %d", x, y))
			}
			return Int(r)
		case OpSub:
			r := x - y
			if (x >= 0 && y < 0 && r < 0) || (x < 0 && y > 0 && r >= 0) {
				panic(rtErr("E-RT-OVERFLOW", "integer overflow: %d - %d", x, y))
			}
			return Int(r)
		case OpMul:
			return Int(mulChecked(x, y))
		case OpDiv:
			if y == 0 {
				panic(rtErr("E-RT-DIV-ZERO", "division by zero: %d / 0", x))
			}
			if x == math.MinInt64 && y == -1 {
				panic(rtErr("E-RT-OVERFLOW", "integer overflow: %d / -1", x))
			}
			q := x / y
			if (x%y != 0) && ((x < 0) != (y < 0)) {
				q--
			}
			return Int(q)
		case OpMod:
			if y == 0 {
				panic(rtErr("E-RT-DIV-ZERO", "modulo by zero: %d %% 0", x))
			}
			if y == -1 {
				return Int(0)
			}
			m := x % y
			if m != 0 && ((m < 0) != (y < 0)) {
				m += y
			}
			return Int(m)
		}
	}
	if a.K == KFloat && b.K == KFloat {
		x, y := a.F(), b.F()
		switch op {
		case OpAdd:
			return Float(x + y)
		case OpSub:
			return Float(x - y)
		case OpMul:
			return Float(x * y)
		case OpDiv:
			return Float(x / y)
		case OpMod:
			return Float(x - y*math.Floor(x/y))
		}
	}
	sym := map[Op]string{OpAdd: "+", OpSub: "-", OpMul: "*", OpDiv: "/", OpMod: "%"}[op]
	hint := ""
	if a.K == KText || b.K == KText {
		hint = " (join text with ++)"
	} else if (a.K == KInt && b.K == KFloat) || (a.K == KFloat && b.K == KInt) {
		hint = " (no implicit conversion: use to_float or floor)"
	}
	panic(rtErr("E-RT-TYPE", "cannot apply %s to %s and %s%s", sym, Show(a), Show(b), hint))
}

func mulChecked(x, y int64) int64 {
	if x == 0 || y == 0 {
		return 0
	}
	r := x * y
	if r/y != x || (x == -1 && y == math.MinInt64) || (y == -1 && x == math.MinInt64) {
		panic(rtErr("E-RT-OVERFLOW", "integer overflow: %d * %d", x, y))
	}
	return r
}

func concat(a, b Value) Value {
	if a.K == KText && b.K == KText {
		return Text(a.S() + b.S())
	}
	if a.K == KList && b.K == KList {
		items := make([]Value, 0, len(a.L().items)+len(b.L().items))
		for _, x := range a.L().items {
			items = append(items, share(x))
		}
		for _, x := range b.L().items {
			items = append(items, share(x))
		}
		return NewList(items)
	}
	hint := ""
	if a.K == KText || b.K == KText {
		hint = " (convert with str(x))"
	}
	panic(rtErr("E-RT-TYPE", "++ joins two Texts or two Lists, got %s and %s%s", Show(a), Show(b), hint))
}

// ordered evaluates the comparison op (OpLt, OpLe, OpGt or OpGe) on a and b.
func ordered(op Op, a, b Value) bool {
	var c int
	if a.K == KInt && b.K == KInt {
		if a.N < b.N {
			c = -1
		} else if a.N > b.N {
			c = 1
		}
	} else {
		c = compare(a, b)
	}
	switch op {
	case OpLt:
		return c < 0
	case OpLe:
		return c <= 0
	case OpGt:
		return c > 0
	}
	return c >= 0
}
