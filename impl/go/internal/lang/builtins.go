package lang

import (
	"fmt"
	"math"
	"math/bits"
	"os"
	"slices"
	"sort"
	"strconv"
	"strings"
	"unicode/utf8"
	"unsafe"
)

// Builtin is a standard-library function implemented in Go.
// Mutates: the first argument must be a var (or an element of one); the VM hands Fn a unique copy.
// Borrow: the first argument is only read during the call, so a var need not be marked shared.
type Builtin struct {
	hdr
	Name    string
	Min     int
	Max     int
	Effect  string
	Mutates bool
	Borrow  bool
	Fn      func(vm *VM, a []Value) Value
}

var (
	builtinList  []*Builtin
	builtinIndex = map[string]int{}
)

func def(name string, min, max int, fn func(vm *VM, a []Value) Value) *Builtin {
	b := &Builtin{hdr: hdr{kind: KFunc, builtin: true}, Name: name, Min: min, Max: max, Fn: fn}
	builtinIndex[name] = len(builtinList)
	builtinList = append(builtinList, b)
	return b
}

func (b *Builtin) mut() *Builtin         { b.Mutates = true; return b }
func (b *Builtin) borrow() *Builtin      { b.Borrow = true; return b }
func (b *Builtin) eff(e string) *Builtin { b.Effect = e; return b }

// BuiltinNames lists the public standard library (for docs and tooling).
func BuiltinNames() []string {
	var ns []string
	for _, b := range builtinList {
		if !strings.HasPrefix(b.Name, "__") {
			ns = append(ns, b.Name)
		}
	}
	sort.Strings(ns)
	return ns
}

// ---- argument helpers ----

func typeErr(fn string, want string, got Value) *RuntimeError {
	return rtErr("E-RT-TYPE", "%s expects %s, got %s", fn, want, Show(got))
}

// fastInt parses plain decimal digits with an optional sign, the common case of to_int, without
// strconv's error value; it declines anything else (spaces, too many digits) for the full parser.
func fastInt(s string) (int64, bool) {
	neg, i := false, 0
	if len(s) > 0 && (s[0] == '-' || s[0] == '+') {
		neg, i = s[0] == '-', 1
	}
	if i == len(s) || len(s)-i > 18 {
		return 0, false
	}
	var n int64
	for ; i < len(s); i++ {
		c := s[i] - '0'
		if c > 9 {
			return 0, false
		}
		n = n*10 + int64(c)
	}
	if neg {
		n = -n
	}
	return n, true
}

func argInt(fn string, v Value) int64 {
	if !v.IsInt() {
		panic(typeErr(fn, "an Int", v))
	}
	return v.N
}

func argFrac(fn string, v Value) *fracObj {
	if v.K() != KFrac {
		panic(typeErr(fn, "a Frac", v))
	}
	return v.fr()
}

func argText(fn string, v Value) string {
	if v.K() != KText {
		panic(typeErr(fn, "a Text", v))
	}
	return v.S()
}

func argList(fn string, v Value) *ListObj {
	if v.K() != KList {
		panic(typeErr(fn, "a List", v))
	}
	return v.L()
}

func argFn(fn string, v Value) Value {
	if v.K() != KFunc {
		panic(typeErr(fn, "a function", v))
	}
	return v
}

func argBool(fn string, v Value) bool {
	if !v.IsBool() {
		panic(typeErr(fn, "a Bool", v))
	}
	return v.B()
}

// seq returns the elements of any iterable. The slice must not be modified.
func seq(fn string, v Value) []Value {
	switch v.K() {
	case KList:
		return v.L().items
	case KSet:
		return v.St().live()
	case KMap:
		return v.M().live()
	case KRange:
		r := v.R()
		if r.hi-r.lo > 100_000_000 {
			panic(rtErr("E-RT-RANGE", "%s: range %d..%d is too large to materialize", fn, r.lo, r.hi))
		}
		out := make([]Value, 0, max(0, r.hi-r.lo))
		for i := r.lo; i < r.hi; i++ {
			out = append(out, Int(i))
		}
		return out
	}
	panic(typeErr(fn, "a List, Set, Map or Range", v))
}

func sharedCopy(xs []Value) []Value {
	out := make([]Value, len(xs))
	for i, x := range xs {
		out[i] = share(x)
	}
	return out
}

func some(v Value) Value { return Some(v) }
func none() Value        { return noneValue }

var stdCtors = map[string]*CtorInfo{}

func mkData(name string, fields ...Value) Value { return makeData(stdCtors[name], fields) }

var pairCtor, posCtor *CtorInfo // set in init

// mkPos is Pos(r, c).
func mkPos(r, c int64) Value {
	if v, ok := posCtor.pack2(Int(r), Int(c)); ok {
		return v
	}
	d := (*data2)(unsafe.Pointer(newData(posCtor, 2)))
	d.f[0], d.f[1] = Int(r), Int(c)
	return dataVal(&d.DataObj)
}

// posOf reads a Pos's row and column.
func posOf(fn string, v Value) (int64, int64) {
	if v.K() != KData || v.tag() != posID {
		panic(typeErr(fn, "a Pos", v))
	}
	return v.field(0).N, v.field(1).N
}

func pair(a, b Value) Value {
	if v, ok := pairCtor.pack2(a, b); ok {
		return v
	}
	if v, ok := pairCtor.pack2Chars(a, b); ok {
		return v
	}
	d := (*data2)(unsafe.Pointer(newData(pairCtor, 2)))
	d.f[0], d.f[1] = a, b
	return dataVal(&d.DataObj)
}

// heapPop is pop on a Heap: its least entry's priority and value.
func heapPop(h *HeapObj) (Value, Value) {
	if h.len() == 0 {
		panic(rtErr("E-RT-EMPTY", "pop from an empty heap"))
	}
	return h.pop()
}

func truthy(fn string, v Value) bool {
	if !v.IsBool() {
		panic(rtErr("E-RT-TYPE", "the function passed to %s must return a Bool, got %s", fn, Show(v)))
	}
	return v.B()
}

func init() {
	// Constructor ids 0..5 are fixed by Compile's registerBuiltinTypes.
	for i, n := range []string{"Some", "None", "Ok", "Err", "Pair", "Pos"} {
		types := []string{"Option", "Option", "Result", "Result", "Pair", "Pos"}
		fields := [][]string{{"value"}, nil, {"value"}, {"error"}, {"first", "second"}, {"r", "c"}}
		stdCtors[n] = &CtorInfo{ID: i, Type: types[i], Name: n, Fields: fields[i], IsRecord: n == "Pair" || n == "Pos"}
		stdCtors[n].initPacked()
	}
	someCtor = stdCtors["Some"]
	pairCtor = stdCtors["Pair"]
	posCtor = stdCtors["Pos"]
	noneValue = dataVal(newData(stdCtors["None"], 0))
	registerCore()
	registerText()
	registerList()
	registerCollections()
	registerMath()
	registerSolve()
	registerGrid()
}

func registerCore() {
	def("print", 1, 1, func(vm *VM, a []Value) Value {
		fmt.Fprintln(vm.Out, Display(a[0]))
		return Unit
	}).eff("console")
	def("read_file", 1, 1, func(vm *VM, a []Value) Value {
		b, err := os.ReadFile(argText("read_file", a[0]))
		if err != nil {
			return mkData("Err", Text(err.Error()))
		}
		return mkData("Ok", Text(FileText(b)))
	}).eff("io.fs.read")
	def("trace", 2, 2, func(vm *VM, a []Value) Value {
		if !vm.Release {
			fmt.Fprintf(vm.Err, "trace %s: %s\n", Display(a[0]), Show(a[1]))
		}
		return a[1]
	})
	def("str", 1, 1, func(vm *VM, a []Value) Value {
		switch {
		case a[0].IsInt():
			return intText(a[0].N, 10)
		case a[0].K() == KText:
			return a[0]
		}
		return Text(Display(a[0]))
	}).borrow()
	def("show", 1, 1, func(vm *VM, a []Value) Value { return Text(Show(a[0])) }).borrow()
	def("assert", 1, 2, func(vm *VM, a []Value) Value {
		if !argBool("assert", a[0]) {
			msg := "assertion failed"
			if len(a) > 1 {
				msg += ": " + Display(a[1])
			}
			panic(rtErr("E-RT-ASSERT", "%s", msg))
		}
		return Unit
	})
	def("fail", 1, 1, func(vm *VM, a []Value) Value { panic(rtErr("E-RT-FAIL", "%s", Display(a[0]))) })
	def("pair", 2, 2, func(vm *VM, a []Value) Value { return pair(a[0], a[1]) })
	def("unwrap", 1, 1, func(vm *VM, a []Value) Value {
		if a[0].K() == KData {
			switch a[0].ctor().Name {
			case "Some", "Ok":
				return a[0].field(0)
			case "None":
				panic(rtErr("E-RT-UNWRAP", "unwrap called on None"))
			case "Err":
				panic(rtErr("E-RT-UNWRAP", "unwrap called on Err(%s)", Show(a[0].field(0))))
			}
		}
		panic(typeErr("unwrap", "an Option or Result", a[0]))
	})
	def("unwrap_or", 2, 2, func(vm *VM, a []Value) Value {
		if a[0].K() == KData {
			switch a[0].ctor().Name {
			case "Some", "Ok":
				return a[0].field(0)
			case "None", "Err":
				return a[1]
			}
		}
		panic(typeErr("unwrap_or", "an Option or Result", a[0]))
	})
	isCtor := func(name, ctor string) {
		def(name, 1, 1, func(vm *VM, a []Value) Value {
			return Bool(a[0].K() == KData && a[0].ctor().Name == ctor)
		}).borrow()
	}
	isCtor("is_some", "Some")
	isCtor("is_none", "None")
	isCtor("is_ok", "Ok")
	isCtor("is_err", "Err")
}

// bToInt is to_int, named so that OpToIntL's fallback calls it directly.
func bToInt(vm *VM, a []Value) Value {
	if a[0].K() == KFrac {
		f := a[0].fr()
		if f.d != 1 {
			panic(rtErr("E-RT-ARG", "to_int: %s is not a whole number (use floor, ceil, round or trunc)",
				fracText(f.n, f.d)))
		}
		return Int(f.n)
	}
	if n, ok := fastInt(argText("to_int", a[0])); ok {
		return Int(n)
	}
	s := strings.TrimSpace(argText("to_int", a[0]))
	n, err := strconv.ParseInt(strings.TrimPrefix(s, "+"), 10, 64)
	if err != nil {
		panic(rtErr("E-RT-PARSE", "to_int: %q is not an integer (parse_int returns an Option)", s))
	}
	return Int(n)
}

func registerText() {
	def("lines", 1, 1, func(vm *VM, a []Value) Value {
		s := argText("lines", a[0])
		return textLines(s, a[0].N == int64(len(s)))
	})
	def("split", 2, 2, func(vm *VM, a []Value) Value {
		s, sep := argText("split", a[0]), argText("split", a[1])
		if sep == "" {
			panic(rtErr("E-RT-ARG", "split separator is empty; use chars(t)"))
		}
		return textList(strings.Split(s, sep), a[0].N == int64(len(s)))
	})
	def("words", 1, 1, func(vm *VM, a []Value) Value {
		s := argText("words", a[0])
		return textList(strings.Fields(s), a[0].N == int64(len(s)))
	})
	def("trim", 1, 1, func(vm *VM, a []Value) Value { return Text(strings.TrimSpace(argText("trim", a[0]))) })
	def("chars", 1, 1, func(vm *VM, a []Value) Value {
		s := argText("chars", a[0])
		l := newListCap(int(a[0].N))
		for _, r := range s {
			l.items = append(l.items, runeText(r))
		}
		return listVal(l)
	})
	def("to_int", 1, 1, bToInt)
	def("parse_int", 1, 1, func(vm *VM, a []Value) Value {
		n, err := strconv.ParseInt(strings.TrimPrefix(strings.TrimSpace(argText("parse_int", a[0])), "+"), 10, 64)
		if err != nil {
			return none()
		}
		return some(Int(n))
	})
	def("to_float", 1, 1, func(vm *VM, a []Value) Value {
		switch a[0].K() {
		case KInt:
			return Float(float64(a[0].N))
		case KText:
			f, err := strconv.ParseFloat(strings.TrimSpace(a[0].S()), 64)
			if err != nil {
				panic(rtErr("E-RT-PARSE", "to_float: %q is not a number", a[0].S()))
			}
			return Float(f)
		case KFloat:
			return a[0]
		case KFrac:
			return Float(float64(a[0].fr().n) / float64(a[0].fr().d))
		}
		panic(typeErr("to_float", "an Int, Frac or Text", a[0]))
	})
	def("ints", 1, 1, func(vm *VM, a []Value) Value {
		s := argText("ints", a[0])
		var out []Value
		for i := 0; i < len(s); {
			neg := false
			if s[i] == '-' && i+1 < len(s) && isDigit(s[i+1]) && (i == 0 || !isDigit(s[i-1])) {
				neg = true
				i++
			}
			if !isDigit(s[i]) {
				i++
				continue
			}
			j := i
			for j < len(s) && isDigit(s[j]) {
				j++
			}
			n, err := strconv.ParseInt(s[i:j], 10, 64)
			if err != nil {
				panic(rtErr("E-RT-OVERFLOW", "ints: %s does not fit in Int", s[i:j]))
			}
			if neg {
				n = -n
			}
			out = append(out, Int(n))
			i = j
		}
		return NewList(out)
	})
	def("starts_with", 2, 2, func(vm *VM, a []Value) Value {
		return Bool(strings.HasPrefix(argText("starts_with", a[0]), argText("starts_with", a[1])))
	})
	def("ends_with", 2, 2, func(vm *VM, a []Value) Value {
		return Bool(strings.HasSuffix(argText("ends_with", a[0]), argText("ends_with", a[1])))
	})
	def("replace", 3, 3, func(vm *VM, a []Value) Value {
		t, old, new := argText("replace", a[0]), argText("replace", a[1]), argText("replace", a[2])
		if !strings.Contains(t, old) {
			return a[0]
		}
		r := strings.ReplaceAll(t, old, new)
		if a[0].N == int64(len(t)) && a[2].N == int64(len(new)) { // all ASCII: no code points to count
			return Value{p: unsafe.Pointer(&textObj{hdr{kind: KText}, r}), N: int64(len(r))}
		}
		return Text(r)
	})
	def("join", 2, 2, func(vm *VM, a []Value) Value {
		xs := seq("join", a[0])
		parts := make([]string, len(xs))
		for i, x := range xs {
			parts[i] = Display(x)
		}
		return Text(strings.Join(parts, argText("join", a[1])))
	}).borrow()
	def("upper", 1, 1, func(vm *VM, a []Value) Value { return Text(strings.ToUpper(argText("upper", a[0]))) })
	def("lower", 1, 1, func(vm *VM, a []Value) Value { return Text(strings.ToLower(argText("lower", a[0]))) })
	def("repeat", 2, 2, func(vm *VM, a []Value) Value {
		n := argInt("repeat", a[1])
		if n < 0 {
			panic(rtErr("E-RT-ARG", "repeat count %d is negative", n))
		}
		if a[0].K() == KText {
			return Text(strings.Repeat(a[0].S(), int(n)))
		}
		l := vm.reuseList(int(n))
		fillValues(l.items, share(a[0]))
		return listVal(l)
	})
	def("char_code", 1, 1, func(vm *VM, a []Value) Value {
		r, _ := utf8.DecodeRuneInString(argText("char_code", a[0]))
		return Int(int64(r))
	})
	def("from_char_code", 1, 1, func(vm *VM, a []Value) Value {
		return Text(string(rune(argInt("from_char_code", a[0]))))
	})
	def("is_digit", 1, 1, func(vm *VM, a []Value) Value {
		s := argText("is_digit", a[0])
		return Bool(len(s) > 0 && strings.Trim(s, "0123456789") == "")
	})
}

// textList is the parts of a Text as a List of Texts; ascii says that Text was ASCII.
func textList(parts []string, ascii bool) Value {
	b := textBlock{objs: make([]textObj, len(parts)), ascii: ascii}
	out := make([]Value, len(parts))
	for i, p := range parts {
		out[i] = b.text(p)
	}
	return NewList(out)
}

// FileText is the Text a program gets from a file (`locus run`'s input, read_file): each "\r\n" reads
// as "\n", so `split(t, "\n\n")` finds the blank lines of a CRLF file too.
func FileText(b []byte) string {
	s := string(b)
	if !strings.Contains(s, "\r\n") {
		return s
	}
	return strings.ReplaceAll(s, "\r\n", "\n")
}

// textLines is `lines(s)`: s split at "\n", dropping a "\r" before each "\n" and one final line
// break, in one pass and with the Text objects in one block. ascii says that s is ASCII.
func textLines(s string, ascii bool) Value {
	if strings.HasSuffix(s, "\n") {
		s = strings.TrimSuffix(s[:len(s)-1], "\r")
	}
	if s == "" {
		return NewList(nil)
	}
	n := strings.Count(s, "\n") + 1
	b := textBlock{objs: make([]textObj, n), ascii: ascii}
	out := make([]Value, n)
	for i := range n - 1 {
		j := strings.IndexByte(s, '\n')
		line := s[:j]
		if j > 0 && line[j-1] == '\r' {
			line = line[:j-1]
		}
		out[i] = b.text(line)
		s = s[j+1:]
	}
	out[n-1] = b.text(s)
	return NewList(out)
}

// textBlock hands out Texts whose objects come from one allocation (a live Text keeps the block).
type textBlock struct {
	objs  []textObj
	ascii bool
}

func (b *textBlock) text(s string) Value {
	if len(s) == 1 && s[0] < utf8.RuneSelf {
		return asciiText[s[0]]
	}
	n := len(s)
	if !b.ascii {
		n = utf8.RuneCountInString(s)
	}
	o := &b.objs[0]
	b.objs = b.objs[1:]
	o.kind, o.s = KText, s
	return Value{p: unsafe.Pointer(o), N: int64(n)}
}

func clampSlice(n, a, b int64) (int, int) {
	if a < 0 {
		a += n
	}
	if b < 0 {
		b += n
	}
	a, b = max(0, min(a, n)), max(0, min(b, n))
	if b < a {
		b = a
	}
	return int(a), int(b)
}

// bLength and bGet are length and get, named so that is_empty and get_or call them directly.
func bLength(vm *VM, a []Value) Value {
	switch a[0].K() {
	case KText:
		return Int(a[0].N)
	case KList:
		return Int(int64(len(a[0].L().items)))
	case KMap:
		return Int(int64(a[0].M().n()))
	case KSet:
		return Int(int64(a[0].St().n()))
	case KHeap:
		return Int(int64(a[0].H().len()))
	case KRange:
		return Int(max(0, a[0].R().hi-a[0].R().lo))
	}
	panic(typeErr("length", "a Text or collection", a[0]))
}

func bGet(vm *VM, a []Value) Value {
	switch a[0].K() {
	case KMap:
		if v, ok := a[0].M().get(a[1]); ok {
			return some(share(v))
		}
		return none()
	case KList:
		i, items := argInt("get", a[1]), a[0].L().items
		if i < 0 || i >= int64(len(items)) {
			return none()
		}
		return some(share(items[i]))
	case KGrid:
		g := a[0].G()
		if i := g.at(posOf("get", a[1])); i >= 0 {
			return some(share(g.cells[i]))
		}
		return none()
	}
	panic(typeErr("get", "a List, Map or Grid", a[0]))
}

func registerList() {
	def("length", 1, 1, bLength).borrow()
	def("is_empty", 1, 1, func(vm *VM, a []Value) Value {
		n := bLength(vm, a)
		return Bool(n.N == 0)
	}).borrow()
	def("contains", 2, 2, func(vm *VM, a []Value) Value {
		switch a[0].K() {
		case KText:
			return Bool(strings.Contains(a[0].S(), argText("contains", a[1])))
		case KSet:
			return Bool(a[0].St().has(a[1]))
		case KMap:
			_, ok := a[0].M().get(a[1])
			return Bool(ok)
		case KRange:
			r := a[0].R()
			return Bool(a[1].IsInt() && a[1].N >= r.lo && a[1].N < r.hi)
		case KGrid:
			r, c := posOf("contains", a[1])
			return Bool(a[0].G().at(r, c) >= 0)
		}
		for _, x := range seq("contains", a[0]) {
			if equal(x, a[1]) {
				return Bool(true)
			}
		}
		return Bool(false)
	}).borrow()
	def("get", 2, 2, bGet).borrow()
	def("get_or", 3, 3, func(vm *VM, a []Value) Value {
		if a[0].K() == KGrid {
			g := a[0].G()
			if i := g.at(posOf("get_or", a[1])); i >= 0 {
				return share(g.cells[i])
			}
			return a[2]
		}
		r := bGet(vm, a[:2])
		if r.ctor().Name == "Some" {
			return r.field(0)
		}
		return a[2]
	}).borrow()
	def("first", 1, 1, func(vm *VM, a []Value) Value {
		xs := seq("first", a[0])
		if len(xs) == 0 {
			panic(rtErr("E-RT-EMPTY", "first of an empty collection"))
		}
		return share(xs[0])
	}).borrow()
	def("last", 1, 1, func(vm *VM, a []Value) Value {
		xs := seq("last", a[0])
		if len(xs) == 0 {
			panic(rtErr("E-RT-EMPTY", "last of an empty collection"))
		}
		return share(xs[len(xs)-1])
	}).borrow()
	def("slice", 3, 3, func(vm *VM, a []Value) Value {
		lo, hi := argInt("slice", a[1]), argInt("slice", a[2])
		if a[0].K() == KText {
			s := a[0].S()
			if a[0].N == int64(len(s)) {
				i, j := clampSlice(a[0].N, lo, hi)
				return vm.subText(s[i:j], true)
			}
			rs := []rune(s)
			i, j := clampSlice(int64(len(rs)), lo, hi)
			return Text(string(rs[i:j]))
		}
		xs := argList("slice", a[0]).items
		i, j := clampSlice(int64(len(xs)), lo, hi)
		return NewList(sharedCopy(xs[i:j]))
	}).borrow()
	def("take", 2, 2, func(vm *VM, a []Value) Value {
		xs := seq("take", a[0])
		_, j := clampSlice(int64(len(xs)), 0, argInt("take", a[1]))
		return NewList(sharedCopy(xs[:j]))
	}).borrow()
	def("drop", 2, 2, func(vm *VM, a []Value) Value {
		xs := seq("drop", a[0])
		i, _ := clampSlice(int64(len(xs)), argInt("drop", a[1]), int64(len(xs)))
		return NewList(sharedCopy(xs[i:]))
	}).borrow()
	def("reverse", 1, 1, func(vm *VM, a []Value) Value {
		if a[0].K() == KText {
			rs := []rune(a[0].S())
			for i, j := 0, len(rs)-1; i < j; i, j = i+1, j-1 {
				rs[i], rs[j] = rs[j], rs[i]
			}
			return Text(string(rs))
		}
		xs := seq("reverse", a[0])
		out := make([]Value, len(xs))
		for i, x := range xs {
			out[len(xs)-1-i] = share(x)
		}
		return NewList(out)
	}).borrow()
	for _, desc := range []bool{false, true} {
		name, byName := "sort", "sort_by"
		if desc {
			name, byName = "sort_desc", "sort_by_desc"
		}
		// Stable either way: elements with equal keys keep their original order. cmp calls compare(x, y)
		// in the order sort.SliceStable's less did, so a mixed-kind List fails on the same pair.
		cmp := func(x, y Value) int {
			if desc {
				return -compare(x, y)
			}
			return compare(x, y)
		}
		def(name, 1, 1, func(vm *VM, a []Value) Value {
			out := sharedCopy(seq(name, a[0]))
			slices.SortStableFunc(out, cmp)
			return NewList(out)
		}).borrow()
		def(byName, 2, 2, func(vm *VM, a []Value) Value {
			xs := sharedCopy(seq(byName, a[0]))
			f := argFn(byName, a[1])
			keys := make([]Value, len(xs))
			allInt := true
			for i, x := range xs {
				keys[i] = vm.call1(f, x)
				allInt = allInt && keys[i].IsInt()
			}
			if allInt {
				type keyed struct {
					k int64
					v Value
				}
				ps := make([]keyed, len(xs))
				for i, x := range xs {
					ps[i] = keyed{keys[i].N, x}
				}
				if desc {
					slices.SortStableFunc(ps, func(x, y keyed) int { return cmpInt(y.k, x.k) })
				} else {
					slices.SortStableFunc(ps, func(x, y keyed) int { return cmpInt(x.k, y.k) })
				}
				for i := range ps {
					xs[i] = ps[i].v
				}
				return NewList(xs)
			}
			type keyed struct{ k, v Value }
			ps := make([]keyed, len(xs))
			for i, x := range xs {
				ps[i] = keyed{keys[i], x}
			}
			slices.SortStableFunc(ps, func(x, y keyed) int { return cmp(x.k, y.k) })
			for i := range ps {
				xs[i] = ps[i].v
			}
			return NewList(xs)
		}).borrow()
	}
	def("map", 2, 2, func(vm *VM, a []Value) Value {
		xs := seq("map", a[0])
		f := argFn("map", a[1])
		lv, out := newListLen(len(xs))
		for i, x := range xs {
			out[i] = vm.call1(f, share(x))
		}
		return lv
	}).borrow()
	def("flat_map", 2, 2, func(vm *VM, a []Value) Value {
		f := argFn("flat_map", a[1])
		var out []Value
		for _, x := range seq("flat_map", a[0]) {
			out = append(out, sharedCopy(seq("flat_map", vm.call1(f, share(x))))...)
		}
		return NewList(out)
	}).borrow()
	def("filter", 2, 2, func(vm *VM, a []Value) Value {
		f := argFn("filter", a[1])
		var out []Value
		for _, x := range seq("filter", a[0]) {
			if truthy("filter", vm.call1(f, share(x))) {
				out = append(out, x)
			}
		}
		return NewList(out)
	}).borrow()
	def("fold", 3, 3, func(vm *VM, a []Value) Value {
		f := argFn("fold", a[2])
		acc := a[1]
		for _, x := range seq("fold", a[0]) {
			acc = vm.call2(f, acc, share(x))
		}
		return acc
	}).borrow()
	def("scan", 3, 3, func(vm *VM, a []Value) Value {
		f := argFn("scan", a[2])
		acc := a[1]
		xs := seq("scan", a[0])
		out := make([]Value, 0, len(xs)+1)
		out = append(out, acc)
		for _, x := range xs {
			acc = vm.call2(f, share(acc), share(x))
			out = append(out, acc)
		}
		return NewList(out)
	}).borrow()
	def("any", 2, 2, func(vm *VM, a []Value) Value {
		f := argFn("any", a[1])
		for _, x := range seq("any", a[0]) {
			if truthy("any", vm.call1(f, share(x))) {
				return Bool(true)
			}
		}
		return Bool(false)
	}).borrow()
	def("all", 2, 2, func(vm *VM, a []Value) Value {
		f := argFn("all", a[1])
		for _, x := range seq("all", a[0]) {
			if !truthy("all", vm.call1(f, share(x))) {
				return Bool(false)
			}
		}
		return Bool(true)
	}).borrow()
	def("count", 2, 2, func(vm *VM, a []Value) Value {
		if a[0].K() == KGrid {
			n := int64(0)
			gridScan(vm, "count", a[0].G(), a[1], func(int) { n++ })
			return Int(n)
		}
		f := argFn("count", a[1])
		n := int64(0)
		for _, x := range seq("count", a[0]) {
			if truthy("count", vm.call1(f, share(x))) {
				n++
			}
		}
		return Int(n)
	}).borrow()
	def("find", 2, 2, func(vm *VM, a []Value) Value {
		f := argFn("find", a[1])
		for _, x := range seq("find", a[0]) {
			if truthy("find", vm.call1(f, share(x))) {
				return some(share(x))
			}
		}
		return none()
	}).borrow()
	def("index_of", 2, 2, func(vm *VM, a []Value) Value {
		if a[0].K() == KText {
			i := strings.Index(a[0].S(), argText("index_of", a[1]))
			if i < 0 {
				return none()
			}
			return some(Int(int64(utf8.RuneCountInString(a[0].S()[:i]))))
		}
		for i, x := range seq("index_of", a[0]) {
			if equal(x, a[1]) {
				return some(Int(int64(i)))
			}
		}
		return none()
	}).borrow()
	def("sum", 1, 1, func(vm *VM, a []Value) Value {
		xs := seq("sum", a[0])
		if len(xs) > 0 && xs[0].IsFloat() {
			s := 0.0
			for _, x := range xs {
				if x.K() != KFloat {
					panic(typeErr("sum", "all Floats", x))
				}
				s += x.F()
			}
			return Float(s)
		}
		acc := Int(0)
		for _, x := range xs {
			acc = arith(OpAdd, acc, x)
		}
		return acc
	}).borrow()
	// The compiler calls __fsum for `sum` when the elements are Floats, so an empty list sums to 0.0.
	def("__fsum", 1, 1, func(vm *VM, a []Value) Value {
		s := 0.0
		for _, x := range seq("sum", a[0]) {
			if x.K() != KFloat {
				panic(typeErr("sum", "all Floats", x))
			}
			s += x.F()
		}
		return Float(s)
	}).borrow()
	// The compiler calls __qsum and __qproduct when the elements are Fracs, so an empty list gives a Frac.
	fracFold := func(name string, op Op, start int64) {
		def("__q"+name, 1, 1, func(vm *VM, a []Value) Value {
			acc := mkFrac(start, 1)
			for _, x := range seq(name, a[0]) {
				acc = arith(op, acc, x)
			}
			return acc
		}).borrow()
	}
	fracFold("sum", OpAdd, 0)
	fracFold("product", OpMul, 1)
	def("product", 1, 1, func(vm *VM, a []Value) Value {
		acc := Int(1)
		for _, x := range seq("product", a[0]) {
			acc = arith(OpMul, acc, x)
		}
		return acc
	}).borrow()
	minmax := func(name string, sign int) {
		def(name, 1, 2, func(vm *VM, a []Value) Value {
			if len(a) == 2 {
				if compare(a[1], a[0])*sign > 0 {
					return a[1]
				}
				return a[0]
			}
			xs := seq(name, a[0])
			if len(xs) == 0 {
				panic(rtErr("E-RT-EMPTY", "%s of an empty collection", name))
			}
			best := xs[0]
			for _, x := range xs[1:] {
				if compare(x, best)*sign > 0 {
					best = x
				}
			}
			return share(best)
		}).borrow()
		def(name+"_by", 2, 2, func(vm *VM, a []Value) Value {
			xs := seq(name+"_by", a[0])
			if len(xs) == 0 {
				panic(rtErr("E-RT-EMPTY", "%s_by of an empty collection", name))
			}
			f := argFn(name+"_by", a[1])
			best, bk := xs[0], vm.call1(f, share(xs[0]))
			for _, x := range xs[1:] {
				k := vm.call1(f, share(x))
				if compare(k, bk)*sign > 0 {
					best, bk = x, k
				}
			}
			return share(best)
		}).borrow()
	}
	minmax("min", -1)
	minmax("max", 1)
	def("zip", 2, 2, func(vm *VM, a []Value) Value {
		xs, ys := seq("zip", a[0]), seq("zip", a[1])
		n := min(len(xs), len(ys))
		out := make([]Value, n)
		for i := 0; i < n; i++ {
			out[i] = pair(share(xs[i]), share(ys[i]))
		}
		return NewList(out)
	}).borrow()
	def("enumerate", 1, 1, func(vm *VM, a []Value) Value {
		xs := seq("enumerate", a[0])
		lv, out := newListLen(len(xs))
		for i, x := range xs {
			out[i] = pair(Int(int64(i)), share(x))
		}
		return lv
	}).borrow()
	def("to_list", 1, 1, func(vm *VM, a []Value) Value {
		return NewList(sharedCopy(seq("to_list", a[0])))
	}).borrow()
	def("flatten", 1, 1, func(vm *VM, a []Value) Value {
		var out []Value
		for _, x := range seq("flatten", a[0]) {
			out = append(out, sharedCopy(seq("flatten", x))...)
		}
		return NewList(out)
	}).borrow()
	def("unique", 1, 1, func(vm *VM, a []Value) Value {
		s := NewSet()
		var out []Value
		for _, x := range seq("unique", a[0]) {
			if s.add(x) {
				out = append(out, x)
			}
		}
		return NewList(out)
	}).borrow()
	def("windows", 2, 2, func(vm *VM, a []Value) Value {
		xs := seq("windows", a[0])
		n := int(argInt("windows", a[1]))
		if n <= 0 {
			panic(rtErr("E-RT-ARG", "windows size must be positive"))
		}
		var out []Value
		for i := 0; i+n <= len(xs); i++ {
			out = append(out, NewList(sharedCopy(xs[i:i+n])))
		}
		return NewList(out)
	}).borrow()
	def("pairs", 1, 1, func(vm *VM, a []Value) Value {
		xs := seq("pairs", a[0])
		n := len(xs)
		if n > 1 && n/2*(n-1) > 100_000_000 {
			panic(rtErr("E-RT-RANGE", "pairs: %d elements make too many pairs to materialize", n))
		}
		var out []Value
		if n > 1 {
			out = make([]Value, 0, n*(n-1)/2)
		}
		for i := 0; i < n; i++ {
			for j := i + 1; j < n; j++ {
				out = append(out, pair(share(xs[i]), share(xs[j])))
			}
		}
		return NewList(out)
	}).borrow()
	def("chunks", 2, 2, func(vm *VM, a []Value) Value {
		xs := seq("chunks", a[0])
		n := int(argInt("chunks", a[1]))
		if n <= 0 {
			panic(rtErr("E-RT-ARG", "chunks size must be positive"))
		}
		var out []Value
		for i := 0; i < len(xs); i += n {
			out = append(out, NewList(sharedCopy(xs[i:min(i+n, len(xs))])))
		}
		return NewList(out)
	}).borrow()
	def("transpose", 1, 1, func(vm *VM, a []Value) Value {
		rows := seq("transpose", a[0])
		if len(rows) == 0 {
			return NewList(nil)
		}
		w := len(seq("transpose", rows[0]))
		out := make([]Value, w)
		for c := 0; c < w; c++ {
			col := make([]Value, len(rows))
			for r, row := range rows {
				items := seq("transpose", row)
				if len(items) != w {
					panic(rtErr("E-RT-ARG", "transpose needs rows of equal length"))
				}
				col[r] = share(items[c])
			}
			out[c] = NewList(col)
		}
		return NewList(out)
	}).borrow()
	// bfs maps every state reachable from a[0] to its distance in steps, in the order a breadth-first
	// search reaches them; a third argument stops after that many steps.
	def("bfs", 2, 3, func(vm *VM, a []Value) Value {
		m := NewMap()
		m.set(a[0], Int(0))
		return bfsFrom(vm, m, a)
	})
	// The compiler calls __bfs_many for `bfs(starts, next)`, when the first argument is a List or Set of
	// states: every start is at distance 0.
	def("__bfs_many", 2, 3, func(vm *VM, a []Value) Value {
		m := NewMap()
		for _, s := range seq("bfs", a[0]) {
			m.set(s, Int(0))
		}
		return bfsFrom(vm, m, a)
	})
	// shortest is the fewest steps from a[0] to a state where a[2](state), or that equals a[2], as an
	// Option; a fourth argument, a lower bound on the steps left, makes the search A*.
	def("shortest", 3, 4, func(vm *VM, a []Value) Value {
		return shortestFrom(vm, []Value{a[0]}, a)
	})
	// The compiler calls __shortest_many when the first argument is a List or Set of states, as for bfs.
	def("__shortest_many", 3, 4, func(vm *VM, a []Value) Value {
		return shortestFrom(vm, seq("shortest", a[0]), a)
	})
	// dijkstra maps every state reachable from a[0] to its cheapest cost, where a[1](state) gives
	// (state, cost) Pairs, in the order the search settles them; a third argument (a done test or goal
	// state) returns the cheapest cost to a done state as an Option, and a fourth, a lower bound on
	// the cost left, makes it A*.
	def("dijkstra", 2, 4, func(vm *VM, a []Value) Value {
		return bestFirst(vm, "dijkstra", []Value{a[0]}, a, true)
	})
	// The compiler calls __dijkstra_many when the first argument is a List or Set of states, as for bfs.
	def("__dijkstra_many", 2, 4, func(vm *VM, a []Value) Value {
		return bestFirst(vm, "dijkstra", seq("dijkstra", a[0]), a, true)
	})
	def("counts", 1, 1, func(vm *VM, a []Value) Value {
		m := NewMap()
		for _, x := range seq("counts", a[0]) {
			v, ok := m.get(x)
			if !ok {
				v = Int(0)
			}
			m.set(x, Int(v.N+1))
		}
		return mapVal(m)
	}).borrow()
	def("range", 2, 3, func(vm *VM, a []Value) Value {
		lo, hi := argInt("range", a[0]), argInt("range", a[1])
		step := int64(1)
		if len(a) == 3 {
			step = argInt("range", a[2])
		}
		if step == 0 {
			panic(rtErr("E-RT-ARG", "range step is 0"))
		}
		var out []Value
		for i := lo; (step > 0 && i < hi) || (step < 0 && i > hi); i += step {
			out = append(out, Int(i))
		}
		return NewList(out)
	})
	// Mutating list operations.
	def("push", 2, 3, func(vm *VM, a []Value) Value {
		switch a[0].K() {
		case KList:
			if len(a) != 2 {
				panic(rtErr("E-RT-ARITY", "push on a List takes one value"))
			}
			l := a[0].L()
			l.items = append(l.items, a[1])
		case KHeap:
			if len(a) != 3 {
				panic(rtErr("E-RT-ARITY", "push on a Heap takes a priority and a value"))
			}
			a[0].H().push(a[1], a[2])
		default:
			panic(typeErr("push", "a List or Heap", a[0]))
		}
		return Unit
	}).mut()
	def("pop", 1, 1, func(vm *VM, a []Value) Value {
		switch a[0].K() {
		case KList:
			l := a[0].L()
			if len(l.items) == 0 {
				panic(rtErr("E-RT-EMPTY", "pop from an empty list"))
			}
			v := l.items[len(l.items)-1]
			l.items = l.items[:len(l.items)-1]
			return v
		case KHeap:
			return pair(heapPop(a[0].H()))
		}
		panic(typeErr("pop", "a List or Heap", a[0]))
	}).mut()
	def("extend", 2, 2, func(vm *VM, a []Value) Value {
		l := argList("extend", a[0])
		l.items = append(l.items, sharedCopy(seq("extend", a[1]))...)
		return Unit
	}).mut()
	def("swap", 3, 3, func(vm *VM, a []Value) Value {
		l := argList("swap", a[0])
		i, j := listIndex(l, a[1]), listIndex(l, a[2])
		l.items[i], l.items[j] = l.items[j], l.items[i]
		return Unit
	}).mut()
	def("sort_in_place", 1, 1, func(vm *VM, a []Value) Value {
		l := argList("sort_in_place", a[0])
		slices.SortStableFunc(l.items, compare)
		return Unit
	}).mut()
	def("__set_index", 3, 3, func(vm *VM, a []Value) Value {
		switch a[0].K() {
		case KList:
			l := a[0].L()
			l.items[listIndex(l, a[1])] = a[2]
		case KMap:
			a[0].M().set(a[1], a[2])
		case KGrid:
			g := a[0].G()
			g.cells[gridIndex(g, a[1])] = a[2]
		default:
			panic(rtErr("E-RT-TYPE", "cannot assign into %s by index", Show(a[0])))
		}
		return Unit
	}).mut()
}

// gridScan calls hit with the index of every cell of g that equals x, or for which x returns true
// when it is a function, in reading order.
func gridScan(vm *VM, fn string, g *GridObj, x Value, hit func(i int)) {
	if x.K() == KFunc {
		for i, v := range g.cells {
			if truthy(fn, vm.call1(x, share(v))) {
				hit(i)
			}
		}
		return
	}
	if x.K() == KText && x.N == 1 && x.S()[0] < utf8.RuneSelf { // a character: compare pointers first
		for i, v := range g.cells {
			if v.p == x.p || v.K() == KText && textEq(v, x) {
				hit(i)
			}
		}
		return
	}
	for i, v := range g.cells {
		if equal(v, x) {
			hit(i)
		}
	}
}

// Offsets of the neighbors of a cell, in reading order: the four that share a side, then all eight.
var (
	sides   = [][2]int64{{-1, 0}, {0, -1}, {0, 1}, {1, 0}}
	around8 = [][2]int64{{-1, -1}, {-1, 0}, {-1, 1}, {0, -1}, {0, 1}, {1, -1}, {1, 0}, {1, 1}}
)

func registerGrid() {
	def("grid", 1, 3, func(vm *VM, a []Value) Value {
		switch {
		case len(a) == 3:
			r, c := argInt("grid", a[0]), argInt("grid", a[1])
			if r < 0 || c < 0 || r*c > 1<<31 {
				panic(rtErr("E-RT-ARG", "grid(%d, %d, x): rows and columns must be from 0 to 2^31 cells", r, c))
			}
			cells := make([]Value, r*c)
			x := share(a[2])
			for i := range cells {
				cells[i] = x
			}
			return gridVal(&GridObj{rows: int(r), cols: int(c), cells: cells})
		case len(a) == 2:
			panic(rtErr("E-RT-ARITY", "grid takes a Text, a List of rows, or (rows, cols, value)"))
		case a[0].K() == KText:
			// Rows end at "\n" or "\r\n", and a final line break ends the last row, as `lines` reads them.
			s := a[0].S()
			g := &GridObj{cells: make([]Value, 0, len(s))}
			n := 0 // cells in the current row
			endRow := func() {
				if g.rows == 0 {
					g.cols = n
				} else if n != g.cols {
					panic(rtErr("E-RT-ARG", "grid rows must have one length: row %d has %d cells, row 0 has %d",
						g.rows, n, g.cols))
				}
				g.rows++
				n = 0
			}
			for i := 0; i < len(s); {
				ch := s[i]
				switch {
				case ch == '\n':
					endRow()
					i++
					continue
				case ch == '\r' && i+1 < len(s) && s[i+1] == '\n':
					i++
					continue
				case ch < utf8.RuneSelf:
					g.cells = append(g.cells, asciiText[ch])
					i++
				default:
					r, size := utf8.DecodeRuneInString(s[i:])
					g.cells = append(g.cells, runeText(r))
					i += size
				}
				n++
			}
			if n > 0 {
				endRow()
			}
			return gridVal(g)
		}
		rows := argList("grid", a[0]).items
		g := &GridObj{rows: len(rows)}
		for r, row := range rows {
			var items []Value
			if row.K() == KText {
				// A Text row is one cell per character, as grid(text) reads a line.
				for _, ch := range row.S() {
					if ch < utf8.RuneSelf {
						items = append(items, asciiText[ch])
					} else {
						items = append(items, runeText(ch))
					}
				}
			} else {
				items = argList("grid", row).items
			}
			if r == 0 {
				g.cols = len(items)
				g.cells = make([]Value, 0, len(rows)*len(items))
			} else if len(items) != g.cols {
				panic(rtErr("E-RT-ARG", "grid rows must have one length: row %d has %d cells, row 0 has %d", r,
					len(items), g.cols))
			}
			for _, x := range items {
				g.cells = append(g.cells, share(x))
			}
		}
		return gridVal(g)
	})
	argGrid := func(fn string, v Value) *GridObj {
		if v.K() != KGrid {
			panic(typeErr(fn, "a Grid", v))
		}
		return v.G()
	}
	def("rows", 1, 1, func(vm *VM, a []Value) Value { return Int(int64(argGrid("rows", a[0]).rows)) }).borrow()
	def("cols", 1, 1, func(vm *VM, a []Value) Value { return Int(int64(argGrid("cols", a[0]).cols)) }).borrow()
	def("positions", 2, 2, func(vm *VM, a []Value) Value {
		g := argGrid("positions", a[0])
		var out []Value
		gridScan(vm, "positions", g, a[1], func(i int) { out = append(out, mkPos(int64(i/g.cols), int64(i%g.cols))) })
		return NewList(out)
	}).borrow()
	near := func(name string, offs [][2]int64) {
		def(name, 2, 2, func(vm *VM, a []Value) Value {
			g := argGrid(name, a[0])
			r, c := posOf(name, a[1])
			out := make([]Value, 0, len(offs))
			for _, d := range offs {
				if g.at(r+d[0], c+d[1]) >= 0 {
					out = append(out, mkPos(r+d[0], c+d[1]))
				}
			}
			return NewList(out)
		}).borrow()
	}
	near("neighbors", sides)
	near("neighbors8", around8)
}

func registerCollections() {
	def("empty_map", 0, 1, func(vm *VM, a []Value) Value {
		m := NewMap()
		if len(a) == 1 {
			d := share(a[0])
			m.dflt = &d
		}
		return mapVal(m)
	})
	def("empty_set", 0, 0, func(vm *VM, a []Value) Value { return setVal(NewSet()) })
	def("empty_heap", 0, 0, func(vm *VM, a []Value) Value { return heapVal(newHeap()) })
	def("set_of", 1, 1, func(vm *VM, a []Value) Value {
		s := NewSet()
		if a[0].K() == KText {
			for _, r := range a[0].S() {
				s.add(runeText(r))
			}
		} else {
			for _, x := range seq("set_of", a[0]) {
				s.add(x)
			}
		}
		return setVal(s)
	}).borrow()
	def("map_of", 1, 1, func(vm *VM, a []Value) Value {
		m := NewMap()
		for _, x := range seq("map_of", a[0]) {
			if x.K() != KData || x.ctor().Name != "Pair" {
				panic(typeErr("map_of", "a List of Pair", x))
			}
			m.set(x.field(0), share(x.field(1)))
		}
		return mapVal(m)
	}).borrow()
	def("keys", 1, 1, func(vm *VM, a []Value) Value {
		if a[0].K() != KMap {
			panic(typeErr("keys", "a Map", a[0]))
		}
		return NewList(sharedCopy(a[0].M().live()))
	}).borrow()
	def("values", 1, 1, func(vm *VM, a []Value) Value {
		if a[0].K() != KMap {
			panic(typeErr("values", "a Map", a[0]))
		}
		return NewList(sharedCopy(a[0].M().liveVals()))
	}).borrow()
	def("entries", 1, 1, func(vm *VM, a []Value) Value {
		if a[0].K() != KMap {
			panic(typeErr("entries", "a Map", a[0]))
		}
		m := a[0].M()
		keys, vals := m.live(), m.liveVals()
		out := make([]Value, len(keys))
		for i := range keys {
			out[i] = pair(keys[i], share(vals[i]))
		}
		return NewList(out)
	}).borrow()
	setOp := func(name string, keep func(inA, inB bool) bool) {
		def(name, 2, 2, func(vm *VM, a []Value) Value {
			if a[0].K() != KSet || a[1].K() != KSet {
				panic(rtErr("E-RT-TYPE", "%s expects two Sets, got %s and %s", name, a[0].K(), a[1].K()))
			}
			x, y := a[0].St(), a[1].St()
			out := NewSet()
			for _, v := range x.live() {
				if keep(true, y.has(v)) {
					out.add(v)
				}
			}
			for _, v := range y.live() {
				if keep(x.has(v), true) {
					out.add(v)
				}
			}
			return setVal(out)
		}).borrow()
	}
	setOp("union", func(inA, inB bool) bool { return true })
	setOp("intersect", func(inA, inB bool) bool { return inA && inB })
	setOp("difference", func(inA, inB bool) bool { return inA && !inB })
	def("add", 2, 2, func(vm *VM, a []Value) Value {
		if a[0].K() != KSet {
			panic(typeErr("add", "a Set (use push for lists, m[k] = v for maps)", a[0]))
		}
		return Bool(a[0].St().add(a[1]))
	}).mut()
	def("remove", 2, 2, func(vm *VM, a []Value) Value {
		switch a[0].K() {
		case KSet:
			return Bool(a[0].St().remove(a[1]))
		case KMap:
			return Bool(a[0].M().remove(a[1]))
		}
		panic(typeErr("remove", "a Set or Map", a[0]))
	}).mut()
	def("clear", 1, 1, func(vm *VM, a []Value) Value {
		switch a[0].K() {
		case KList:
			a[0].L().items = nil
		case KMap:
			*a[0].M() = *NewMap()
		case KSet:
			*a[0].St() = *NewSet()
		case KHeap:
			h := a[0].H()
			h.items, h.others = nil, 0
		default:
			panic(typeErr("clear", "a collection", a[0]))
		}
		return Unit
	}).mut()
	// retain calls back into the VM, which may write over a (it sits above the stack top; see mutate),
	// so it reads a first. It decides every element before dropping any, then compacts in one pass.
	def("retain", 2, 2, func(vm *VM, a []Value) Value {
		t, f := a[0], argFn("retain", a[1])
		switch t.K() {
		case KList:
			l := t.L()
			keep := make([]bool, len(l.items))
			for i, x := range l.items {
				keep[i] = truthy("retain", vm.call1(f, share(x)))
			}
			l.items = keepWhere(l.items, keep)
		case KMap:
			m := t.M()
			keep := make([]bool, len(m.keys))
			for i := range m.keys {
				keep[i] = m.isLive(i) && truthy("retain", vm.call2(f, share(m.keys[i]), share(m.vals[i])))
			}
			m.keepWhere(keep)
		case KSet:
			s := t.St()
			keep := make([]bool, len(s.items))
			for i, x := range s.items {
				keep[i] = !s.holes.isDead(i) && truthy("retain", vm.call1(f, share(x)))
			}
			s.keepWhere(keep)
		default:
			panic(typeErr("retain", "a List, Set or Map", t))
		}
		return Unit
	}).mut()
}

func registerMath() {
	def("frac", 1, 2, func(vm *VM, a []Value) Value {
		d := int64(1)
		if len(a) == 2 {
			d = argInt("frac", a[1])
		}
		return newFrac(argInt("frac", a[0]), d)
	})
	def("num", 1, 1, func(vm *VM, a []Value) Value { return Int(argFrac("num", a[0]).n) })
	def("den", 1, 1, func(vm *VM, a []Value) Value { return Int(argFrac("den", a[0]).d) })
	def("is_int", 1, 1, func(vm *VM, a []Value) Value { return Bool(argFrac("is_int", a[0]).d == 1) })
	def("abs", 1, 1, func(vm *VM, a []Value) Value {
		if a[0].IsFloat() {
			return Float(math.Abs(a[0].F()))
		}
		if a[0].K() == KFrac {
			if f := a[0].fr(); f.n < 0 {
				return fracNeg(a[0])
			}
			return a[0]
		}
		n := argInt("abs", a[0])
		if n == math.MinInt64 {
			panic(rtErr("E-RT-OVERFLOW", "abs overflows"))
		}
		if n < 0 {
			n = -n
		}
		return Int(n)
	})
	def("sign", 1, 1, func(vm *VM, a []Value) Value {
		var n int64
		if a[0].K() == KFrac {
			n = a[0].fr().n
		} else {
			n = argInt("sign", a[0])
		}
		switch {
		case n > 0:
			return Int(1)
		case n < 0:
			return Int(-1)
		}
		return Int(0)
	})
	def("pow", 2, 2, func(vm *VM, a []Value) Value {
		if a[0].IsFloat() {
			return Float(math.Pow(a[0].F(), a[1].F()))
		}
		b, e := argInt("pow", a[0]), argInt("pow", a[1])
		if e < 0 {
			panic(rtErr("E-RT-ARG", "pow with a negative exponent; use Floats"))
		}
		r := int64(1)
		for ; e > 0; e-- {
			r = mulChecked(r, b)
		}
		return Int(r)
	})
	gcd := func(x, y int64) int64 {
		if x < 0 {
			x = -x
		}
		if y < 0 {
			y = -y
		}
		for y != 0 {
			x, y = y, x%y
		}
		return x
	}
	base := func(fn string, v Value) int {
		b := argInt(fn, v)
		if b < 2 || b > 36 {
			panic(rtErr("E-RT-ARG", "%s: base must be 2 to 36, got %d", fn, b))
		}
		return int(b)
	}
	def("to_base", 2, 2, func(vm *VM, a []Value) Value {
		return intText(argInt("to_base", a[0]), base("to_base", a[1]))
	})
	def("from_base", 2, 2, func(vm *VM, a []Value) Value {
		s := strings.TrimSpace(argText("from_base", a[0]))
		b := base("from_base", a[1])
		n, err := strconv.ParseInt(strings.TrimPrefix(s, "+"), b, 64)
		if err != nil {
			panic(rtErr("E-RT-PARSE", "from_base: %q is not an integer in base %d", s, b))
		}
		return Int(n)
	})
	def("div_ceil", 2, 2, func(vm *VM, a []Value) Value {
		x, y := argInt("div_ceil", a[0]), argInt("div_ceil", a[1])
		if y == 0 {
			panic(rtErr("E-RT-DIV-ZERO", "division by zero: div_ceil(%d, 0)", x))
		}
		if x == math.MinInt64 && y == -1 {
			overflow("/", x, y)
		}
		q := x / y
		if x%y != 0 && (x < 0) == (y < 0) {
			q++
		}
		return Int(q)
	})
	def("gcd", 2, 2, func(vm *VM, a []Value) Value { return Int(gcd(argInt("gcd", a[0]), argInt("gcd", a[1]))) })
	def("lcm", 2, 2, func(vm *VM, a []Value) Value {
		x, y := argInt("lcm", a[0]), argInt("lcm", a[1])
		if x == 0 || y == 0 {
			return Int(0)
		}
		r := mulChecked(x/gcd(x, y), y)
		if r < 0 {
			r = -r
		}
		return Int(r)
	})
	def("sqrt", 1, 1, func(vm *VM, a []Value) Value {
		if a[0].IsInt() {
			return Float(math.Sqrt(float64(a[0].N)))
		}
		if a[0].K() != KFloat {
			panic(typeErr("sqrt", "a Float", a[0]))
		}
		return Float(math.Sqrt(a[0].F()))
	})
	def("bit_count", 1, 1, func(vm *VM, a []Value) Value {
		return Int(int64(bits.OnesCount64(uint64(argInt("bit_count", a[0])))))
	})
	def("trailing_zeros", 1, 1, func(vm *VM, a []Value) Value {
		return Int(int64(bits.TrailingZeros64(uint64(argInt("trailing_zeros", a[0])))))
	})
	def("isqrt", 1, 1, func(vm *VM, a []Value) Value {
		n := argInt("isqrt", a[0])
		if n < 0 {
			panic(rtErr("E-RT-ARG", "isqrt of a negative number"))
		}
		r := int64(math.Sqrt(float64(n)))
		for r*r > n {
			r--
		}
		for (r+1)*(r+1) <= n {
			r++
		}
		return Int(r)
	})
	toInt := func(name string, f func(float64) float64, q func(n, d int64) int64) {
		def(name, 1, 1, func(vm *VM, a []Value) Value {
			if a[0].IsInt() {
				return a[0]
			}
			if a[0].K() == KFrac {
				return Int(q(a[0].fr().n, a[0].fr().d))
			}
			if a[0].K() != KFloat {
				panic(typeErr(name, "a Float", a[0]))
			}
			r := f(a[0].F())
			if math.IsNaN(r) || r > math.MaxInt64 || r < math.MinInt64 {
				panic(rtErr("E-RT-OVERFLOW", "%s(%v) does not fit in Int", name, a[0].F()))
			}
			return Int(int64(r))
		})
	}
	toInt("floor", math.Floor, fracFloor)
	toInt("ceil", math.Ceil, fracCeil)
	toInt("round", math.Round, fracRound)
	toInt("trunc", math.Trunc, func(n, d int64) int64 { return n / d })
}

// shortestFrom searches from starts for the fewest steps to a done state. Without a bound (a[3]) it is
// breadth-first and tests each state as it is first reached. With one it is A* over unit steps (see
// bestFirst).
func shortestFrom(vm *VM, starts []Value, a []Value) Value {
	if len(a) == 4 {
		return bestFirst(vm, "shortest", starts, a, false)
	}
	next, done := argFn("shortest", a[1]), doneTest(vm, "shortest", a[2])
	var idx keyIndex
	var keys []Value
	for _, s := range starts {
		if _, seen := idx.getOrPut(s, len(keys), keys); !seen {
			keys = append(keys, share(s))
			if done(s) {
				return some(Int(0))
			}
		}
	}
	for d, lo := int64(1), 0; lo < len(keys); d++ {
		hi := len(keys)
		for i := lo; i < hi; i++ {
			for _, y := range seq("shortest", vm.call1(next, share(keys[i]))) {
				if _, seen := idx.getOrPut(y, len(keys), keys); !seen {
					keys = append(keys, share(y))
					if done(y) {
						return some(Int(d))
					}
				}
			}
		}
		lo = hi
	}
	return none()
}

// doneTest is the third argument of `shortest` or `dijkstra` as a test of a state: the function
// itself, or equality with the goal state it is.
func doneTest(vm *VM, name string, goal Value) func(Value) bool {
	if goal.K() == KFunc {
		return func(s Value) bool { return argBool(name, vm.call1(goal, share(s))) }
	}
	return func(s Value) bool { return equal(s, goal) }
}

// bestFirst is `dijkstra` (weighted: next gives (state, cost) Pairs) and the A* form of `shortest`
// (unit steps). It takes states from the queue by g + h, then the larger g, then the first pushed,
// and pushes a state again when a cheaper path reaches it. With a done test (a[2]) it returns the
// cost of the first done state taken, as an Option; without one, every reachable state's cost, in
// the order they are taken (each once: costs are never negative and there is no h).
func bestFirst(vm *VM, name string, starts []Value, a []Value, weighted bool) Value {
	next := argFn(name, a[1])
	var done func(Value) bool
	if len(a) >= 3 {
		done = doneTest(vm, name, a[2])
	}
	var h Value
	if len(a) == 4 {
		h = argFn(name, a[3])
	}
	var idx keyIndex
	var dense []int32 // an Int state n in 0..denseStates has its position + 1 at dense[n]
	var keys []Value
	var g, hv []int64
	var q astarQueue
	add := func(s Value, gs int64) {
		var i int
		var seen bool
		if n := s.N; s.IsInt() && n >= 0 && n < denseStates {
			if int(n) >= len(dense) {
				dense = append(dense, make([]int32, max(64, 2*int(n)+2-len(dense)))...)
			}
			i, seen = int(dense[n])-1, dense[n] != 0
			if !seen {
				dense[n] = int32(len(keys) + 1)
			}
		} else {
			i, seen = idx.getOrPut(s, len(keys), keys)
		}
		switch {
		case !seen:
			i = len(keys)
			keys = append(keys, share(s))
			hs := int64(0)
			if len(a) == 4 {
				if hs = argInt(name, vm.call1(h, share(s))); hs < 0 {
					panic(rtErr("E-RT-ARG", "%s: h is negative (%d)", name, hs))
				}
			}
			g, hv = append(g, gs), append(hv, hs)
		case gs < g[i]:
			g[i] = gs
		default:
			return
		}
		q.push(astarItem{f: gs + hv[i], g: gs, seq: q.pushed, i: i})
	}
	for _, s := range starts {
		add(s, 0)
	}
	var order []int
	for len(q.items) > 0 {
		it := q.pop()
		if it.g > g[it.i] {
			continue
		}
		s := keys[it.i]
		if done == nil {
			order = append(order, it.i)
		} else if done(s) {
			if hv[it.i] != 0 {
				panic(rtErr("E-RT-ARG", "%s: h is %d at a done state, where 0 steps are left", name, hv[it.i]))
			}
			return some(Int(it.g))
		}
		for _, y := range seq(name, vm.call1(next, share(s))) {
			if !weighted {
				add(y, it.g+1)
				continue
			}
			if y.K() != KData || y.tag() != pairID {
				panic(typeErr(name, "a Pair", y))
			}
			c := argInt(name, y.field(1))
			if c < 0 {
				panic(rtErr("E-RT-ARG", "%s: a step cost is negative (%d)", name, c))
			}
			add(y.field(0), addInt(it.g, c))
		}
	}
	if done != nil {
		return none()
	}
	m := NewMap()
	m.keys, m.vals = make([]Value, 0, len(order)), make([]Value, 0, len(order))
	for _, i := range order {
		m.set(keys[i], Int(g[i]))
	}
	return mapVal(m)
}

// denseStates bounds the Int states that bestFirst finds by their value rather than by hashing.
const denseStates = 1 << 20

// astarItem is one entry of shortest's queue: state i, reached in g steps, with f = g + h.
type astarItem struct {
	f, g int64
	seq  int
	i    int
}

// astarQueue is a binary min-heap of astarItem: smallest f, then largest g, then first pushed.
type astarQueue struct {
	items  []astarItem
	pushed int
}

func (a astarItem) before(b astarItem) bool {
	if a.f != b.f {
		return a.f < b.f
	}
	if a.g != b.g {
		return a.g > b.g
	}
	return a.seq < b.seq
}

func (q *astarQueue) push(it astarItem) {
	q.pushed++
	q.items = append(q.items, it)
	for j := len(q.items) - 1; j > 0; {
		p := (j - 1) / 2
		if !q.items[j].before(q.items[p]) {
			break
		}
		q.items[j], q.items[p] = q.items[p], q.items[j]
		j = p
	}
}

func (q *astarQueue) pop() astarItem {
	top := q.items[0]
	n := len(q.items) - 1
	q.items[0] = q.items[n]
	q.items = q.items[:n]
	for j := 0; ; {
		c := 2*j + 1
		if c >= n {
			break
		}
		if c+1 < n && q.items[c+1].before(q.items[c]) {
			c++
		}
		if !q.items[c].before(q.items[j]) {
			break
		}
		q.items[j], q.items[c] = q.items[c], q.items[j]
		j = c
	}
	return top
}

// bfsFrom runs a breadth-first search from the states already in m (at distance 0), calling a[1] for
// each state's neighbours and stopping after a[2] steps if given. The map's keys after `lo` are the
// frontier, so no separate queue is kept.
func bfsFrom(vm *VM, m *MapObj, a []Value) Value {
	f := argFn("bfs", a[1])
	limit := int64(-1)
	if len(a) == 3 {
		if limit = argInt("bfs", a[2]); limit < 0 {
			panic(rtErr("E-RT-ARG", "bfs: the step limit is negative (%d)", limit))
		}
	}
	for d, lo := int64(1), 0; lo < len(m.keys) && (limit < 0 || d <= limit); d++ {
		hi := len(m.keys)
		for i := lo; i < hi; i++ {
			for _, y := range seq("bfs", vm.call1(f, share(m.keys[i]))) {
				if _, seen := m.idx.getOrPut(y, len(m.keys), m.keys); !seen {
					m.keys = append(m.keys, share(y))
					m.vals = append(m.vals, Int(d))
				}
			}
		}
		lo = hi
	}
	return mapVal(m)
}
