package lang

import (
	"fmt"
	"io"
	"math"
	"os"
	"strings"
	"unicode/utf8"
	"unsafe"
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
	hdr
	proto *Proto
	caps  []Value
}

type iterState struct {
	hdr
	items  []Value // list / set elements, map keys, grid cells
	vals   []Value // map values
	i      int
	isMap  bool
	isGrid bool
	cols   int   // grid
	lo     int64 // range
	hi     int64
	rng    bool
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
	spare      []*ListObj // dead Lists for repeat to reuse (see recycle)
	texts      []textObj  // unused Text objects for text patterns' captures (see subText)
	prov       provenance // where the last None or Err a def returned came from (provenance.go)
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
	if !v.IsBool() {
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
				vm.addProvNote(re)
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
	if fn.K() == KFunc {
		if fn.isBuiltin() {
			return fn.bi().Fn(vm, args)
		}
		return vm.callProto(fn.clo().proto, fn.clo().caps, args)
	}
	panic(rtErr("E-RT-TYPE", "%s is not a function", Show(fn)))
}

// call1 and call2 call a function value with one or two arguments. A closure's arguments go straight
// onto the stack: callValue's variadic slice escapes to the heap, one allocation per call.
func (vm *VM) call1(fn Value, x Value) Value {
	if fn.K() == KFunc && !fn.isBuiltin() {
		c := fn.clo()
		if c.proto.NParams == 1 {
			base := vm.sp
			vm.push(x)
			vm.enterClosure(c.proto, base, c.caps, false)
			return vm.run(len(vm.frames) - 1)
		}
	}
	return vm.callValue(fn, x)
}

func (vm *VM) call2(fn Value, x, y Value) Value {
	if fn.K() == KFunc && !fn.isBuiltin() {
		c := fn.clo()
		if c.proto.NParams == 2 {
			base := vm.sp
			vm.push(x)
			vm.push(y)
			vm.enterClosure(c.proto, base, c.caps, false)
			return vm.run(len(vm.frames) - 1)
		}
	}
	return vm.callValue(fn, x, y)
}

func (vm *VM) callProto(p *Proto, caps []Value, args []Value) Value {
	if len(args) != p.NParams {
		panic(rtErr("E-RT-ARITY", "%s takes %d arguments, got %d", p.Name, p.NParams, len(args)))
	}
	base := vm.sp
	for _, a := range args {
		vm.push(a)
	}
	vm.enterClosure(p, base, caps, false)
	return vm.run(len(vm.frames) - 1)
}

// enterClosure enters a lambda's frame and copies its captures into their slots (see lookupCapture).
func (vm *VM) enterClosure(p *Proto, base int, caps []Value, dropCallee bool) {
	vm.enter(p, base, caps, dropCallee)
	for i, s := range p.CapSlots {
		vm.stack[base+int(s)] = caps[i]
	}
}

func (vm *VM) enter(p *Proto, base int, caps []Value, dropCallee bool) {
	if len(vm.frames) >= vm.MaxDepth {
		panic(rtErr("E-RT-DEPTH", "recursion deeper than %d calls", vm.MaxDepth))
	}
	top := base + p.NLocals
	if top+64 > len(vm.stack) {
		vm.grow(top + 64)
	}
	clear(vm.stack[base+p.NParams : top]) // Unit is the zero Value
	vm.sp = top
	vm.frames = append(vm.frames, frame{proto: p, base: base, caps: caps, dropCallee: dropCallee})
	checks := p.ParamCheck
	if vm.Release {
		checks = p.ReleaseCheck
	}
	for i, tc := range checks {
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

func matchesCheck(v Value, tc typeCheck) bool {
	if v.K() != tc.kind {
		return false
	}
	if tc.kind == KData && tc.typeName != "" {
		return v.ctor().Type == tc.typeName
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
	// ip and base live in locals; fr.ip gets ip on every step (a store off the critical path), so a
	// stack trace or a nested call always sees where this frame is.
	ip, base := fr.ip, fr.base
	for {
		in := code[ip]
		ip++
		fr.ip = ip
		if verifyTypes {
			vm.verifyTyped(in, fr)
		}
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
			vm.push(share(vm.stack[base+int(in.A)]))
		case OpLoadB, OpLoadMove:
			vm.push(vm.stack[base+int(in.A)])
		case OpStore:
			vm.sp--
			vm.stack[base+int(in.A)] = vm.stack[vm.sp]
		case OpGlobal:
			vm.push(vm.global(int(in.A)))
			fr = &vm.frames[len(vm.frames)-1]
			ip, base = fr.ip, fr.base
		case OpPop:
			vm.sp--
		case OpJmp:
			ip = int(in.A)
		case OpJmpRelease:
			if vm.Release {
				ip = int(in.A)
			}
		case OpJmpF:
			vm.sp--
			c := vm.stack[vm.sp]
			if !c.IsBool() {
				panic(rtErr("E-RT-TYPE", "condition must be a Bool, got %s", Show(c)))
			}
			if !c.B() {
				ip = int(in.A)
			}
		case OpJmpFKeep, OpJmpTKeep:
			c := vm.stack[vm.sp-1]
			if !c.IsBool() {
				panic(rtErr("E-RT-TYPE", "`and`/`or` need Bool operands, got %s", Show(c)))
			}
			if c.B() == (in.Op == OpJmpTKeep) {
				ip = int(in.A)
			} else {
				vm.sp--
			}
		case OpCall:
			argc := int(in.A)
			fn := vm.stack[vm.sp-argc-1]
			switch {
			case fn.K() == KFunc && !fn.isBuiltin():
				f := fn.clo()
				if argc != f.proto.NParams {
					panic(rtErr("E-RT-ARITY", "%s takes %d arguments, got %d", f.proto.Name, f.proto.NParams, argc))
				}
				vm.enterClosure(f.proto, vm.sp-argc, f.caps, true)
				fr = &vm.frames[len(vm.frames)-1]
				ip, base = fr.ip, fr.base
				code = fr.proto.Code
			case fn.K() == KFunc:
				f := fn.bi()
				if argc < f.Min || argc > f.Max {
					panic(rtErr("E-RT-ARITY", "%s takes %d to %d arguments, got %d", f.Name, f.Min, f.Max, argc))
				}
				args := make([]Value, argc)
				copy(args, vm.stack[vm.sp-argc:vm.sp])
				vm.sp -= argc + 1
				r := f.Fn(vm, args)
				vm.push(r)
				fr = &vm.frames[len(vm.frames)-1]
				ip, base = fr.ip, fr.base
			default:
				panic(rtErr("E-RT-TYPE", "%s is not a function", Show(fn)))
			}
		case OpCallFn:
			p := vm.prog.Protos[in.A]
			vm.enter(p, vm.sp-int(in.B), nil, false)
			fr = &vm.frames[len(vm.frames)-1]
			ip, base = fr.ip, fr.base
			code = fr.proto.Code
		case OpCallBuiltin:
			b := builtinList[in.A]
			argc := int(in.B)
			args := vm.stack[vm.sp-argc : vm.sp : vm.sp]
			r := b.Fn(vm, args)
			vm.sp -= argc
			vm.push(r)
			fr = &vm.frames[len(vm.frames)-1]
			ip, base = fr.ip, fr.base
		case OpMut:
			vm.mutate(fr, in)
			fr = &vm.frames[len(vm.frames)-1] // a builtin that calls back may have moved the frames
		case OpRetCheck:
			if rc := &fr.proto.RetCheck; !rc.skip && (!vm.Release || rc.scalar) {
				r := vm.stack[vm.sp-1]
				if !matchesCheck(r, *rc) {
					panic(rtErr("E-RT-TYPE", "%s should return %s, got %s", fr.proto.Name, checkName(*rc), Show(r)))
				}
				if fr.proto.ProvRet { // never in --release: an Option or Result is not a scalar
					vm.noteReturn(r, in.A, len(vm.frames)-1 == stopAt)
				}
			}
			fallthrough
		case OpRet:
			r := vm.popv()
			if verifyTypes && fr.proto.Borrowed != nil {
				vm.verifyBorrowed(fr, r)
			}
			if fr.proto.ListVars != nil {
				vm.recycle(fr.proto.ListVars, base, r)
			}
			done := len(vm.frames) - 1
			vm.sp = base
			if fr.dropCallee {
				vm.sp--
			}
			vm.frames = vm.frames[:done]
			if done == stopAt {
				return r
			}
			vm.push(r)
			fr = &vm.frames[len(vm.frames)-1]
			ip, base = fr.ip, fr.base
			code = fr.proto.Code
		case OpData:
			if in.A == someID {
				vm.stack[vm.sp-1] = Some(vm.stack[vm.sp-1])
				break
			}
			n := int(in.B)
			ci := vm.prog.CtorList[in.A]
			if ci.FieldTypes != nil {
				checkFields(ci, vm.stack[vm.sp-n:vm.sp])
			}
			if n == 2 {
				if v, ok := ci.pack2(vm.stack[vm.sp-2], vm.stack[vm.sp-1]); ok {
					vm.sp--
					vm.stack[vm.sp-1] = v
					break
				}
			}
			v := makeData(ci, vm.stack[vm.sp-n:vm.sp])
			vm.sp -= n
			vm.push(v)
		case OpJmpT:
			vm.sp--
			c := vm.stack[vm.sp]
			if !c.IsBool() {
				panic(rtErr("E-RT-TYPE", "condition must be a Bool, got %s", Show(c)))
			}
			if c.B() {
				ip = int(in.A)
			}
		case OpJmpNotTag:
			x := vm.stack[base+int(in.B)]
			if !x.hasTag(int(in.C)) {
				ip = int(in.A)
			}
		case OpCheckTag:
			x := vm.stack[base+int(in.A)]
			if !x.hasTag(int(in.B)) {
				panic(rtErr(fr.proto.Consts[in.D].S(), "%s", fr.proto.Consts[in.C].S()))
			}
		case OpFieldStore:
			x := vm.stack[base+int(in.A)]
			switch h := (*hdr)(x.p); {
			case h.packed == 2 && uint64(x.N) < someStep:
				vm.stack[base+int(in.C)] = Int(x.N>>(packBits*(1-in.B))&packMask - packOff)
			case h.someOf == 0 && uint64(x.N) >= someStep: // a Some packed into its value's object
				vm.stack[base+int(in.C)] = share(Value{p: x.p, N: x.N - someStep})
			default:
				vm.stack[base+int(in.C)] = share(x.field(int(in.B)))
			}
		case OpFieldLL:
			x := vm.stack[base+int(in.A)]
			if (*hdr)(x.p).packed == 2 && uint64(x.N) < someStep {
				vm.push(Int(x.N>>(packBits*(1-in.B))&packMask - packOff))
				break
			}
			vm.push(share(x.field(int(in.B))))
		case OpListNext:
			l := vm.stack[base+int(in.A)].L()
			ix := &vm.stack[base+int(in.A)+1]
			if i := ix.N; i < int64(len(l.items)) {
				vm.stack[base+int(in.B)] = share(l.items[i])
				ix.N = i + 1
				ip = int(in.C)
			} else {
				ip = int(in.D)
			}
		case OpListNextPair:
			l := vm.stack[base+int(in.A)].L()
			ix := &vm.stack[base+int(in.A)+1]
			if i := ix.N; i < int64(len(l.items)) {
				x := l.items[i]
				ix.N = i + 1
				ip = int(in.C)
				if f := x.inlineFields(2); f != nil {
					vm.stack[base+int(in.B)] = share(*(*Value)(f))
					vm.stack[base+int(in.B)+1] = share(*(*Value)(unsafe.Add(f, unsafe.Sizeof(Value{}))))
					break
				}
				if h := (*hdr)(x.p); h.packed&3 == 2 && uint64(x.N) < someStep {
					vm.stack[base+int(in.B)] = packedField(x, h.packed, 0)
					vm.stack[base+int(in.B)+1] = packedField(x, h.packed, 1)
					break
				}
				vm.stack[base+int(in.B)] = share(x.field(0))
				vm.stack[base+int(in.B)+1] = share(x.field(1))
			} else {
				ip = int(in.D)
			}
		case OpCharsNext:
			s := vm.stack[base+int(in.A)].S()
			off := &vm.stack[base+int(in.B)]
			if i := off.N; i < int64(len(s)) {
				if c := s[i]; c < utf8.RuneSelf {
					vm.stack[base+int(in.D)] = asciiText[c]
					off.N = i + 1
				} else {
					r, size := utf8.DecodeRuneInString(s[i:])
					vm.stack[base+int(in.D)] = runeText(r)
					off.N = i + int64(size)
				}
				vm.stack[base+int(in.B)+1].N++
				ip = int(in.C)
			}
		case OpRangeNext:
			c := &vm.stack[base+int(in.A)]
			c.N++
			if c.N < vm.stack[base+int(in.B)].N {
				ip = int(in.C)
			} else {
				ip = int(in.D)
			}
		case OpSwitchTag:
			sw := &fr.proto.Switches[in.B]
			ip = int(sw.def)
			if t := vm.stack[base+int(in.A)].tag() - sw.lo; t >= 0 && t < len(sw.pcs) && sw.pcs[t] >= 0 {
				ip = int(sw.pcs[t])
			}
		case OpTextPat:
			if !fr.proto.TextPats[in.C].match(vm, vm.stack[base+int(in.B)], vm.stack[base:]) {
				ip = int(in.A)
			}
		case OpListCap:
			vm.push(listVal(newListCap(int(vm.stack[base+int(in.A)].N))))
		case OpAppend:
			vm.sp--
			l := vm.stack[base+int(in.A)].L()
			l.items = append(l.items, vm.stack[vm.sp])
		case OpSetIndex:
			vm.sp -= 2
			setIndex(&vm.stack[base+int(in.A)], vm.stack[vm.sp], vm.stack[vm.sp+1])
		case OpSetIndexL:
			vm.sp--
			slot, i := &vm.stack[base+int(in.A)], vm.stack[base+int(in.B)]
			// The common case inline: an unshared List and an index in range.
			if h := (*hdr)(slot.p); h != nil && h.kind == KList && !h.frozen && slot.N == 0 {
				if l := slot.L(); uint64(i.N) < uint64(len(l.items)) && i.IsInt() {
					l.items[i.N] = vm.stack[vm.sp]
					break
				}
			}
			setIndex(slot, i, vm.stack[vm.sp])
		case OpReturn:
			x := vm.stack[vm.sp-1]
			vm.sp = base + fr.proto.NLocals
			vm.push(x)
			ip = int(in.A)
		case OpIterNext:
			it := vm.stack[base+int(in.A)].it()
			if !vm.iterNext(it, int(in.B)) {
				ip = int(in.C)
			}
		case OpForRange:
			if vm.stack[base+int(in.A)].N >= vm.stack[base+int(in.B)].N {
				ip = int(in.C)
			}
		case OpIncr:
			vm.stack[base+int(in.A)].N++
		case OpMark:
			vm.stack[base+int(in.A)] = Int(int64(vm.sp))
		case OpReset:
			vm.sp = int(vm.stack[base+int(in.A)].N)
		case OpAddI:
			vm.sp--
			vm.stack[vm.sp-1].N = addInt(vm.stack[vm.sp-1].N, vm.stack[vm.sp].N)
		case OpSubI:
			vm.sp--
			vm.stack[vm.sp-1].N = subInt(vm.stack[vm.sp-1].N, vm.stack[vm.sp].N)
		case OpMulI:
			vm.sp--
			vm.stack[vm.sp-1].N = mulChecked(vm.stack[vm.sp-1].N, vm.stack[vm.sp].N)
		case OpDivI:
			vm.sp--
			vm.stack[vm.sp-1].N = divInt(vm.stack[vm.sp-1].N, vm.stack[vm.sp].N)
		case OpModI:
			vm.sp--
			vm.stack[vm.sp-1].N = modInt(vm.stack[vm.sp-1].N, vm.stack[vm.sp].N)
		case OpAddLL:
			vm.push(Int(addInt(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N)))
		case OpSubLL:
			vm.push(Int(subInt(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N)))
		case OpMulLL:
			vm.push(Int(mulChecked(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N)))
		case OpDivLL:
			vm.push(Int(divInt(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N)))
		case OpModLL:
			vm.push(Int(modInt(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N)))
		case OpAddLK:
			vm.push(Int(addInt(vm.stack[base+int(in.A)].N, int64(in.B))))
		case OpSubLK:
			vm.push(Int(subInt(vm.stack[base+int(in.A)].N, int64(in.B))))
		case OpMulLK:
			vm.push(Int(mulChecked(vm.stack[base+int(in.A)].N, int64(in.B))))
		case OpDivLK:
			vm.push(Int(divInt(vm.stack[base+int(in.A)].N, int64(in.B))))
		case OpModLK:
			vm.push(Int(modInt(vm.stack[base+int(in.A)].N, int64(in.B))))
		case OpAddSL:
			vm.stack[vm.sp-1].N = addInt(vm.stack[vm.sp-1].N, vm.stack[base+int(in.A)].N)
		case OpSubSL:
			vm.stack[vm.sp-1].N = subInt(vm.stack[vm.sp-1].N, vm.stack[base+int(in.A)].N)
		case OpMulSL:
			vm.stack[vm.sp-1].N = mulChecked(vm.stack[vm.sp-1].N, vm.stack[base+int(in.A)].N)
		case OpDivSL:
			vm.stack[vm.sp-1].N = divInt(vm.stack[vm.sp-1].N, vm.stack[base+int(in.A)].N)
		case OpModSL:
			vm.stack[vm.sp-1].N = modInt(vm.stack[vm.sp-1].N, vm.stack[base+int(in.A)].N)
		case OpAddSK:
			vm.stack[vm.sp-1].N = addInt(vm.stack[vm.sp-1].N, int64(in.A))
		case OpSubSK:
			vm.stack[vm.sp-1].N = subInt(vm.stack[vm.sp-1].N, int64(in.A))
		case OpMulSK:
			vm.stack[vm.sp-1].N = mulChecked(vm.stack[vm.sp-1].N, int64(in.A))
		case OpDivSK:
			vm.stack[vm.sp-1].N = divInt(vm.stack[vm.sp-1].N, int64(in.A))
		case OpModSK:
			vm.stack[vm.sp-1].N = modInt(vm.stack[vm.sp-1].N, int64(in.A))
		case OpJmpFLtI:
			vm.sp -= 2
			if !(vm.stack[vm.sp].N < vm.stack[vm.sp+1].N) {
				ip = int(in.A)
			}
		case OpJmpFLeI:
			vm.sp -= 2
			if !(vm.stack[vm.sp].N <= vm.stack[vm.sp+1].N) {
				ip = int(in.A)
			}
		case OpJmpFGtI:
			vm.sp -= 2
			if !(vm.stack[vm.sp].N > vm.stack[vm.sp+1].N) {
				ip = int(in.A)
			}
		case OpJmpFGeI:
			vm.sp -= 2
			if !(vm.stack[vm.sp].N >= vm.stack[vm.sp+1].N) {
				ip = int(in.A)
			}
		case OpJmpFEqI:
			vm.sp -= 2
			if !(vm.stack[vm.sp].N == vm.stack[vm.sp+1].N) {
				ip = int(in.A)
			}
		case OpJmpFNeI:
			vm.sp -= 2
			if !(vm.stack[vm.sp].N != vm.stack[vm.sp+1].N) {
				ip = int(in.A)
			}
		case OpJmpFLtLL:
			if !(vm.stack[base+int(in.B)].N < vm.stack[base+int(in.C)].N) {
				ip = int(in.A)
			}
		case OpJmpFLeLL:
			if !(vm.stack[base+int(in.B)].N <= vm.stack[base+int(in.C)].N) {
				ip = int(in.A)
			}
		case OpJmpFGtLL:
			if !(vm.stack[base+int(in.B)].N > vm.stack[base+int(in.C)].N) {
				ip = int(in.A)
			}
		case OpJmpFGeLL:
			if !(vm.stack[base+int(in.B)].N >= vm.stack[base+int(in.C)].N) {
				ip = int(in.A)
			}
		case OpJmpFEqLL:
			if !(vm.stack[base+int(in.B)].N == vm.stack[base+int(in.C)].N) {
				ip = int(in.A)
			}
		case OpJmpFNeLL:
			if !(vm.stack[base+int(in.B)].N != vm.stack[base+int(in.C)].N) {
				ip = int(in.A)
			}
		case OpJmpFLtLK:
			if !(vm.stack[base+int(in.B)].N < int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFLeLK:
			if !(vm.stack[base+int(in.B)].N <= int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFGtLK:
			if !(vm.stack[base+int(in.B)].N > int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFGeLK:
			if !(vm.stack[base+int(in.B)].N >= int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFEqLK:
			if !(vm.stack[base+int(in.B)].N == int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFNeLK:
			if !(vm.stack[base+int(in.B)].N != int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFLtSK:
			vm.sp--
			if !(vm.stack[vm.sp].N < int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFLeSK:
			vm.sp--
			if !(vm.stack[vm.sp].N <= int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFGtSK:
			vm.sp--
			if !(vm.stack[vm.sp].N > int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFGeSK:
			vm.sp--
			if !(vm.stack[vm.sp].N >= int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFEqSK:
			vm.sp--
			if !(vm.stack[vm.sp].N == int64(in.C)) {
				ip = int(in.A)
			}
		case OpJmpFNeSK:
			vm.sp--
			if !(vm.stack[vm.sp].N != int64(in.C)) {
				ip = int(in.A)
			}
		case OpCmpI:
			vm.sp--
			vm.stack[vm.sp-1] = Bool(holds(in.A, vm.stack[vm.sp-1].N, vm.stack[vm.sp].N))
		case OpJmpFEqT:
			vm.sp -= 2
			if textEq(vm.stack[vm.sp], vm.stack[vm.sp+1]) != (in.B == 0) {
				ip = int(in.A)
			}
		case OpIndexLL:
			vm.push(share(listAt(vm.stack[base+int(in.A)].L(), vm.stack[base+int(in.B)].N)))
		case OpIndexSL:
			vm.stack[vm.sp-1] = share(listAt(vm.stack[vm.sp-1].L(), vm.stack[base+int(in.A)].N))
		case OpAddLLS:
			vm.stack[base+int(in.C)] = Int(addInt(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N))
		case OpSubLLS:
			vm.stack[base+int(in.C)] = Int(subInt(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N))
		case OpMulLLS:
			vm.stack[base+int(in.C)] = Int(mulChecked(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N))
		case OpDivLLS:
			vm.stack[base+int(in.C)] = Int(divInt(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N))
		case OpModLLS:
			vm.stack[base+int(in.C)] = Int(modInt(vm.stack[base+int(in.A)].N, vm.stack[base+int(in.B)].N))
		case OpAddLKS:
			vm.stack[base+int(in.C)] = Int(addInt(vm.stack[base+int(in.A)].N, int64(in.B)))
		case OpSubLKS:
			vm.stack[base+int(in.C)] = Int(subInt(vm.stack[base+int(in.A)].N, int64(in.B)))
		case OpMulLKS:
			vm.stack[base+int(in.C)] = Int(mulChecked(vm.stack[base+int(in.A)].N, int64(in.B)))
		case OpDivLKS:
			vm.stack[base+int(in.C)] = Int(divInt(vm.stack[base+int(in.A)].N, int64(in.B)))
		case OpModLKS:
			vm.stack[base+int(in.C)] = Int(modInt(vm.stack[base+int(in.A)].N, int64(in.B)))
		case OpIndexLLS:
			vm.stack[base+int(in.C)] = share(listAt(vm.stack[base+int(in.A)].L(), vm.stack[base+int(in.B)].N))
		case OpMove:
			vm.stack[base+int(in.B)] = share(vm.stack[base+int(in.A)])
		case OpConstS:
			vm.stack[base+int(in.B)] = fr.proto.Consts[in.A]
		case OpHeapPop:
			slot := &vm.stack[base+int(in.A)]
			if isFrozen(*slot) {
				*slot = cloneShallow(*slot)
			}
			p, v := heapPop(slot.H())
			vm.stack[base+int(in.B)] = share(p)
			vm.stack[base+int(in.C)] = share(v)
		case OpFieldStore2:
			x := vm.stack[base+int(in.A)]
			if f := x.inlineFields(2); f != nil {
				vm.stack[base+int(in.B)] = share(*(*Value)(f))
				vm.stack[base+int(in.C)] = share(*(*Value)(unsafe.Add(f, unsafe.Sizeof(Value{}))))
				break
			}
			if h := (*hdr)(x.p); h.packed&3 == 2 && uint64(x.N) < someStep {
				vm.stack[base+int(in.B)] = packedField(x, h.packed, 0)
				vm.stack[base+int(in.C)] = packedField(x, h.packed, 1)
				break
			}
			vm.stack[base+int(in.B)] = share(x.field(0))
			vm.stack[base+int(in.C)] = share(x.field(1))
		case OpJmpFEqTLL:
			if textEq(vm.stack[base+int(in.C)], vm.stack[base+int(in.D)]) != (in.B == 0) {
				ip = int(in.A)
			}
		case OpBitI:
			vm.sp--
			vm.stack[vm.sp-1].N = bitOp(in.A, vm.stack[vm.sp-1].N, vm.stack[vm.sp].N)
		case OpBitSK:
			vm.stack[vm.sp-1].N = bitOp(in.A, vm.stack[vm.sp-1].N, int64(in.B))
		case OpBitNot:
			vm.stack[vm.sp-1].N = ^vm.stack[vm.sp-1].N
		case OpToIntL:
			if x := vm.stack[base+int(in.A)]; x.K() == KText {
				if n, ok := fastInt(x.S()); ok {
					vm.push(Int(n))
					break
				}
			}
			vm.push(bToInt(vm, []Value{share(vm.stack[base+int(in.A)])}))
		case OpSomeL:
			x := share(vm.stack[base+int(in.A)])
			if h := (*hdr)(x.p); h != nil && h.kind >= KText && h.someOf == 0 && uint64(x.N) < 255*someStep {
				vm.push(Value{p: x.p, N: x.N + someStep}) // Some packed into x's object, as Some(x) does
				break
			}
			vm.push(Some(x))
		case OpCheckRet:
			if !fr.proto.RetCheck.skip && (!vm.Release || fr.proto.RetCheck.scalar) {
				r := vm.stack[base+fr.proto.ResultSlot]
				if !matchesCheck(r, fr.proto.RetCheck) {
					panic(rtErr("E-RT-TYPE", "%s should return %s, got %s", fr.proto.Name,
						checkName(fr.proto.RetCheck), Show(r)))
				}
				if fr.proto.ProvRet {
					vm.noteReturn(r, in.A, len(vm.frames)-1 == stopAt)
				}
			}
		case OpLoadCap:
			vm.push(fr.caps[in.A])
		case OpList:
			n := int(in.A)
			lv, items := newListLen(n)
			copy(items, vm.stack[vm.sp-n:vm.sp])
			vm.sp -= n
			vm.push(lv)
		case OpGridGetOr:
			if in.B > 0 {
				vm.sp -= 1 + int(in.A)
				vm.stack[vm.sp-1] = gridGetOr(in.A, vm.stack[base+int(in.B)-1].G(), vm.stack[vm.sp-1:vm.sp+1+int(in.A)])
			} else {
				vm.sp -= 2 + int(in.A)
				vm.stack[vm.sp-1] = gridGetOr(in.A, vm.stack[vm.sp-1].G(), vm.stack[vm.sp:vm.sp+2+int(in.A)])
			}
		case OpGridAt:
			g, r, c, at := vm.gridRead(in, base)
			k := g.at(r, c)
			if k < 0 {
				gridIndex(g, mkPos(r, c)) // reports it
			}
			vm.stack[at] = share(g.cells[k])
		case OpPosArith:
			vm.sp--
			vm.stack[vm.sp-1] = posArith(in.A, vm.stack[vm.sp-1], vm.stack[vm.sp])
		default:
			if t := vm.cold(in, fr, base); t >= 0 {
				ip = t
			}
		}
	}
}

// cold runs the instructions that hot loops rarely reach (untyped arithmetic and comparisons,
// `with`, `?`, closures, contracts, text patterns...) and returns the jump target, or -1. Keeping them
// out of run keeps run under Go's "big function" size, past which Go stops inlining small helpers
// such as share and push into it (about 20% on day 3 part 1). Each costs a call, so an instruction
// that runs once per call or loop step (CHECK_RET, LOAD_CAP, LIST) stays in run.
func (vm *VM) cold(in Instr, fr *frame, base int) (jump int) {
	jump = -1
	switch in.Op {
	case OpFunc:
		vm.push(closureVal(&Closure{proto: vm.prog.Protos[in.A]}))
	case OpBuiltin:
		vm.push(builtinVal(builtinList[in.A]))
	case OpAdd, OpSub, OpMul, OpDiv, OpMod:
		b := vm.popv()
		a := vm.stack[vm.sp-1]
		vm.stack[vm.sp-1] = arith(in.Op, a, b)
	case OpNeg:
		a := vm.stack[vm.sp-1]
		switch a.K() {
		case KInt:
			if a.N == math.MinInt64 {
				panic(rtErr("E-RT-OVERFLOW", "integer overflow negating %d", a.N))
			}
			vm.stack[vm.sp-1] = Int(-a.N)
		case KFloat:
			vm.stack[vm.sp-1] = Float(-a.F())
		case KFrac:
			vm.stack[vm.sp-1] = fracNeg(a)
		default:
			if a.K() == KData && a.tag() == posID {
				vm.stack[vm.sp-1] = posScale(OpMul, a, -1)
				break
			}
			panic(rtErr("E-RT-TYPE", "cannot negate %s", Show(a)))
		}
	case OpConcat:
		b := vm.popv()
		a := vm.stack[vm.sp-1]
		vm.stack[vm.sp-1] = concat(a, b)
	case OpNot:
		a := vm.stack[vm.sp-1]
		if !a.IsBool() {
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
	case OpRange:
		hi := vm.popv()
		lo := vm.stack[vm.sp-1]
		if !lo.IsInt() || !hi.IsInt() {
			panic(rtErr("E-RT-TYPE", "range bounds must be Int"))
		}
		h := hi.N
		if in.A == 1 {
			h++
		}
		vm.stack[vm.sp-1] = rangeVal(lo.N, h)
	case OpGetField:
		x := vm.stack[vm.sp-1]
		if in.B >= 0 && x.K() == KData {
			if i := vm.prog.FieldPos[in.B][x.tag()]; i >= 0 {
				vm.stack[vm.sp-1] = share(x.field(int(i)))
				break
			}
		}
		vm.stack[vm.sp-1] = share(getField(x, fr.proto.Consts[in.A].S()))
	case OpWith:
		n := int(in.B)
		names := fr.proto.NameLists[in.A]
		rec := vm.stack[vm.sp-n-1]
		if rec.K() != KData || !rec.ctor().IsRecord {
			panic(rtErr("E-RT-TYPE", "`with` needs a record, got %s", Show(rec)))
		}
		ci := rec.ctor()
		nf := make([]Value, rec.nfields())
		for i := range nf {
			nf[i] = share(rec.field(i))
		}
		for k, name := range names {
			fi := fieldIndex(ci, name)
			if fi < 0 {
				panic(rtErr("E-RT-FIELD", "%s has no field %s", ci.Name, name))
			}
			nf[fi] = vm.stack[vm.sp-n+k]
		}
		vm.sp -= n
		if ci.FieldTypes != nil {
			checkFields(ci, nf)
		}
		vm.stack[vm.sp-1] = makeData(ci, nf)
	case OpIndex:
		idx := vm.popv()
		vm.stack[vm.sp-1] = share(index(vm.stack[vm.sp-1], idx))
	case OpTry:
		x := vm.stack[vm.sp-1]
		if x.K() != KData || (x.ctor().Type != "Option" && x.ctor().Type != "Result") {
			panic(rtErr("E-RT-TYPE", "`?` needs an Option or Result, got %s", Show(x)))
		}
		if t := x.tag(); t == someID || t == okID {
			vm.stack[vm.sp-1] = x.field(0)
		} else {
			vm.sp = base + fr.proto.NLocals
			vm.push(x)
			jump = int(in.A)
		}
	case OpJmpFEq, OpJmpFNe:
		a, b := vm.stack[vm.sp-2], vm.stack[vm.sp-1]
		vm.sp -= 2
		var eq bool
		if a.IsInt() && b.IsInt() {
			eq = a.N == b.N
		} else {
			eq = equal(a, b)
		}
		if eq != (in.Op == OpJmpFEq) {
			jump = int(in.A)
		}
	case OpJmpFLt, OpJmpFLe, OpJmpFGt, OpJmpFGe:
		a, b := vm.stack[vm.sp-2], vm.stack[vm.sp-1]
		vm.sp -= 2
		if !ordered(in.Op-OpJmpFLt+OpLt, a, b) {
			jump = int(in.A)
		}
	case OpClosure:
		n := int(in.B)
		caps := make([]Value, n)
		copy(caps, vm.stack[vm.sp-n:vm.sp])
		vm.sp -= n
		vm.push(closureVal(&Closure{proto: vm.prog.Protos[in.A], caps: caps}))
	case OpIterInit:
		vm.sp--
		vm.stack[base+int(in.A)] = iterVal(newIter(share(vm.stack[vm.sp])))
	case OpTestTag:
		x := vm.stack[vm.sp-1]
		vm.stack[vm.sp-1] = Bool(x.hasTag(int(in.A)))
	case OpFieldAt:
		x := vm.stack[vm.sp-1]
		vm.stack[vm.sp-1] = share(x.field(int(in.A)))
	case OpFail:
		panic(rtErr(fr.proto.Consts[in.B].S(), "%s", fr.proto.Consts[in.A].S()))
	case OpRequire, OpEnsure:
		c := vm.popv()
		if vm.Release {
			break
		}
		if !c.IsBool() || !c.B() {
			kind, code, clauses := "requires", "E-RT-REQUIRES", fr.proto.Def.Requires
			if in.Op == OpEnsure {
				kind, code, clauses = "ensures", "E-RT-ENSURES", fr.proto.Def.Ensures
			}
			e := rtErr(code, "%s clause %d of %s failed", kind, in.A+1, fr.proto.Name)
			e.Extra = vm.argsString(fr)
			_ = clauses
			if in.Op == OpEnsure {
				e.Extra += "\nresult = " + Show(vm.stack[base+fr.proto.ResultSlot])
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
	case OpArithF:
		vm.sp--
		vm.stack[vm.sp-1] = Float(arithF(in.A, vm.stack[vm.sp-1].F(), vm.stack[vm.sp].F()))
	case OpCmpF:
		vm.sp--
		vm.stack[vm.sp-1] = Bool(holdsF(in.A, vm.stack[vm.sp-1].F(), vm.stack[vm.sp].F()))
	case OpJmpFCmpF:
		vm.sp -= 2
		if !holdsF(in.B, vm.stack[vm.sp].F(), vm.stack[vm.sp+1].F()) {
			jump = int(in.A)
		}
	case OpEqT:
		vm.sp--
		vm.stack[vm.sp-1] = Bool(textEq(vm.stack[vm.sp-1], vm.stack[vm.sp]) == (in.A == 0))
	case OpConcatT:
		vm.sp--
		vm.stack[vm.sp-1] = concatText(vm.stack[vm.sp-1], vm.stack[vm.sp])
	case OpIndexL:
		vm.sp--
		vm.stack[vm.sp-1] = share(listAt(vm.stack[vm.sp-1].L(), vm.stack[vm.sp].N))
	case OpGridHas:
		g, r, c, at := vm.gridRead(in, base)
		vm.stack[at] = Bool(g.at(r, c) >= 0)
	case OpCheckInts:
		for _, v := range vm.stack[vm.sp-int(in.A) : vm.sp] {
			if !v.IsInt() {
				panic(rtErr("E-RT-TYPE", "range bounds must be Int"))
			}
		}
	default:
		panic(fmt.Sprintf("vm: unknown op %v", in.Op))
	}
	return jump
}

// maxSpare bounds how many dead Lists the VM keeps.
const maxSpare = 8

// recycle keeps the Lists left in a returning frame's `var`s that were never shared, other than its
// result r. Copy-on-write already relies on this: a List in a var that is not frozen has no other
// reference (every copy out of a var shares it, and borrowed loads are not retained), which is why
// such a List may be changed in place. Once its frame is gone, nothing can reach it, so it is free
// memory in the way Rust or C would free it here; Go's collector would only find it later, after
// touching fresh memory for every new List. Day 4 part 2 builds a List per trial period.
func (vm *VM) recycle(slots []int32, base int, r Value) {
	for _, s := range slots {
		v := vm.stack[base+int(s)]
		if v.p == r.p || v.K() != KList || len(vm.spare) >= maxSpare {
			continue
		}
		if l := v.L(); !l.frozen && cap(l.items) > 0 {
			vm.spare = append(vm.spare, l)
		}
	}
}

// reuseList returns a List of n elements for the caller to overwrite, from the recycled ones when one
// is big enough. When none is, the newest is dropped and the new List gets twice its room, so a List
// that grows a little on every call (day 4: one more slot per trial period) is reused after a few calls.
func (vm *VM) reuseList(n int) *ListObj {
	for i := len(vm.spare) - 1; i >= 0; i-- {
		if l := vm.spare[i]; cap(l.items) >= n {
			vm.spare[i] = vm.spare[len(vm.spare)-1]
			vm.spare = vm.spare[:len(vm.spare)-1]
			if len(l.items) > n {
				clear(l.items[n:]) // drop references the caller will not overwrite
			}
			l.items = l.items[:n]
			l.frozen = false
			return l
		}
	}
	room := n
	if k := len(vm.spare); k > 0 {
		room = max(n, 2*cap(vm.spare[k-1].items))
		vm.spare = vm.spare[:k-1]
	}
	l := newListCap(room)
	l.items = l.items[:n]
	return l
}

// setIndex is `slot[idx] = v` on a var holding a List or Map, copying it first if it is shared.
func setIndex(slot *Value, idx, v Value) {
	if isFrozen(*slot) {
		*slot = cloneShallow(*slot)
	}
	switch slot.K() {
	case KList:
		l := slot.L()
		l.items[listIndex(l, idx)] = v
	case KMap:
		slot.M().set(idx, v)
	case KGrid:
		g := slot.G()
		g.cells[gridIndex(g, idx)] = v
	default:
		panic(rtErr("E-RT-TYPE", "cannot assign into %s by index", Show(*slot)))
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
	// The builtin's arguments are laid out above the stack top instead of in a new slice. Only retain
	// calls back into the VM, which then writes there, so it reads its arguments before calling f.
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
	switch c.K() {
	case KList:
		l := c.L()
		i := listIndex(l, idx)
		if isFrozen(l.items[i]) {
			l.items[i] = cloneShallow(l.items[i])
		}
		return l.items[i]
	case KMap:
		m := c.M()
		i, ok := m.idx.get(idx, m.keys)
		if !ok {
			if m.dflt == nil {
				panic(rtErr("E-RT-KEY", "key %s is not in the map", Show(idx)))
			}
			m.set(idx, *m.dflt) // the default is shared, so it is copied just below
			i = len(m.vals) - 1
		}
		if isFrozen(m.vals[i]) {
			m.vals[i] = cloneShallow(m.vals[i])
		}
		return m.vals[i]
	case KGrid:
		g := c.G()
		i := gridIndex(g, idx)
		if isFrozen(g.cells[i]) {
			g.cells[i] = cloneShallow(g.cells[i])
		}
		return g.cells[i]
	}
	panic(rtErr("E-RT-TYPE", "cannot index into %s", Show(c)))
}

// listAt is l[i] for a known List and Int, as typed INDEX instructions read it.
func listAt(l *ListObj, i int64) Value {
	if i < 0 || i >= int64(len(l.items)) {
		panic(indexError(i, len(l.items)))
	}
	return l.items[i]
}

// textEq is == on two Texts. The one-character ASCII texts are shared, so equal pointers settle most.
func textEq(a, b Value) bool { return a.p == b.p || a.N == b.N && a.S() == b.S() }

// holds evaluates comparison c (see OpCmpI) on two Ints.
func holds(c int32, x, y int64) bool {
	switch c {
	case 0:
		return x < y
	case 1:
		return x <= y
	case 2:
		return x > y
	case 3:
		return x >= y
	case 4:
		return x == y
	}
	return x != y
}

// holdsF evaluates comparison c on two Floats exactly as the generic instructions do: ordering goes
// through compare (where NaN is neither below nor above anything) and equality through ==.
func holdsF(c int32, x, y float64) bool {
	switch c {
	case 4:
		return x == y
	case 5:
		return x != y
	}
	k := 0
	if x < y {
		k = -1
	} else if x > y {
		k = 1
	}
	return holds(c, int64(k), 0)
}

func arithF(op int32, x, y float64) float64 {
	switch op {
	case 0:
		return x + y
	case 1:
		return x - y
	case 2:
		return x * y
	case 3:
		return x / y
	}
	return x - y*math.Floor(x/y)
}

func listIndex(l *ListObj, idx Value) int {
	if !idx.IsInt() {
		panic(rtErr("E-RT-TYPE", "list index must be Int, got %s", Show(idx)))
	}
	i := idx.N
	if i < 0 || i >= int64(len(l.items)) {
		panic(indexError(i, len(l.items)))
	}
	return int(i)
}

// gridRead pops the operands of GRID_AT or GRID_HAS (see OpGridAt) and returns the grid, the
// position, and the stack index that takes the result.
func (vm *VM) gridRead(in Instr, base int) (g *GridObj, r, c int64, at int) {
	at = vm.sp - 1 - int(in.A)
	if in.B > 0 {
		g = vm.stack[base+int(in.B)-1].G()
	} else {
		at--
		g = vm.stack[at].G()
	}
	if in.A == 1 {
		r, c = vm.stack[vm.sp-2].N, vm.stack[vm.sp-1].N
	} else {
		r, c = posOf("grid index", vm.stack[vm.sp-1])
	}
	vm.sp = at + 1
	return g, r, c, at
}

// gridGetOr is get_or(g, p, d): args holds p and d (form 0), or r, c and d (form 1).
func gridGetOr(form int32, g *GridObj, args []Value) Value {
	var r, c int64
	switch p := args[0]; {
	case form == 1:
		r, c = p.N, args[1].N
	case p.p == unsafe.Pointer(&posCtor.packed[0]): // both fields packed Ints: the common case, inline
		r, c = p.N>>packBits-packOff, p.N&packMask-packOff
	default:
		r, c = posOf("get_or", p)
	}
	if i := g.at(r, c); i >= 0 {
		return share(g.cells[i])
	}
	return args[1+form]
}

// posArith is a + b (op 0) or a - b (op 1) for two Pos values.
func posArith(op int32, a, b Value) Value {
	pk := unsafe.Pointer(&posCtor.packed[0])
	if a.p == pk && b.p == pk {
		ar, ac := a.N>>packBits-packOff, a.N&packMask-packOff
		br, bc := b.N>>packBits-packOff, b.N&packMask-packOff
		if op == 1 {
			br, bc = -br, -bc
		}
		r, c := ar+br, ac+bc // each field is below 2^27 in size, so no overflow
		if uint64(r+packOff)|uint64(c+packOff) <= packMask {
			return Value{p: pk, N: (r+packOff)<<packBits | (c + packOff)}
		}
		return mkPos(r, c)
	}
	return arith(OpAdd+Op(op), a, b)
}

// gridIndex is the index in g's cells of the Pos idx, which must be inside the grid.
func gridIndex(g *GridObj, idx Value) int {
	r, c := posOf("grid index", idx)
	i := g.at(r, c)
	if i < 0 {
		panic(rtErr("E-RT-INDEX", "Pos(%d, %d) is outside the grid of %d rows and %d columns (use get_or(g, p, "+
			"default) or contains(g, p))", r, c, g.rows, g.cols))
	}
	return i
}

func index(c, idx Value) Value {
	switch c.K() {
	case KGrid:
		return c.G().cells[gridIndex(c.G(), idx)]
	case KList:
		return c.L().items[listIndex(c.L(), idx)]
	case KMap:
		v, ok := c.M().get(idx)
		if !ok {
			if d := c.M().dflt; d != nil {
				return *d
			}
			panic(rtErr("E-RT-KEY", "key %s is not in the map (use get or get_or, or empty_map(default))", Show(idx)))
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
	if x.K() != KData {
		panic(rtErr("E-RT-FIELD", "%s has no field %s", Show(x), name))
	}
	i := fieldIndex(x.ctor(), name)
	if i < 0 {
		panic(rtErr("E-RT-FIELD", "%s has no field %s", x.ctor().Name, name))
	}
	return x.field(i)
}

func newIter(v Value) *iterState {
	switch v.K() {
	case KList:
		return &iterState{items: v.L().items}
	case KSet:
		return &iterState{items: v.St().live()}
	case KMap:
		return &iterState{items: v.M().live(), vals: v.M().liveVals(), isMap: true}
	case KRange:
		return &iterState{rng: true, lo: v.R().lo, hi: v.R().hi}
	case KGrid:
		return &iterState{items: v.G().cells, cols: v.G().cols, isGrid: true}
	}
	panic(rtErr("E-RT-TYPE", "cannot iterate over %s (lists, sets, maps, ranges and grids are iterable)", Show(v)))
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
	if it.isGrid {
		vm.push(mkPos(int64(i/it.cols), int64(i%it.cols)))
		if nvars == 2 {
			vm.push(share(it.items[i]))
		}
		return true
	}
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
	if a.IsInt() && b.IsInt() {
		x, y := a.N, b.N
		switch op {
		case OpAdd:
			return Int(addInt(x, y))
		case OpSub:
			return Int(subInt(x, y))
		case OpMul:
			return Int(mulChecked(x, y))
		case OpDiv:
			return Int(divInt(x, y))
		case OpMod:
			return Int(modInt(x, y))
		}
	}
	if a.IsFloat() && b.IsFloat() {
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
	if (op == OpAdd || op == OpSub) && a.K() == KData && b.K() == KData && a.tag() == posID && b.tag() == posID {
		ar, ac := a.field(0).N, a.field(1).N
		br, bc := b.field(0).N, b.field(1).N
		if op == OpAdd {
			return mkPos(addInt(ar, br), addInt(ac, bc))
		}
		return mkPos(subInt(ar, br), subInt(ac, bc))
	}
	if mixedFrac(a, b) {
		return fracArith(op, a, b)
	}
	if op == OpMul && a.IsInt() && b.K() == KData && b.tag() == posID {
		a, b = b, a
	}
	if (op == OpMul || op == OpDiv || op == OpMod) && a.K() == KData && a.tag() == posID && b.IsInt() {
		return posScale(op, a, b.N)
	}
	sym := map[Op]string{OpAdd: "+", OpSub: "-", OpMul: "*", OpDiv: "/", OpMod: "%"}[op]
	hint := ""
	if a.K() == KText || b.K() == KText {
		hint = " (join text with ++)"
	} else if (a.IsInt() && b.IsFloat()) || (a.IsFloat() && b.IsInt()) {
		hint = " (no implicit conversion: use to_float or floor)"
	}
	panic(rtErr("E-RT-TYPE", "cannot apply %s to %s and %s%s", sym, Show(a), Show(b), hint))
}

// posScale is p * k, p / k or p % k: the Int operation on each field.
func posScale(op Op, p Value, k int64) Value {
	r, c := p.field(0).N, p.field(1).N
	switch op {
	case OpMul:
		return mkPos(mulChecked(r, k), mulChecked(c, k))
	case OpDiv:
		return mkPos(divInt(r, k), divInt(c, k))
	}
	return mkPos(modInt(r, k), modInt(c, k))
}

// Int arithmetic: overflow and division by zero abort; `/` and `%` floor like Python.

// The Int operations below are small enough for Go to inline into the dispatch loop; each failure or
// rare case is a separate function, so the common path is a few instructions with no call.

func addInt(x, y int64) int64 {
	r := x + y
	if (x^r)&(y^r) < 0 { // the sign of r differs from both operands' signs
		addOverflow(x, y)
	}
	return r
}

func subInt(x, y int64) int64 {
	r := x - y
	if (x^y)&(x^r) < 0 { // the operands' signs differ and r's sign differs from x's
		subOverflow(x, y)
	}
	return r
}

//go:noinline
func overflow(op string, x, y int64) {
	panic(rtErr("E-RT-OVERFLOW", "integer overflow: %d %s %d", x, op, y))
}

//go:noinline
func addOverflow(x, y int64) { overflow("+", x, y) }

// bitOp applies bit operator k (see OpBitI). `x << n` is x * 2^n and `x >> n` floors x / 2^n, so a
// shift that loses bits off the top overflows, and a count of 64 or more is no error for `>>`.
func bitOp(k int32, x, y int64) int64 {
	switch k {
	case 0:
		return x & y
	case 1:
		return x | y
	case 2:
		return x ^ y
	case 3:
		if y < 0 || y > 63 || (x<<y)>>y != x {
			return shiftSlow("<<", x, y)
		}
		return x << y
	}
	if y < 0 || y > 63 {
		return shiftSlow(">>", x, y)
	}
	return x >> y
}

//go:noinline
func shiftSlow(op string, x, n int64) int64 {
	if n < 0 {
		panic(rtErr("E-RT-SHIFT", "shift by a negative count: %d %s %d", x, op, n))
	}
	if op == ">>" {
		return x >> 63
	}
	if x != 0 {
		overflow(op, x, n)
	}
	return 0
}

//go:noinline
func subOverflow(x, y int64) { overflow("-", x, y) }

// divInt is floor division. Both take a negative operand out of line, where the floor matters.
func divInt(x, y int64) int64 {
	if y <= 0 || x < 0 {
		return divSlow(x, y)
	}
	return x / y
}

//go:noinline
func divSlow(x, y int64) int64 {
	if y == 0 {
		panic(rtErr("E-RT-DIV-ZERO", "division by zero: %d / 0", x))
	}
	if x == math.MinInt64 && y == -1 {
		overflow("/", x, y)
	}
	q := x / y
	if (x%y != 0) && ((x < 0) != (y < 0)) {
		q--
	}
	return q
}

// modInt is the remainder of floor division: it has the sign of y.
func modInt(x, y int64) int64 {
	if uint64(x)|uint64(y-1) < 1<<32 { // 0 <= x and 1 <= y, both below 2^32: a 32-bit divide is quicker
		return int64(uint32(x) % uint32(y))
	}
	return modSlow(x, y)
}

//go:noinline
func modSlow(x, y int64) int64 {
	if y == 0 {
		panic(rtErr("E-RT-DIV-ZERO", "modulo by zero: %d %% 0", x))
	}
	if y == -1 {
		return 0
	}
	if x >= 0 && y > 0 {
		return x % y
	}
	m := x % y
	if m != 0 && ((m < 0) != (y < 0)) {
		m += y
	}
	return m
}

func mulChecked(x, y int64) int64 {
	if x == int64(int32(x)) && y == int64(int32(y)) { // cannot overflow
		return x * y
	}
	return mulSlow(x, y)
}

//go:noinline
func mulSlow(x, y int64) int64 {
	if x == 0 || y == 0 {
		return 0
	}
	r := x * y
	if r/y != x || (x == -1 && y == math.MinInt64) || (y == -1 && x == math.MinInt64) {
		overflow("*", x, y)
	}
	return r
}

func concat(a, b Value) Value {
	if a.K() == KText && b.K() == KText {
		return concatText(a, b)
	}
	if a.K() == KList && b.K() == KList {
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
	if a.K() == KText || b.K() == KText {
		hint = " (convert with str(x))"
	}
	panic(rtErr("E-RT-TYPE", "++ joins two Texts or two Lists, got %s and %s%s", Show(a), Show(b), hint))
}

// ordered evaluates the comparison op (OpLt, OpLe, OpGt or OpGe) on a and b.
func ordered(op Op, a, b Value) bool {
	var c int
	if a.IsInt() && b.IsInt() {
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
