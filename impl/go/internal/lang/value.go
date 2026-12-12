package lang

import (
	"fmt"
	"hash/maphash"
	"maps"
	"math"
	"math/bits"
	"slices"
	"strconv"
	"strings"
	"unicode/utf8"
	"unsafe"
)

type Kind uint8

const (
	KUnit Kind = iota
	KBool
	KInt
	KFloat
	KText // Text and every kind after it are objects with a header
	KList
	KMap
	KSet
	KHeap
	KGrid
	KRange
	KData // record or union variant
	KFunc // user function, closure or builtin
	KFrac // exact rational (frac.go)
	kIter // a for loop's iterator, held in a hidden local
)

var kindNames = [...]string{"Unit", "Bool", "Int", "Float", "Text", "List", "Map", "Set", "Heap", "Grid", "Range",
	"Data", "Fn", "Frac", "Iter"}

func (k Kind) String() string { return kindNames[k] }

// Value is 16 bytes: a pointer that says what the value is, and a word of payload. Unit is the zero
// Value (p == nil). Bool, Int and Float point at a shared header and keep their bits in N. Every other
// kind points at its own object, which starts with a header; Text keeps its code-point count in N.
type Value struct {
	p unsafe.Pointer
	N int64
}

// hdr starts every object a Value points at, and is the whole of the shared scalar headers.
type hdr struct {
	kind    Kind
	frozen  bool  // collections: reachable from more than one place, so copy before mutating
	builtin bool  // functions: a *Builtin rather than a *Closure
	someOf  Kind  // someScalar headers: 1 + the kind of the Unit, Bool, Int or Float inside the Some
	nf      uint8 // data objects: the number of fields stored inline after the object, or bigData
	packed  uint8 // packed constructor headers: the number of fields kept in N, | packChar0/1 flags
}

var (
	boolHdr  = hdr{kind: KBool}
	intHdr   = hdr{kind: KInt}
	floatHdr = hdr{kind: KFloat}
)

var Unit = Value{}

// Option values need no object of their own, like Rust's niche-packed Option<char>:
//   - None is one shared object.
//   - Some(x) for a Unit, Bool, Int or Float x points at someScalar[x's kind] and keeps x's bits in N.
//   - Some(x) for any x that points at an object (Text, a collection, a record, None, Some(Text)...)
//     keeps x's pointer and adds someStep to its N, which objects use only for Text's code-point count.
//     The top byte of N is then the number of Somes around the object.
//   - Some(x) for an x that is itself a Some of a scalar, or 255 Somes deep, is an ordinary object.
//
// The representation is a function of the value, so equal values look alike, but nothing relies on
// that: code outside this file reads data values only through tag, field, nfields and ctor.
const someStep = 1 << 56

var someScalar = [KFloat + 1]hdr{{kind: KData, someOf: 1 + KUnit}, {kind: KData, someOf: 1 + KBool},
	{kind: KData, someOf: 1 + KInt}, {kind: KData, someOf: 1 + KFloat}}

// scalarHdr is the header pointer of each scalar kind (Unit has none).
var scalarHdr = [KFloat + 1]unsafe.Pointer{nil, unsafe.Pointer(&boolHdr), unsafe.Pointer(&intHdr),
	unsafe.Pointer(&floatHdr)}

// K is the value's kind.
func (v Value) K() Kind {
	if v.p == nil {
		return KUnit
	}
	k := (*hdr)(v.p).kind
	if k >= KText && uint64(v.N) >= someStep {
		return KData
	}
	return k
}

// wrapped reports whether v is a Some packed into another value's object.
func (v Value) wrapped() bool { return uint64(v.N) >= someStep && (*hdr)(v.p).kind >= KText }

func (v Value) IsInt() bool   { return v.p == unsafe.Pointer(&intHdr) }
func (v Value) IsFloat() bool { return v.p == unsafe.Pointer(&floatHdr) }
func (v Value) IsBool() bool  { return v.p == unsafe.Pointer(&boolHdr) }

func Int(n int64) Value { return Value{p: unsafe.Pointer(&intHdr), N: n} }
func Bool(b bool) Value {
	if b {
		return Value{p: unsafe.Pointer(&boolHdr), N: 1}
	}
	return Value{p: unsafe.Pointer(&boolHdr)}
}
func Float(f float64) Value {
	return Value{p: unsafe.Pointer(&floatHdr), N: int64(math.Float64bits(f))}
}

type textObj struct {
	hdr
	s string
}

// Text values carry their length in code points in N, so `length` is O(1) and ASCII text
// (N == len(s)) can be sliced by byte. One-character ASCII texts are shared values, made once.
func Text(s string) Value {
	if len(s) == 1 && s[0] < utf8.RuneSelf {
		return asciiText[s[0]]
	}
	return Value{p: unsafe.Pointer(&textObj{hdr{kind: KText}, s}), N: int64(utf8.RuneCountInString(s))}
}

// subText is Text(s) for a part of a Text; ascii says that Text was ASCII, so s needs no counting.
// The objects come from a block of textSlab, allocated at once: a loop that matches a pattern on each
// line allocates once per textSlab captures instead of once per capture (a live capture keeps its
// block alive).
func (vm *VM) subText(s string, ascii bool) Value {
	if len(s) <= 1 && (len(s) == 0 || s[0] < utf8.RuneSelf) {
		return Text(s)
	}
	n := len(s)
	if !ascii {
		n = utf8.RuneCountInString(s)
	}
	if len(vm.texts) == 0 {
		vm.texts = make([]textObj, textSlab)
	}
	o := &vm.texts[0]
	vm.texts = vm.texts[1:]
	o.kind, o.s = KText, s
	return Value{p: unsafe.Pointer(o), N: int64(n)}
}

const textSlab = 64

// smallText is a textObj with room for its bytes, so a short text is one allocation instead of two
// (the string's bytes and the object). Its s points into buf.
type smallText struct {
	textObj
	buf [24]byte
}

// intText is n in base b as Text, built in place.
func intText(n int64, b int) Value {
	if n >= 0 && n < int64(min(b, 10)) {
		return asciiText['0'+n]
	}
	o := &smallText{textObj: textObj{hdr: hdr{kind: KText}}}
	d := strconv.AppendInt(o.buf[:0], n, b)
	if len(d) > len(o.buf) { // base 2 of a large number: AppendInt moved to a new array
		return Value{p: unsafe.Pointer(&textObj{hdr{kind: KText}, string(d)}), N: int64(len(d))}
	}
	o.s = unsafe.String(&o.buf[0], len(d))
	return Value{p: unsafe.Pointer(o), N: int64(len(d))}
}

// concatText is a ++ b for two Texts; code-point counts add, so nothing is rescanned.
func concatText(a, b Value) Value {
	x, y := a.S(), b.S()
	n := len(x) + len(y)
	switch {
	case len(y) == 0:
		return a
	case len(x) == 0:
		return b
	case n > len(smallText{}.buf):
		return Value{p: unsafe.Pointer(&textObj{hdr{kind: KText}, x + y}), N: a.N + b.N}
	}
	o := &smallText{textObj: textObj{hdr: hdr{kind: KText}}}
	copy(o.buf[copy(o.buf[:], x):], y)
	o.s = unsafe.String(&o.buf[0], n)
	return Value{p: unsafe.Pointer(o), N: a.N + b.N}
}

// runeText is the one-character text r.
func runeText(r rune) Value {
	if r < utf8.RuneSelf {
		return asciiText[r]
	}
	return Value{p: unsafe.Pointer(&textObj{hdr{kind: KText}, string(r)}), N: 1}
}

var asciiText = func() (t [utf8.RuneSelf]Value) {
	for i := range t {
		t[i] = Value{p: unsafe.Pointer(&textObj{hdr{kind: KText}, string(rune(i))}), N: 1}
	}
	return
}()

func (v Value) F() float64      { return math.Float64frombits(uint64(v.N)) }
func (v Value) S() string       { return (*textObj)(v.p).s }
func (v Value) B() bool         { return v.N != 0 }
func (v Value) L() *ListObj     { return (*ListObj)(v.p) }
func (v Value) M() *MapObj      { return (*MapObj)(v.p) }
func (v Value) St() *SetObj     { return (*SetObj)(v.p) }
func (v Value) H() *HeapObj     { return (*HeapObj)(v.p) }
func (v Value) G() *GridObj     { return (*GridObj)(v.p) }
func (v Value) R() *RangeObj    { return (*RangeObj)(v.p) }
func (v Value) it() *iterState  { return (*iterState)(v.p) }
func (v Value) clo() *Closure   { return (*Closure)(v.p) }
func (v Value) bi() *Builtin    { return (*Builtin)(v.p) }
func (v Value) isBuiltin() bool { return (*hdr)(v.p).builtin }

// Collections have value semantics. An unfrozen collection has exactly one owner (a var slot or an
// unfrozen parent), so it may be mutated in place. Any read that lets a collection escape freezes it;
// a later mutation through a var then copies it first (copy on write).

type ListObj struct {
	hdr
	items []Value
}

type MapObj struct {
	hdr
	keys  []Value
	vals  []Value
	idx   keyIndex
	holes holes
	dflt  *Value // empty_map(d)'s d (shared): what m[k] reads, and m[k].push(x) or m[k] += 1 starts from, for a missing k
}

type SetObj struct {
	hdr
	items []Value
	idx   keyIndex
	holes holes
}

// holes marks the positions of removed keys. A removal leaves a hole (a tombstone) so the other keys keep
// their places: iteration stays in insertion order and `remove` is O(1). Holes at the end are dropped,
// and the slices are compacted once holes make up half of them. Readers go through n, live, liveVals
// and isLive, never the raw slices' length.
type holes struct {
	dead  []bool // nil while there are no holes; otherwise one flag per position
	count int
}

func (h *holes) isDead(i int) bool { return h.count > 0 && h.dead[i] }

func (h *holes) mark(i, n int) {
	if h.dead == nil {
		h.dead = make([]bool, n)
	}
	h.dead[i] = true
	h.count++
}

func (h *holes) pushed() {
	if h.dead != nil {
		h.dead = append(h.dead, false)
	}
}

// tooMany reports whether slices of length n should be compacted now.
func (h *holes) tooMany(n int) bool { return h.count >= 16 && h.count*2 >= n }

func (h holes) clone() holes {
	if h.dead == nil {
		return h
	}
	return holes{dead: append([]bool(nil), h.dead...), count: h.count}
}

// keepLive returns the elements of xs at live positions, in a new slice.
func keepLive(xs []Value, h *holes) []Value {
	out := make([]Value, 0, len(xs)-h.count)
	for i, x := range xs {
		if !h.isDead(i) {
			out = append(out, x)
		}
	}
	return out
}

// keepWhere moves the elements of xs where keep is true to its front, in order, clears the rest
// (so they can be collected) and returns the shortened slice.
func keepWhere(xs []Value, keep []bool) []Value {
	n := 0
	for i, x := range xs {
		if keep[i] {
			xs[n] = x
			n++
		}
	}
	clear(xs[n:])
	return xs[:n]
}

// keyIndex maps a key to its position in a Map's or Set's slice. Int keys, the common case, live in
// an intTable, which hashes a word; so do the packed values of one constructor (the first one added),
// keyed by their N, and texts of up to 7 bytes, keyed by their bytes and length (shortKey). Longer
// texts live in a map keyed by the string itself. Every other key lives in hashed (hashTable), which
// get and getOrPut search by comparing the keys at the positions it holds, so they take the slice the
// positions index.
type keyIndex struct {
	ints   intTable
	pk     unsafe.Pointer // the packed header whose values live in packs
	packs  intTable
	shorts intTable
	texts  map[string]int
	hashed *hashTable // nil until a key of another kind is added
}

// hashTable maps keyHash of a key to its position. Two keys whose hashes collide are told apart by
// keyEq: the first one added lives in first, later ones in clash.
type hashTable struct {
	first intTable
	clash map[int64][]int32
}

// table is the intTable that holds v and v's key in it, or nil for texts and hashed keys. With put, a
// packed v claims packs if no constructor has.
func (x *keyIndex) table(v Value, put bool) (*intTable, int64) {
	if v.IsInt() {
		return &x.ints, v.N
	}
	if v.isPacked() {
		if x.pk == nil && put {
			x.pk = v.p
		}
		if v.p == x.pk {
			return &x.packs, v.N
		}
	}
	return nil, 0
}

// text reports whether v is a text and, for one of up to 7 bytes, returns shorts and its key in it; a
// longer text lives in texts. It is apart from table so that table stays small enough to inline.
func (x *keyIndex) text(v Value) (*intTable, int64, bool) {
	if v.p == nil || (*hdr)(v.p).kind != KText || uint64(v.N) >= someStep {
		return nil, 0, false
	}
	if s := v.S(); len(s) <= 7 {
		return &x.shorts, shortKey(s), true
	}
	return nil, 0, true
}

// shortKey is a text of up to 7 bytes as one word: its bytes, first byte lowest, under its length in
// the top byte. Overlapping loads read each byte once or twice, never past the end.
func shortKey(s string) int64 {
	n := len(s)
	var w uint64
	switch {
	case n >= 4:
		w = uint64(le32(s[:4])) | uint64(le32(s[n-4:]))<<((n-4)*8)
	case n >= 2:
		w = uint64(s[0]) | uint64(s[1])<<8 | uint64(s[n-1])<<((n-1)*8)
	case n == 1:
		w = uint64(s[0])
	}
	return int64(w | uint64(n)<<56)
}

// le32 is the first 4 bytes of s, first byte lowest (the compiler makes it one load).
func le32(s string) uint32 {
	_ = s[3]
	return uint32(s[0]) | uint32(s[1])<<8 | uint32(s[2])<<16 | uint32(s[3])<<24
}

// get returns v's position; keys is the slice the positions index.
func (x *keyIndex) get(v Value, keys []Value) (int, bool) {
	if t, k := x.table(v, false); t != nil {
		return t.get(k)
	}
	if t, k, ok := x.text(v); ok {
		if t != nil {
			return t.get(k)
		}
		i, ok := x.texts[v.S()]
		return i, ok
	}
	if x.hashed == nil {
		return 0, false
	}
	return x.hashed.get(int64(keyHash(v)), v, keys)
}

// getOrPut returns v's position if present; otherwise it records v at position at and reports false.
func (x *keyIndex) getOrPut(v Value, at int, keys []Value) (int, bool) {
	if t, k := x.table(v, true); t != nil {
		return t.getOrPut(k, at)
	}
	if t, k, ok := x.text(v); ok {
		if t != nil {
			return t.getOrPut(k, at)
		}
		if x.texts == nil {
			x.texts = map[string]int{}
		}
		s := v.S()
		if i, ok := x.texts[s]; ok {
			return i, true
		}
		x.texts[s] = at
		return 0, false
	}
	if x.hashed == nil {
		x.hashed = &hashTable{}
	}
	return x.hashed.getOrPut(int64(keyHash(v)), v, at, keys)
}

// put records v, which is not yet in the index, at position i.
func (x *keyIndex) put(v Value, i int) {
	if t, k := x.table(v, true); t != nil {
		t.put(k, i)
		return
	}
	if t, k, ok := x.text(v); ok {
		if t != nil {
			t.put(k, i)
			return
		}
		if x.texts == nil {
			x.texts = map[string]int{}
		}
		x.texts[v.S()] = i
		return
	}
	if x.hashed == nil {
		x.hashed = &hashTable{}
	}
	x.hashed.put(int64(keyHash(v)), i)
}

// del removes v, which is in the index at position i.
func (x *keyIndex) del(v Value, i int) {
	if t, k := x.table(v, false); t != nil {
		t.del(k)
		return
	}
	if t, k, ok := x.text(v); ok {
		if t != nil {
			t.del(k)
		} else {
			delete(x.texts, v.S())
		}
		return
	}
	x.hashed.del(int64(keyHash(v)), i)
}

func (x *keyIndex) clone() keyIndex {
	c := keyIndex{ints: x.ints.clone(), pk: x.pk, packs: x.packs.clone(), shorts: x.shorts.clone(),
		texts: maps.Clone(x.texts)}
	if x.hashed != nil {
		c.hashed = x.hashed.clone()
	}
	return c
}

// The hashTable methods take h, the keyHash of the key v.

func (t *hashTable) get(h int64, v Value, keys []Value) (int, bool) {
	if i, ok := t.first.get(h); ok {
		if keyEq(keys[i], v) {
			return i, true
		}
		for _, j := range t.clash[h] {
			if keyEq(keys[j], v) {
				return int(j), true
			}
		}
	}
	return 0, false
}

// getOrPut returns v's position if present; otherwise it records v at position at and reports false.
func (t *hashTable) getOrPut(h int64, v Value, at int, keys []Value) (int, bool) {
	i, ok := t.first.getOrPut(h, at)
	if !ok {
		return 0, false
	}
	if keyEq(keys[i], v) {
		return i, true
	}
	for _, j := range t.clash[h] {
		if keyEq(keys[j], v) {
			return int(j), true
		}
	}
	t.addClash(h, at)
	return 0, false
}

// put records a key that is not yet in the table at position i.
func (t *hashTable) put(h int64, i int) {
	if _, ok := t.first.getOrPut(h, i); ok {
		t.addClash(h, i)
	}
}

func (t *hashTable) addClash(h int64, at int) {
	if t.clash == nil {
		t.clash = map[int64][]int32{}
	}
	t.clash[h] = append(t.clash[h], int32(at))
}

// del removes the key at position i.
func (t *hashTable) del(h int64, i int) {
	c := t.clash[h]
	if j, _ := t.first.get(h); j == i {
		if len(c) == 0 {
			t.first.del(h)
			return
		}
		t.first.put(h, int(c[len(c)-1]))
		c = c[:len(c)-1]
	} else if k := slices.Index(c, int32(i)); k >= 0 {
		c = slices.Delete(c, k, k+1)
	}
	if len(c) == 0 {
		delete(t.clash, h)
	} else {
		t.clash[h] = c
	}
}

func (t *hashTable) clone() *hashTable {
	c := &hashTable{first: t.first.clone()}
	if t.clash != nil {
		c.clash = make(map[int64][]int32, len(t.clash))
		for h, p := range t.clash {
			c.clash[h] = slices.Clone(p)
		}
	}
	return c
}

// HeapObj is a min-heap on priority: a binary heap of (priority, value) entries. Every Locus Heap runs
// the same sift steps (Rust's too), so entries with equal priorities leave in the same order everywhere.
type HeapObj struct {
	hdr
	items []heapItem
	// others counts the priorities that are not Ints; while it is 0, an Int priority's push and every
	// pop compare the Ints directly.
	others int
}

type heapItem struct{ p, v Value }

// GridObj is a rectangle of cells kept row by row in one slice: the cell at row r, column c is
// cells[r*cols+c].
type GridObj struct {
	hdr
	rows, cols int
	cells      []Value
}

// at is the index in cells of position (r, c), or -1 when it is outside the grid.
func (g *GridObj) at(r, c int64) int {
	if uint64(r) >= uint64(g.rows) || uint64(c) >= uint64(g.cols) {
		return -1
	}
	return int(r)*g.cols + int(c)
}

type RangeObj struct {
	hdr
	lo, hi int64 // half-open
}

// DataObj is a constructor value. Its fields follow it in the same allocation (data1 ... data4), so
// Some(x), a Pair or a Point is one object of 32 to 48 bytes; more fields live in a slice (dataBig).
type DataObj struct {
	hdr
	ctor *CtorInfo
}

const bigData = 255 // hdr.nf of a dataBig

type (
	data1 struct {
		DataObj
		f [1]Value
	}
	data2 struct {
		DataObj
		f [2]Value
	}
	data3 struct {
		DataObj
		f [3]Value
	}
	data4 struct {
		DataObj
		f [4]Value
	}
	dataBig struct {
		DataObj
		f []Value
	}
)

// newData makes a constructor object with n zero fields for the caller to fill.
func newData(ctor *CtorInfo, n int) *DataObj {
	h := hdr{kind: KData, nf: uint8(n)}
	switch n {
	case 0:
		return &DataObj{h, ctor}
	case 1:
		return &(&data1{DataObj: DataObj{h, ctor}}).DataObj
	case 2:
		return &(&data2{DataObj: DataObj{h, ctor}}).DataObj
	case 3:
		return &(&data3{DataObj: DataObj{h, ctor}}).DataObj
	case 4:
		return &(&data4{DataObj: DataObj{h, ctor}}).DataObj
	}
	h.nf = bigData
	return &(&dataBig{DataObj: DataObj{h, ctor}, f: make([]Value, n)}).DataObj
}

// fields is d's fields, in place. Inline fields start right after the DataObj in the same allocation,
// so the slice points into the object (unsafe.Add stays inside it).
func (d *DataObj) fields() []Value {
	if d.nf == bigData {
		return (*dataBig)(unsafe.Pointer(d)).f
	}
	return unsafe.Slice((*Value)(unsafe.Add(unsafe.Pointer(d), unsafe.Sizeof(DataObj{}))), int(d.nf))
}

type CtorInfo struct {
	ID       int
	Type     string
	Name     string
	Fields   []string // empty string for positional fields
	IsRecord bool
	Siblings []string // all constructors of the union, for exhaustiveness
	// FieldTypes are the fields' annotated scalar types, checked whenever a value is built (nil: none).
	FieldTypes []sType
	// packed are the shared headers of this constructor's values that keep their fields in N, one per
	// layout (which fields are one-character Texts: packChar0, packChar1), or nil.
	packed *[4]DataObj
}

// Constructor values with one or two small fields need no object (AoC day 3 probes a Set with a fresh
// `Point(r, c)` millions of times; day 4 loops over `Pair(i, c)`s of an index and a character). Such a
// value points at one of its constructor's packed headers and keeps the fields in N, below someStep,
// so a Some can still be packed around it:
//   - one Int field a, with -2^55 <= a < 2^55: N = a + 2^55;
//   - two fields, each an Int x with -2^27 <= x < 2^27, kept as x + 2^27, or a one-character ASCII
//     Text, kept as its code (the header's packChar0/packChar1 bit says which): N = a << 28 | b.
//
// Every constructor path packs when the fields allow it, so equal values look alike and one record
// type's Set keys hash as a word (keyIndex). Other code reads fields only through field and nfields.
const (
	packBits  = 28
	packOff   = 1 << (packBits - 1)
	packMask  = 1<<packBits - 1
	pack1Off  = 1 << 55
	packChar0 = 4 // hdr.packed: field 0 is a one-character ASCII Text
	packChar1 = 8 // hdr.packed: field 1 is
)

// initPacked gives ci packed headers if its values can have them. Some has its own packing.
func (ci *CtorInfo) initPacked() {
	if n := len(ci.Fields); (n == 1 || n == 2) && ci.ID != someID {
		ci.packed = new([4]DataObj)
		for layout := range ci.packed {
			ci.packed[layout] = DataObj{hdr{kind: KData, packed: uint8(n | layout<<2)}, ci}
		}
	}
}

// pack1 is ci(a) without an object, when ci and a allow it.
func (ci *CtorInfo) pack1(a Value) (Value, bool) {
	if ci.packed != nil && a.IsInt() && uint64(a.N+pack1Off) < someStep {
		return Value{p: unsafe.Pointer(&ci.packed[0]), N: a.N + pack1Off}, true
	}
	return Value{}, false
}

// pack2 is ci(a, b) without an object for two Ints, the common case, when ci allows it. Small enough
// for Go to inline into the VM; pack2Chars covers the rest.
func (ci *CtorInfo) pack2(a, b Value) (Value, bool) {
	if a.IsInt() && b.IsInt() && uint64(a.N+packOff)|uint64(b.N+packOff) <= packMask && ci.packed != nil {
		return Value{p: unsafe.Pointer(&ci.packed[0]), N: (a.N+packOff)<<packBits | (b.N + packOff)}, true
	}
	return Value{}, false
}

// pack2Chars is ci(a, b) without an object, when ci, a and b allow it.
//
//go:noinline
func (ci *CtorInfo) pack2Chars(a, b Value) (Value, bool) {
	if ci.packed == nil {
		return Value{}, false
	}
	x, cx, ok := packSlot(a)
	if !ok {
		return Value{}, false
	}
	y, cy, ok := packSlot(b)
	if !ok {
		return Value{}, false
	}
	return Value{p: unsafe.Pointer(&ci.packed[cx|cy<<1]), N: x<<packBits | y}, true
}

// packSlot is v as a packed field: its bits, and 1 if it is a character.
func packSlot(v Value) (int64, int, bool) {
	switch {
	case v.IsInt():
		return v.N + packOff, 0, uint64(v.N+packOff) <= packMask
	case v.p != nil && (*hdr)(v.p).kind == KText && v.N == 1:
		if s := v.S(); len(s) == 1 && s[0] < utf8.RuneSelf {
			return int64(s[0]), 1, true
		}
	}
	return 0, 0, false
}

// makeData is ci(fields...), packed when it can be. The caller has checked the field types.
func makeData(ci *CtorInfo, fields []Value) Value {
	switch len(fields) {
	case 1:
		if v, ok := ci.pack1(fields[0]); ok {
			return v
		}
	case 2:
		if v, ok := ci.pack2(fields[0], fields[1]); ok {
			return v
		}
		if v, ok := ci.pack2Chars(fields[0], fields[1]); ok {
			return v
		}
	}
	d := newData(ci, len(fields))
	copy(d.fields(), fields)
	return dataVal(d)
}

// packedField is field i of a packed value v (not wrapped in a Some) whose header has packed p.
func packedField(v Value, p uint8, i int) Value {
	if p == 1 {
		return Int(v.N - pack1Off)
	}
	bits := v.N >> (packBits * (1 - i)) & packMask
	if p&(packChar0<<i) != 0 {
		return asciiText[bits]
	}
	return Int(bits - packOff)
}

// isPacked reports whether v is a constructor value kept in N (not wrapped in a Some).
func (v Value) isPacked() bool {
	return v.p != nil && (*hdr)(v.p).packed != 0 && uint64(v.N) < someStep
}

// Small lists keep their first elements in the same allocation as the ListObj (list4, list8), so a
// short list is one object instead of two; items points into buf until it outgrows it.
type (
	list4 struct {
		ListObj
		buf [4]Value
	}
	list8 struct {
		ListObj
		buf [8]Value
	}
)

// newListCap is an empty List with room for n elements, and its items to append to.
func newListCap(n int) *ListObj {
	switch {
	case n <= 4:
		l := &list4{}
		l.items = l.buf[:0]
		return &l.ListObj
	case n <= 8:
		l := &list8{}
		l.items = l.buf[:0]
		return &l.ListObj
	}
	return &ListObj{items: make([]Value, 0, n)}
}

// fillValues sets every element of xs to x. Doubling copies are bulk moves, where a loop of stores
// checks the GC's write barrier once per element.
func fillValues(xs []Value, x Value) {
	if len(xs) < 16 {
		for i := range xs {
			xs[i] = x
		}
		return
	}
	xs[0] = x
	for k := 1; k < len(xs); k *= 2 {
		copy(xs[k:], xs[:k])
	}
}

// newListLen is a List of n Units for the caller to fill through the returned items.
func newListLen(n int) (Value, []Value) {
	l := newListCap(n)
	l.items = l.items[:n]
	return listVal(l), l.items
}

func dataVal(d *DataObj) Value    { return Value{p: unsafe.Pointer(d)} }
func NewList(items []Value) Value { return listVal(&ListObj{items: items}) }
func listVal(o *ListObj) Value    { o.kind = KList; return Value{p: unsafe.Pointer(o)} }
func mapVal(o *MapObj) Value      { return Value{p: unsafe.Pointer(o)} }
func setVal(o *SetObj) Value      { return Value{p: unsafe.Pointer(o)} }
func heapVal(o *HeapObj) Value    { return Value{p: unsafe.Pointer(o)} }
func NewMap() *MapObj             { return &MapObj{hdr: hdr{kind: KMap}} }
func NewSet() *SetObj             { return &SetObj{hdr: hdr{kind: KSet}} }
func newHeap() *HeapObj           { return &HeapObj{hdr: hdr{kind: KHeap}} }
func gridVal(o *GridObj) Value    { o.kind = KGrid; return Value{p: unsafe.Pointer(o)} }
func rangeVal(lo, hi int64) Value {
	return Value{p: unsafe.Pointer(&RangeObj{hdr{kind: KRange}, lo, hi})}
}
func iterVal(it *iterState) Value { it.kind = kIter; return Value{p: unsafe.Pointer(it)} }
func closureVal(c *Closure) Value { c.kind = KFunc; return Value{p: unsafe.Pointer(c)} }
func builtinVal(b *Builtin) Value { return Value{p: unsafe.Pointer(b)} }

// Data values: tag is the constructor id, field(i) the i-th field. Only call them on a KData value.
func (v Value) data() *DataObj { return (*DataObj)(v.p) }

// inlineSome reports whether v is a Some without an object of its own.
func (v Value) inlineSome() bool { return (*hdr)(v.p).someOf != 0 || uint64(v.N) >= someStep }

func (v Value) ctor() *CtorInfo {
	if v.inlineSome() {
		return someCtor
	}
	return v.data().ctor
}

func (v Value) tag() int {
	if v.inlineSome() {
		return someID
	}
	return v.data().ctor.ID
}

func (v Value) nfields() int {
	if v.inlineSome() {
		return 1
	}
	if d := v.data(); d.nf != bigData {
		if d.packed != 0 {
			return int(d.packed & 3)
		}
		return int(d.nf)
	}
	return len((*dataBig)(v.p).f)
}

func (v Value) field(i int) Value {
	if h := (*hdr)(v.p); h.someOf != 0 {
		return Value{p: scalarHdr[h.someOf-1], N: v.N}
	}
	if uint64(v.N) >= someStep {
		return Value{p: v.p, N: v.N - someStep}
	}
	if d := v.data(); d.nf != bigData {
		if d.packed != 0 && uint(i) < uint(d.packed&3) {
			return packedField(v, d.packed, i)
		}
		if uint(i) >= uint(d.nf) {
			panic("field index out of range")
		}
		return *(*Value)(unsafe.Add(v.p, unsafe.Sizeof(DataObj{})+uintptr(i)*unsafe.Sizeof(Value{})))
	}
	return (*dataBig)(v.p).f[i]
}

// inlineFields is the address of v's first field when v is a data object with at least n fields stored
// inline, the common case, or nil. VM handlers read fields through it without a call.
func (v Value) inlineFields(n uint8) unsafe.Pointer {
	if h := (*hdr)(v.p); h.someOf == 0 && uint64(v.N) < someStep && h.nf != bigData && h.nf >= n {
		return unsafe.Add(v.p, unsafe.Sizeof(DataObj{}))
	}
	return nil
}

// hasTag reports whether v is a data value built by the constructor with this id.
func (v Value) hasTag(id int) bool {
	if v.p == nil {
		return false
	}
	h := (*hdr)(v.p)
	if h.kind < KText {
		return false
	}
	if h.someOf != 0 || uint64(v.N) >= someStep {
		return id == someID
	}
	return h.kind == KData && (*DataObj)(v.p).ctor.ID == id
}

var (
	someCtor  *CtorInfo // set by the builtins' init, with the other built-in constructors
	noneValue Value
)

// Some wraps x without allocating, unless x is itself a Some of a scalar (see someStep).
func Some(x Value) Value {
	if x.p == nil {
		return Value{p: unsafe.Pointer(&someScalar[KUnit]), N: x.N}
	}
	h := (*hdr)(x.p)
	if h.kind < KText {
		return Value{p: unsafe.Pointer(&someScalar[h.kind]), N: x.N}
	}
	if h.someOf == 0 && uint64(x.N) < 255*someStep {
		return Value{p: x.p, N: x.N + someStep}
	}
	d := newData(someCtor, 1)
	d.fields()[0] = x
	return dataVal(d)
}

// share marks v as reachable from more than one place. Call it on every value copied out of a
// container or a var.
func share(v Value) Value {
	if v.p != nil {
		if h := (*hdr)(v.p); h.kind >= KList && h.kind <= KGrid {
			h.frozen = true
		}
	}
	return v
}

func isFrozen(v Value) bool {
	if v.p == nil {
		return false
	}
	h := (*hdr)(v.p)
	return h.kind >= KList && h.kind <= KGrid && h.frozen
}

// cloneShallow copies a frozen collection so the copy can be mutated. Children become shared.
func cloneShallow(v Value) Value {
	switch v.K() {
	case KList:
		o := v.L()
		items := make([]Value, len(o.items), len(o.items)+1)
		for i, x := range o.items {
			items[i] = share(x)
		}
		return NewList(items)
	case KMap:
		o := v.M()
		m := &MapObj{hdr: hdr{kind: KMap}, keys: append([]Value(nil), o.keys...), vals: make([]Value, len(o.vals)),
			idx: o.idx.clone(), holes: o.holes.clone(), dflt: o.dflt}
		for i, x := range o.vals {
			m.vals[i] = share(x)
		}
		return mapVal(m)
	case KSet:
		o := v.St()
		s := &SetObj{hdr: hdr{kind: KSet}, items: append([]Value(nil), o.items...), idx: o.idx.clone(),
			holes: o.holes.clone()}
		return setVal(s)
	case KHeap:
		o := v.H()
		h := &HeapObj{hdr: hdr{kind: KHeap}, items: make([]heapItem, len(o.items)), others: o.others}
		for i, x := range o.items {
			h.items[i] = heapItem{x.p, share(x.v)}
		}
		return heapVal(h)
	case KGrid:
		o := v.G()
		g := &GridObj{rows: o.rows, cols: o.cols, cells: make([]Value, len(o.cells))}
		for i, x := range o.cells {
			g.cells[i] = share(x)
		}
		return gridVal(g)
	}
	return v
}

// ---- hashing ----

// Keys that are not Ints, packed values or Texts live in keyIndex's hashed table under keyHash, a hash
// of the value's structure, and a hit is confirmed with keyEq against the stored key: no key is turned
// into text. keyEq is exact structural equality. Unlike ==, a Float compares by its bits (NaN finds
// NaN, -0.0 is not 0.0) and an Int is never a Frac; Sets and Maps compare regardless of order.

var hashSeed = maphash.MakeSeed()

const hashMul = 0x9E3779B97F4A7C15

// mix64 spreads x's bits over the whole word (the splitmix64 finalizer).
func mix64(x uint64) uint64 {
	x ^= x >> 30
	x *= 0xBF58476D1CE4E5B9
	x ^= x >> 27
	x *= 0x94D049BB133111EB
	return x ^ x>>31
}

// hashStep folds the next part's hash x into h; the order of the parts matters.
func hashStep(h, x uint64) uint64 { return (bits.RotateLeft64(h, 27) ^ x) * hashMul }

// partHash is keyHash for an element or field, with Ints taken as they are.
func partHash(x Value) uint64 {
	if x.IsInt() {
		return uint64(x.N)
	}
	return keyHash(x)
}

// keyHash is the same for any two values keyEq calls equal.
func keyHash(v Value) uint64 {
	k := v.K()
	h := uint64(k+1) * hashMul
	switch k {
	case KText:
		return maphash.String(hashSeed, v.S())
	case KData:
		h = hashStep(h, uint64(v.tag()))
		for i := 0; i < v.nfields(); i++ {
			h = hashStep(h, partHash(v.field(i)))
		}
	case KList:
		for _, x := range v.L().items {
			h = hashStep(h, partHash(x))
		}
	case KSet:
		var sum uint64
		for _, x := range v.St().live() {
			sum += mix64(partHash(x))
		}
		h = hashStep(h, sum)
	case KMap:
		var sum uint64
		vals := v.M().liveVals()
		for i, x := range v.M().live() {
			sum += mix64(hashStep(partHash(x), partHash(vals[i])))
		}
		h = hashStep(h, sum)
	case KGrid:
		g := v.G()
		h = hashStep(hashStep(h, uint64(g.rows)), uint64(g.cols))
		for _, x := range g.cells {
			h = hashStep(h, partHash(x))
		}
	case KRange:
		h = hashStep(hashStep(h, uint64(v.R().lo)), uint64(v.R().hi))
	case KFrac:
		h = hashStep(hashStep(h, uint64(v.fr().n)), uint64(v.fr().d))
	default:
		h = hashStep(h, uint64(v.N))
	}
	return mix64(h)
}

// keyEq reports whether a and b are the same key.
func keyEq(a, b Value) bool {
	if a == b {
		return true
	}
	k := a.K()
	if k != b.K() {
		return false
	}
	switch k {
	case KText:
		return a.S() == b.S()
	case KData:
		n := a.nfields()
		if a.tag() != b.tag() || n != b.nfields() {
			return false
		}
		for i := 0; i < n; i++ {
			if !keyEq(a.field(i), b.field(i)) {
				return false
			}
		}
		return true
	case KList:
		return keysEq(a.L().items, b.L().items)
	case KSet:
		x, y := a.St(), b.St()
		if x.n() != y.n() {
			return false
		}
		for _, it := range x.live() {
			if !y.has(it) {
				return false
			}
		}
		return true
	case KMap:
		x, y := a.M(), b.M()
		if x.n() != y.n() {
			return false
		}
		xv := x.liveVals()
		for i, k := range x.live() {
			if v, ok := y.get(k); !ok || !keyEq(v, xv[i]) {
				return false
			}
		}
		return true
	case KGrid:
		x, y := a.G(), b.G()
		return x.rows == y.rows && x.cols == y.cols && keysEq(x.cells, y.cells)
	case KRange:
		return *a.R() == *b.R()
	case KFrac:
		return a.fr().n == b.fr().n && a.fr().d == b.fr().d
	}
	return a.N == b.N
}

func keysEq(x, y []Value) bool {
	if len(x) != len(y) {
		return false
	}
	for i := range x {
		if x[i] != y[i] && !keyEq(x[i], y[i]) {
			return false
		}
	}
	return true
}

// ---- map / set operations ----

func (m *MapObj) get(k Value) (v Value, ok bool) {
	i, ok := m.idx.get(k, m.keys)
	if ok {
		v = m.vals[i]
	}
	return
}

func (m *MapObj) set(k, v Value) {
	if i, ok := m.idx.getOrPut(k, len(m.keys), m.keys); ok {
		m.vals[i] = v
		return
	}
	m.keys = append(m.keys, share(k))
	m.vals = append(m.vals, v)
	m.holes.pushed()
}

// n is the number of keys.
func (m *MapObj) n() int { return len(m.keys) - m.holes.count }

func (m *MapObj) isLive(i int) bool { return !m.holes.isDead(i) }

// live is the keys in order; the slice must not be modified.
func (m *MapObj) live() []Value {
	if m.holes.count == 0 {
		return m.keys
	}
	return keepLive(m.keys, &m.holes)
}

// liveVals is the values in order; the slice must not be modified.
func (m *MapObj) liveVals() []Value {
	if m.holes.count == 0 {
		return m.vals
	}
	return keepLive(m.vals, &m.holes)
}

func (m *MapObj) compact() {
	if m.holes.count == 0 {
		return
	}
	m.keys, m.vals = keepLive(m.keys, &m.holes), keepLive(m.vals, &m.holes)
	m.holes = holes{}
	m.idx = keyIndex{}
	for i, k := range m.keys {
		m.idx.put(k, i)
	}
}

func (m *MapObj) remove(k Value) bool {
	i, ok := m.idx.get(k, m.keys)
	if !ok {
		return false
	}
	m.idx.del(k, i)
	if i == len(m.keys)-1 {
		// The last key: drop it, and any holes it leaves at the end.
		n := i
		for n > 0 && m.holes.isDead(n-1) {
			n--
			m.holes.count--
		}
		clear(m.keys[n:])
		clear(m.vals[n:])
		m.keys, m.vals = m.keys[:n], m.vals[:n]
		if m.holes.count == 0 {
			m.holes.dead = nil
		} else {
			m.holes.dead = m.holes.dead[:n]
		}
		return true
	}
	m.keys[i], m.vals[i] = Value{}, Value{}
	m.holes.mark(i, len(m.keys))
	if m.holes.tooMany(len(m.keys)) {
		m.compact()
	}
	return true
}

// keepWhere keeps the keys at the positions where keep is true (false at holes), in order, and drops
// every hole.
func (m *MapObj) keepWhere(keep []bool) {
	if !slices.Contains(keep, false) {
		return
	}
	m.keys, m.vals = keepWhere(m.keys, keep), keepWhere(m.vals, keep)
	m.holes = holes{}
	m.idx = keyIndex{}
	for i, k := range m.keys {
		m.idx.put(k, i)
	}
}

func (s *SetObj) has(v Value) bool { _, ok := s.idx.get(v, s.items); return ok }

func (s *SetObj) add(v Value) bool {
	if _, ok := s.idx.getOrPut(v, len(s.items), s.items); ok {
		return false
	}
	s.items = append(s.items, share(v))
	s.holes.pushed()
	return true
}

// n is the number of elements.
func (s *SetObj) n() int { return len(s.items) - s.holes.count }

// live is the elements in order; the slice must not be modified.
func (s *SetObj) live() []Value {
	if s.holes.count == 0 {
		return s.items
	}
	return keepLive(s.items, &s.holes)
}

func (s *SetObj) compact() {
	if s.holes.count == 0 {
		return
	}
	s.items = keepLive(s.items, &s.holes)
	s.holes = holes{}
	s.idx = keyIndex{}
	for i, x := range s.items {
		s.idx.put(x, i)
	}
}

// keepWhere keeps the elements at the positions where keep is true (false at holes), in order, and
// drops every hole.
func (s *SetObj) keepWhere(keep []bool) {
	if !slices.Contains(keep, false) {
		return
	}
	s.items = keepWhere(s.items, keep)
	s.holes = holes{}
	s.idx = keyIndex{}
	for i, x := range s.items {
		s.idx.put(x, i)
	}
}

func (s *SetObj) remove(v Value) bool {
	i, ok := s.idx.get(v, s.items)
	if !ok {
		return false
	}
	s.idx.del(v, i)
	if i == len(s.items)-1 {
		n := i
		for n > 0 && s.holes.isDead(n-1) {
			n--
			s.holes.count--
		}
		clear(s.items[n:])
		s.items = s.items[:n]
		if s.holes.count == 0 {
			s.holes.dead = nil
		} else {
			s.holes.dead = s.holes.dead[:n]
		}
		return true
	}
	s.items[i] = Value{}
	s.holes.mark(i, len(s.items))
	if s.holes.tooMany(len(s.items)) {
		s.compact()
	}
	return true
}

// ---- heap (min-heap on priority) ----

func (h *HeapObj) len() int { return len(h.items) }

// push adds v with priority p. With Int priorities only, the new entry is held aside while the
// entries it passes move down into its place (the comparisons of the swapping loop below, one write
// per step).
func (h *HeapObj) push(p, v Value) {
	i := len(h.items)
	h.items = append(h.items, heapItem{p, v})
	if p.IsInt() && h.others == 0 {
		it := h.items
		for i > 0 {
			parent := (i - 1) / 2
			if p.N >= it[parent].p.N {
				break
			}
			it[i] = it[parent]
			i = parent
		}
		it[i] = heapItem{p, v}
		return
	}
	if !p.IsInt() {
		h.others++
	}
	for i > 0 {
		parent := (i - 1) / 2
		if compare(h.items[i].p, h.items[parent].p) >= 0 {
			break
		}
		h.items[i], h.items[parent] = h.items[parent], h.items[i]
		i = parent
	}
}

// pop takes out the entry with the least priority; the heap is not empty. The last entry takes the
// first's place, then sifts down.
func (h *HeapObj) pop() (Value, Value) {
	top := h.items[0]
	n := len(h.items) - 1
	x := h.items[n]
	h.items[n] = heapItem{}
	h.items = h.items[:n]
	if !top.p.IsInt() {
		h.others--
	}
	if n == 0 {
		return top.p, top.v
	}
	it := h.items
	i := 0
	if h.others == 0 {
		for {
			l := 2*i + 1
			if l >= n {
				break
			}
			m, least := i, x.p.N
			if it[l].p.N < least {
				m, least = l, it[l].p.N
			}
			if r := l + 1; r < n && it[r].p.N < least {
				m = r
			}
			if m == i {
				break
			}
			it[i] = it[m]
			i = m
		}
		it[i] = x
		return top.p, top.v
	}
	it[0] = x
	for {
		l, r, m := 2*i+1, 2*i+2, i
		if l < n && compare(it[l].p, it[m].p) < 0 {
			m = l
		}
		if r < n && compare(it[r].p, it[m].p) < 0 {
			m = r
		}
		if m == i {
			break
		}
		it[i], it[m] = it[m], it[i]
		i = m
	}
	return top.p, top.v
}

// ---- equality and ordering ----

func equal(a, b Value) bool {
	if a.K() != b.K() {
		return mixedFrac(a, b) && fracEqual(a, b)
	}
	switch a.K() {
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
		if a.p == b.p && a.isPacked() && b.isPacked() {
			return a.N == b.N
		}
		if a.tag() != b.tag() {
			return false
		}
		for i := 0; i < a.nfields(); i++ {
			if !equal(a.field(i), b.field(i)) {
				return false
			}
		}
		return true
	case KSet:
		x, y := a.St(), b.St()
		if x.n() != y.n() {
			return false
		}
		for _, it := range x.live() {
			if !y.has(it) {
				return false
			}
		}
		return true
	case KMap:
		x, y := a.M(), b.M()
		if x.n() != y.n() {
			return false
		}
		xv := x.liveVals()
		for i, k := range x.live() {
			v, ok := y.get(k)
			if !ok || !equal(v, xv[i]) {
				return false
			}
		}
		return true
	case KGrid:
		x, y := a.G(), b.G()
		if x.rows != y.rows || x.cols != y.cols {
			return false
		}
		for i := range x.cells {
			if !equal(x.cells[i], y.cells[i]) {
				return false
			}
		}
		return true
	case KRange:
		return *a.R() == *b.R()
	case KFrac:
		return fracEqual(a, b)
	}
	return a.p == b.p
}

func cmpInt(a, b int64) int {
	switch {
	case a < b:
		return -1
	case a > b:
		return 1
	}
	return 0
}

// compare orders values of the same kind; lists and records compare lexicographically.
func compare(a, b Value) int {
	if a.K() != b.K() || a.K() == KFrac {
		if mixedFrac(a, b) {
			return fracCompare(a, b)
		}
		panic(rtErr("E-RT-TYPE", "cannot compare %s with %s", a.K(), b.K()))
	}
	switch a.K() {
	case KInt, KBool:
		return cmpInt(a.N, b.N)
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
	case KGrid: // by shape, then cell by cell in reading order
		x, y := a.G(), b.G()
		if c := cmpInt(int64(x.rows), int64(y.rows)); c != 0 {
			return c
		}
		if c := cmpInt(int64(x.cols), int64(y.cols)); c != 0 {
			return c
		}
		for i := range x.cells {
			if c := compare(x.cells[i], y.cells[i]); c != 0 {
				return c
			}
		}
		return 0
	case KData:
		if a.p == b.p && a.isPacked() && b.isPacked() { // packing keeps the fields' order
			return cmpInt(a.N, b.N)
		}
		if a.tag() != b.tag() {
			return a.tag() - b.tag()
		}
		for i := 0; i < a.nfields(); i++ {
			if c := compare(a.field(i), b.field(i)); c != 0 {
				return c
			}
		}
		return 0
	}
	panic(rtErr("E-RT-TYPE", "values of kind %s cannot be ordered", a.K()))
}

// ---- display ----

// Show renders v as a Locus literal (text is quoted).
func Show(v Value) string { var sb strings.Builder; show(&sb, v, true); return sb.String() }

// Display renders v for printing: like Show, but top-level text is not quoted.
func Display(v Value) string {
	switch v.K() {
	case KText:
		return v.S()
	case KGrid:
		return gridText(v.G())
	case KFrac:
		return fracText(v.fr().n, v.fr().d)
	}
	return Show(v)
}

// gridText is a Grid as printed: one line per row, Text cells side by side and other cells separated
// by spaces.
func gridText(g *GridObj) string {
	var sb strings.Builder
	sep := len(g.cells) > 0 && g.cells[0].K() != KText
	for r := 0; r < g.rows; r++ {
		if r > 0 {
			sb.WriteByte('\n')
		}
		for c, x := range g.cells[r*g.cols : (r+1)*g.cols] {
			if sep && c > 0 {
				sb.WriteByte(' ')
			}
			sb.WriteString(Display(x))
		}
	}
	return sb.String()
}

// charGrid reports whether every cell of g is a one-character Text other than a line break, so that
// grid(gridText(g)) rebuilds it.
func charGrid(g *GridObj) bool {
	if g.cols == 0 {
		return false
	}
	for _, x := range g.cells {
		if x.K() != KText || x.N != 1 || x.S() == "\n" || x.S() == "\r" {
			return false
		}
	}
	return true
}

func show(sb *strings.Builder, v Value, quote bool) {
	switch v.K() {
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
		for i, x := range v.St().live() {
			if i > 0 {
				sb.WriteString(", ")
			}
			show(sb, x, quote)
		}
		sb.WriteString("])")
	case KMap:
		sb.WriteString("map_of([")
		m := v.M()
		keys, vals := m.live(), m.liveVals()
		for i := range keys {
			if i > 0 {
				sb.WriteString(", ")
			}
			sb.WriteString("Pair { first: ")
			show(sb, keys[i], quote)
			sb.WriteString(", second: ")
			show(sb, vals[i], quote)
			sb.WriteString(" }")
		}
		sb.WriteString("])")
	case KHeap:
		fmt.Fprintf(sb, "<heap of %d>", v.H().len())
	case KGrid: // a call that builds it: grid("#.\n.#"), or grid([[1, 2], [3, 4]])
		g := v.G()
		if charGrid(g) {
			sb.WriteString("grid(" + strconv.Quote(gridText(g)) + ")")
			return
		}
		sb.WriteString("grid([")
		for r := 0; r < g.rows; r++ {
			if r > 0 {
				sb.WriteString(", ")
			}
			sb.WriteString("[")
			for c, x := range g.cells[r*g.cols : (r+1)*g.cols] {
				if c > 0 {
					sb.WriteString(", ")
				}
				show(sb, x, quote)
			}
			sb.WriteString("]")
		}
		sb.WriteString("])")
	case KRange:
		fmt.Fprintf(sb, "%d..%d", v.R().lo, v.R().hi)
	case KFrac:
		sb.WriteString(fracShow(v.fr().n, v.fr().d))
	case KData:
		ci := v.ctor()
		sb.WriteString(ci.Name)
		if v.nfields() == 0 {
			return
		}
		if ci.IsRecord {
			sb.WriteString(" { ")
			for i := 0; i < v.nfields(); i++ {
				if i > 0 {
					sb.WriteString(", ")
				}
				sb.WriteString(ci.Fields[i] + ": ")
				show(sb, v.field(i), quote)
			}
			sb.WriteString(" }")
			return
		}
		sb.WriteString("(")
		for i := 0; i < v.nfields(); i++ {
			if i > 0 {
				sb.WriteString(", ")
			}
			show(sb, v.field(i), quote)
		}
		sb.WriteString(")")
	case KFunc:
		if v.isBuiltin() {
			sb.WriteString("<builtin " + v.bi().Name + ">")
		} else {
			sb.WriteString("<fn " + v.clo().proto.Name + ">")
		}
	}
}

// Constructor ids of the built-in types, fixed by Compile's registerBuiltinTypes.
const (
	someID = iota
	noneID
	okID
	errID
	pairID
	posID
)

// layoutPad is 32 bytes of code that only keeps (*VM).run, the dispatch loop, starting on a 64-byte
// boundary; at 32 mod 64 the same instructions make AoC 2026 days 3 and 9 2-5% slower (DESIGN.md,
// "Composite map keys"). After changing this package, check the address `go tool nm` gives for
// lang.(*VM).run and keep or drop the pad so that it is a multiple of 64.
//
//go:noinline
func layoutPad(x int) int { return x*3 + 1 }

var _ = layoutPad(1)
