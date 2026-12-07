package lang

import (
	"fmt"
	"math"
	"sort"
	"strconv"
	"strings"
	"unicode/utf8"
)

type Kind uint8

const (
	KUnit Kind = iota
	KBool
	KInt
	KFloat
	KText
	KList
	KMap
	KSet
	KHeap
	KRange
	KData // record or union variant
	KFunc // user function, closure or builtin
)

var kindNames = [...]string{"Unit", "Bool", "Int", "Float", "Text", "List", "Map", "Set", "Heap", "Range",
	"Data", "Fn"}

func (k Kind) String() string { return kindNames[k] }

// Value is a tagged union. Scalars live in N; everything else in O.
type Value struct {
	K Kind
	N int64
	O any
}

var Unit = Value{K: KUnit}

func Int(n int64) Value { return Value{K: KInt, N: n} }
func Bool(b bool) Value {
	if b {
		return Value{K: KBool, N: 1}
	}
	return Value{K: KBool}
}
func Float(f float64) Value { return Value{K: KFloat, N: int64(math.Float64bits(f))} }

// Text values carry their length in code points in N, so `length` is O(1) and ASCII text
// (N == len(s)) can be sliced by byte. One-character ASCII texts are shared values, made once.
func Text(s string) Value {
	if len(s) == 1 && s[0] < utf8.RuneSelf {
		return asciiText[s[0]]
	}
	return Value{K: KText, N: int64(utf8.RuneCountInString(s)), O: s}
}

// runeText is the one-character text r.
func runeText(r rune) Value {
	if r < utf8.RuneSelf {
		return asciiText[r]
	}
	return Value{K: KText, N: 1, O: string(r)}
}

var asciiText = func() (t [utf8.RuneSelf]Value) {
	for i := range t {
		t[i] = Value{K: KText, N: 1, O: string(rune(i))}
	}
	return
}()

func (v Value) F() float64   { return math.Float64frombits(uint64(v.N)) }
func (v Value) S() string    { return v.O.(string) }
func (v Value) B() bool      { return v.N != 0 }
func (v Value) L() *ListObj  { return v.O.(*ListObj) }
func (v Value) M() *MapObj   { return v.O.(*MapObj) }
func (v Value) St() *SetObj  { return v.O.(*SetObj) }
func (v Value) D() *DataObj  { return v.O.(*DataObj) }
func (v Value) H() *HeapObj  { return v.O.(*HeapObj) }
func (v Value) R() *RangeObj { return v.O.(*RangeObj) }

// Collections have value semantics. An unfrozen collection has exactly one owner (a var slot or an
// unfrozen parent), so it may be mutated in place. Any read that lets a collection escape freezes it;
// a later mutation through a var then copies it first (copy on write).

type ListObj struct {
	frozen bool
	items  []Value
}

type MapObj struct {
	frozen bool
	keys   []Value
	vals   []Value
	idx    map[hkey]int
}

type SetObj struct {
	frozen bool
	items  []Value
	idx    map[hkey]int
}

type HeapObj struct {
	frozen bool
	prios  []Value
	vals   []Value
}

type RangeObj struct {
	lo, hi int64 // half-open
}

type DataObj struct {
	ctor   *CtorInfo
	fields []Value
	small  [2]Value // backs fields for up to two, so Some(x) or a Point is one allocation
}

// newData makes a constructor value with n zero fields for the caller to fill.
func newData(ctor *CtorInfo, n int) *DataObj {
	d := &DataObj{ctor: ctor}
	if n <= len(d.small) {
		d.fields = d.small[:n]
	} else {
		d.fields = make([]Value, n)
	}
	return d
}

type CtorInfo struct {
	ID       int
	Type     string
	Name     string
	Fields   []string // empty string for positional fields
	IsRecord bool
	Siblings []string // all constructors of the union, for exhaustiveness
}

func NewList(items []Value) Value { return Value{K: KList, O: &ListObj{items: items}} }
func NewMap() *MapObj             { return &MapObj{idx: map[hkey]int{}} }
func NewSet() *SetObj             { return &SetObj{idx: map[hkey]int{}} }

// share marks v as reachable from more than one place. Call it on every value copied out of a
// container or a var.
func share(v Value) Value {
	switch o := v.O.(type) {
	case *ListObj:
		o.frozen = true
	case *MapObj:
		o.frozen = true
	case *SetObj:
		o.frozen = true
	case *HeapObj:
		o.frozen = true
	}
	return v
}

func isFrozen(v Value) bool {
	switch o := v.O.(type) {
	case *ListObj:
		return o.frozen
	case *MapObj:
		return o.frozen
	case *SetObj:
		return o.frozen
	case *HeapObj:
		return o.frozen
	}
	return false
}

// cloneShallow copies a frozen collection so the copy can be mutated. Children become shared.
func cloneShallow(v Value) Value {
	switch o := v.O.(type) {
	case *ListObj:
		items := make([]Value, len(o.items), len(o.items)+1)
		for i, x := range o.items {
			items[i] = share(x)
		}
		return Value{K: KList, O: &ListObj{items: items}}
	case *MapObj:
		m := &MapObj{keys: append([]Value(nil), o.keys...), vals: make([]Value, len(o.vals)),
			idx: make(map[hkey]int, len(o.idx))}
		for i, x := range o.vals {
			m.vals[i] = share(x)
		}
		for k, i := range o.idx {
			m.idx[k] = i
		}
		return Value{K: KMap, O: m}
	case *SetObj:
		s := &SetObj{items: append([]Value(nil), o.items...), idx: make(map[hkey]int, len(o.idx))}
		for k, i := range o.idx {
			s.idx[k] = i
		}
		return Value{K: KSet, O: s}
	case *HeapObj:
		h := &HeapObj{prios: append([]Value(nil), o.prios...), vals: make([]Value, len(o.vals))}
		for i, x := range o.vals {
			h.vals[i] = share(x)
		}
		return Value{K: KHeap, O: h}
	}
	return v
}

// ---- hashing ----

type hkey struct {
	k uint8
	c int32
	n int64
	s string
}

const (
	hkInt uint8 = iota + 1
	hkBool
	hkText
	hkFloat
	hkUnit
	hkData1
	hkData2
	hkEnc
)

func keyOf(v Value) hkey {
	switch v.K {
	case KInt:
		return hkey{k: hkInt, n: v.N}
	case KBool:
		return hkey{k: hkBool, n: v.N}
	case KText:
		return hkey{k: hkText, s: v.S()}
	case KFloat:
		return hkey{k: hkFloat, n: v.N}
	case KUnit:
		return hkey{k: hkUnit}
	case KData:
		d := v.D()
		if len(d.fields) == 1 && d.fields[0].K == KInt {
			return hkey{k: hkData1, c: int32(d.ctor.ID), n: d.fields[0].N}
		}
		if len(d.fields) == 2 && d.fields[0].K == KInt && d.fields[1].K == KInt {
			a, b := d.fields[0].N, d.fields[1].N
			if a == int64(int32(a)) && b == int64(int32(b)) {
				return hkey{k: hkData2, c: int32(d.ctor.ID), n: a<<32 | int64(uint32(b))}
			}
		}
	}
	var sb strings.Builder
	encode(&sb, v)
	return hkey{k: hkEnc, s: sb.String()}
}

func encode(sb *strings.Builder, v Value) {
	switch v.K {
	case KText:
		sb.WriteString(strconv.Quote(v.S()))
	case KData:
		d := v.D()
		sb.WriteString("#")
		sb.WriteString(strconv.Itoa(d.ctor.ID))
		sb.WriteString("(")
		for _, f := range d.fields {
			encode(sb, f)
			sb.WriteString(",")
		}
		sb.WriteString(")")
	case KList:
		sb.WriteString("[")
		for _, x := range v.L().items {
			encode(sb, x)
			sb.WriteString(",")
		}
		sb.WriteString("]")
	case KSet:
		// order-independent: sort encoded members
		parts := make([]string, 0, len(v.St().items))
		for _, x := range v.St().items {
			var s strings.Builder
			encode(&s, x)
			parts = append(parts, s.String())
		}
		sort.Strings(parts)
		sb.WriteString("{" + strings.Join(parts, ",") + "}")
	case KMap:
		parts := make([]string, 0, len(v.M().keys))
		for i, k := range v.M().keys {
			var s strings.Builder
			encode(&s, k)
			s.WriteString(":")
			encode(&s, v.M().vals[i])
			parts = append(parts, s.String())
		}
		sort.Strings(parts)
		sb.WriteString("{" + strings.Join(parts, ",") + "}")
	case KRange:
		fmt.Fprintf(sb, "%d..%d", v.R().lo, v.R().hi)
	default:
		fmt.Fprintf(sb, "%d:%d", v.K, v.N)
	}
}

// ---- map / set operations ----

func (m *MapObj) get(k Value) (Value, bool) {
	if i, ok := m.idx[keyOf(k)]; ok {
		return m.vals[i], true
	}
	return Value{}, false
}

func (m *MapObj) set(k, v Value) {
	hk := keyOf(k)
	if i, ok := m.idx[hk]; ok {
		m.vals[i] = v
		return
	}
	m.idx[hk] = len(m.keys)
	m.keys = append(m.keys, share(k))
	m.vals = append(m.vals, v)
}

func (m *MapObj) remove(k Value) bool {
	hk := keyOf(k)
	i, ok := m.idx[hk]
	if !ok {
		return false
	}
	last := len(m.keys) - 1
	if i != last {
		m.keys[i], m.vals[i] = m.keys[last], m.vals[last]
		m.idx[keyOf(m.keys[i])] = i
	}
	m.keys, m.vals = m.keys[:last], m.vals[:last]
	delete(m.idx, hk)
	return true
}

func (s *SetObj) has(v Value) bool { _, ok := s.idx[keyOf(v)]; return ok }

func (s *SetObj) add(v Value) bool {
	hk := keyOf(v)
	if _, ok := s.idx[hk]; ok {
		return false
	}
	s.idx[hk] = len(s.items)
	s.items = append(s.items, share(v))
	return true
}

func (s *SetObj) remove(v Value) bool {
	hk := keyOf(v)
	i, ok := s.idx[hk]
	if !ok {
		return false
	}
	last := len(s.items) - 1
	if i != last {
		s.items[i] = s.items[last]
		s.idx[keyOf(s.items[i])] = i
	}
	s.items = s.items[:last]
	delete(s.idx, hk)
	return true
}

// ---- heap (min-heap on priority) ----

func (h *HeapObj) push(p, v Value) {
	h.prios = append(h.prios, p)
	h.vals = append(h.vals, v)
	i := len(h.prios) - 1
	for i > 0 {
		parent := (i - 1) / 2
		if compare(h.prios[i], h.prios[parent]) >= 0 {
			break
		}
		h.swap(i, parent)
		i = parent
	}
}

func (h *HeapObj) swap(i, j int) {
	h.prios[i], h.prios[j] = h.prios[j], h.prios[i]
	h.vals[i], h.vals[j] = h.vals[j], h.vals[i]
}

func (h *HeapObj) pop() (Value, Value) {
	p, v := h.prios[0], h.vals[0]
	last := len(h.prios) - 1
	h.swap(0, last)
	h.prios, h.vals = h.prios[:last], h.vals[:last]
	i := 0
	for {
		l, r, m := 2*i+1, 2*i+2, i
		if l < last && compare(h.prios[l], h.prios[m]) < 0 {
			m = l
		}
		if r < last && compare(h.prios[r], h.prios[m]) < 0 {
			m = r
		}
		if m == i {
			break
		}
		h.swap(i, m)
		i = m
	}
	return p, v
}

// ---- equality and ordering ----

func equal(a, b Value) bool {
	if a.K != b.K {
		return false
	}
	switch a.K {
	case KUnit:
		return true
	case KBool, KInt:
		return a.N == b.N
	case KFloat:
		return a.F() == b.F()
	case KText:
		return a.S() == b.S()
	case KList:
		x, y := a.L().items, b.L().items
		if len(x) != len(y) {
			return false
		}
		for i := range x {
			if !equal(x[i], y[i]) {
				return false
			}
		}
		return true
	case KData:
		x, y := a.D(), b.D()
		if x.ctor.ID != y.ctor.ID {
			return false
		}
		for i := range x.fields {
			if !equal(x.fields[i], y.fields[i]) {
				return false
			}
		}
		return true
	case KSet:
		x, y := a.St(), b.St()
		if len(x.items) != len(y.items) {
			return false
		}
		for _, it := range x.items {
			if !y.has(it) {
				return false
			}
		}
		return true
	case KMap:
		x, y := a.M(), b.M()
		if len(x.keys) != len(y.keys) {
			return false
		}
		for i, k := range x.keys {
			v, ok := y.get(k)
			if !ok || !equal(v, x.vals[i]) {
				return false
			}
		}
		return true
	case KRange:
		return *a.R() == *b.R()
	}
	return a.O == b.O
}

// compare orders values of the same kind; lists and records compare lexicographically.
func compare(a, b Value) int {
	if a.K != b.K {
		panic(rtErr("E-RT-TYPE", "cannot compare %s with %s", a.K, b.K))
	}
	switch a.K {
	case KInt, KBool:
		switch {
		case a.N < b.N:
			return -1
		case a.N > b.N:
			return 1
		}
		return 0
	case KFloat:
		switch {
		case a.F() < b.F():
			return -1
		case a.F() > b.F():
			return 1
		}
		return 0
	case KText:
		return strings.Compare(a.S(), b.S())
	case KUnit:
		return 0
	case KList:
		x, y := a.L().items, b.L().items
		for i := 0; i < len(x) && i < len(y); i++ {
			if c := compare(x[i], y[i]); c != 0 {
				return c
			}
		}
		return len(x) - len(y)
	case KData:
		x, y := a.D(), b.D()
		if x.ctor.ID != y.ctor.ID {
			return x.ctor.ID - y.ctor.ID
		}
		for i := range x.fields {
			if c := compare(x.fields[i], y.fields[i]); c != 0 {
				return c
			}
		}
		return 0
	}
	panic(rtErr("E-RT-TYPE", "values of kind %s cannot be ordered", a.K))
}

// ---- display ----

// Show renders v as a Locus literal (text is quoted).
func Show(v Value) string { var sb strings.Builder; show(&sb, v, true); return sb.String() }

// Display renders v for printing: like Show, but top-level text is not quoted.
func Display(v Value) string {
	if v.K == KText {
		return v.S()
	}
	return Show(v)
}

func show(sb *strings.Builder, v Value, quote bool) {
	switch v.K {
	case KUnit:
		sb.WriteString("unit")
	case KBool:
		if v.B() {
			sb.WriteString("true")
		} else {
			sb.WriteString("false")
		}
	case KInt:
		sb.WriteString(strconv.FormatInt(v.N, 10))
	case KFloat:
		s := strconv.FormatFloat(v.F(), 'g', -1, 64)
		if !strings.ContainsAny(s, ".eEn") {
			s += ".0"
		}
		sb.WriteString(s)
	case KText:
		sb.WriteString(strconv.Quote(v.S()))
	case KList:
		sb.WriteString("[")
		for i, x := range v.L().items {
			if i > 0 {
				sb.WriteString(", ")
			}
			show(sb, x, quote)
		}
		sb.WriteString("]")
	case KSet:
		sb.WriteString("set_of([")
		for i, x := range v.St().items {
			if i > 0 {
				sb.WriteString(", ")
			}
			show(sb, x, quote)
		}
		sb.WriteString("])")
	case KMap:
		sb.WriteString("map_of([")
		m := v.M()
		for i := range m.keys {
			if i > 0 {
				sb.WriteString(", ")
			}
			sb.WriteString("Pair { first: ")
			show(sb, m.keys[i], quote)
			sb.WriteString(", second: ")
			show(sb, m.vals[i], quote)
			sb.WriteString(" }")
		}
		sb.WriteString("])")
	case KHeap:
		fmt.Fprintf(sb, "<heap of %d>", len(v.H().prios))
	case KRange:
		fmt.Fprintf(sb, "%d..%d", v.R().lo, v.R().hi)
	case KData:
		d := v.D()
		sb.WriteString(d.ctor.Name)
		if len(d.fields) == 0 {
			return
		}
		if d.ctor.IsRecord {
			sb.WriteString(" { ")
			for i, f := range d.fields {
				if i > 0 {
					sb.WriteString(", ")
				}
				sb.WriteString(d.ctor.Fields[i] + ": ")
				show(sb, f, quote)
			}
			sb.WriteString(" }")
			return
		}
		sb.WriteString("(")
		for i, f := range d.fields {
			if i > 0 {
				sb.WriteString(", ")
			}
			show(sb, f, quote)
		}
		sb.WriteString(")")
	case KFunc:
		switch f := v.O.(type) {
		case *Closure:
			sb.WriteString("<fn " + f.proto.Name + ">")
		case *Builtin:
			sb.WriteString("<builtin " + f.Name + ">")
		}
	}
}
