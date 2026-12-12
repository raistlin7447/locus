package lang

import (
	"fmt"
	"strings"
	"sync"
)

// Builtin signatures for the static checker. Each builtin has one or more alternatives, written as
// Locus types. Names that are not built-in types are type variables, instantiated afresh per call;
// `N` must be Int, Float or Frac. `Seq[T]` stands for List[T], Set[T], Map[T, _] (iterated by key) and Range
// (then T is Int), and expands into one alternative each. A call picks the alternatives its argument
// types fit; when arguments are not known yet, the choice waits until they are (see check.go).
var builtinSigSrc = map[string][]string{
	"print":     {"(T) -> Unit"},
	"read_file": {"(Text) -> Result[Text, Text]"},
	"trace":     {"(A, T) -> T"},
	"str":       {"(T) -> Text"},
	"show":      {"(T) -> Text"},
	"assert":    {"(Bool) -> Unit", "(Bool, T) -> Unit"},
	"fail":      {"(A) -> T"},
	"pair":      {"(A, B) -> Pair[A, B]"},
	"unwrap":    {"(Option[T]) -> T", "(Result[T, E]) -> T"},
	"unwrap_or": {"(Option[T], T) -> T", "(Result[T, E], T) -> T"},
	"is_some":   {"(Option[T]) -> Bool"},
	"is_none":   {"(Option[T]) -> Bool"},
	"is_ok":     {"(Result[T, E]) -> Bool"},
	"is_err":    {"(Result[T, E]) -> Bool"},

	"lines":          {"(Text) -> List[Text]"},
	"split":          {"(Text, Text) -> List[Text]"},
	"words":          {"(Text) -> List[Text]"},
	"trim":           {"(Text) -> Text"},
	"chars":          {"(Text) -> List[Text]"},
	"to_int":         {"(Text) -> Int", "(Frac) -> Int"},
	"parse_int":      {"(Text) -> Option[Int]"},
	"to_float":       {"(Int) -> Float", "(Float) -> Float", "(Frac) -> Float", "(Text) -> Float"},
	"ints":           {"(Text) -> List[Int]"},
	"starts_with":    {"(Text, Text) -> Bool"},
	"ends_with":      {"(Text, Text) -> Bool"},
	"replace":        {"(Text, Text, Text) -> Text"},
	"join":           {"(Seq[T], Text) -> Text"},
	"upper":          {"(Text) -> Text"},
	"lower":          {"(Text) -> Text"},
	"repeat":         {"(Text, Int) -> Text", "(T, Int) -> List[T]"},
	"char_code":      {"(Text) -> Int"},
	"from_char_code": {"(Int) -> Text"},
	"is_digit":       {"(Text) -> Bool"},

	"length":       {"(Text) -> Int", "(Seq[T]) -> Int", "(Heap[P, V]) -> Int"},
	"is_empty":     {"(Text) -> Bool", "(Seq[T]) -> Bool", "(Heap[P, V]) -> Bool"},
	"contains":     {"(Text, Text) -> Bool", "(Seq[T], T) -> Bool", "(Grid[T], Pos) -> Bool"},
	"get":          {"(List[T], Int) -> Option[T]", "(Map[K, V], K) -> Option[V]", "(Grid[T], Pos) -> Option[T]"},
	"get_or":       {"(List[T], Int, T) -> T", "(Map[K, V], K, V) -> V", "(Grid[T], Pos, T) -> T"},
	"first":        {"(Seq[T]) -> T"},
	"last":         {"(Seq[T]) -> T"},
	"slice":        {"(Text, Int, Int) -> Text", "(List[T], Int, Int) -> List[T]"},
	"take":         {"(Seq[T], Int) -> List[T]"},
	"drop":         {"(Seq[T], Int) -> List[T]"},
	"reverse":      {"(Text) -> Text", "(Seq[T]) -> List[T]"},
	"sort":         {"(Seq[T]) -> List[T]"},
	"sort_desc":    {"(Seq[T]) -> List[T]"},
	"sort_by":      {"(Seq[T], Fn(T) -> K) -> List[T]"},
	"sort_by_desc": {"(Seq[T], Fn(T) -> K) -> List[T]"},
	"map":          {"(Seq[T], Fn(T) -> U) -> List[U]"},
	"filter":       {"(Seq[T], Fn(T) -> Bool) -> List[T]"},
	"fold":         {"(Seq[T], A, Fn(A, T) -> A) -> A"},
	"scan":         {"(Seq[T], A, Fn(A, T) -> A) -> List[A]"},
	"any":          {"(Seq[T], Fn(T) -> Bool) -> Bool"},
	"all":          {"(Seq[T], Fn(T) -> Bool) -> Bool"},
	"count":        {"(Seq[T], Fn(T) -> Bool) -> Int", "(Grid[T], Fn(T) -> Bool) -> Int", "(Grid[T], T) -> Int"},
	"find":         {"(Seq[T], Fn(T) -> Bool) -> Option[T]"},
	"index_of":     {"(Text, Text) -> Option[Int]", "(Seq[T], T) -> Option[Int]"},
	"sum":          {"(Seq[N]) -> N"},
	"product":      {"(Seq[Int]) -> Int", "(Seq[Frac]) -> Frac"},
	"min":          {"(Seq[T]) -> T", "(T, T) -> T"},
	"max":          {"(Seq[T]) -> T", "(T, T) -> T"},
	"min_by":       {"(Seq[T], Fn(T) -> K) -> T"},
	"max_by":       {"(Seq[T], Fn(T) -> K) -> T"},
	"zip":          {"(Seq[A], Seq[B]) -> List[Pair[A, B]]"},
	"enumerate":    {"(Seq[T]) -> List[Pair[Int, T]]"},
	"to_list":      {"(Seq[T]) -> List[T]"},
	"unique":       {"(Seq[T]) -> List[T]"},
	"windows":      {"(Seq[T], Int) -> List[List[T]]"},
	"chunks":       {"(Seq[T], Int) -> List[List[T]]"},
	"pairs":        {"(Seq[T]) -> List[Pair[T, T]]"},
	"counts":       {"(Seq[T]) -> Map[T, Int]"},
	"bfs": {"(T, Fn(T) -> List[T]) -> Map[T, Int]", "(T, Fn(T) -> List[T], Int) -> Map[T, Int]",
		"(Seq[T], Fn(T) -> List[T]) -> Map[T, Int]", "(Seq[T], Fn(T) -> List[T], Int) -> Map[T, Int]"},
	"shortest": {"(T, Fn(T) -> List[T], Fn(T) -> Bool) -> Option[Int]", "(T, Fn(T) -> List[T], T) -> Option[Int]",
		"(T, Fn(T) -> List[T], Fn(T) -> Bool, Fn(T) -> Int) -> Option[Int]",
		"(Seq[T], Fn(T) -> List[T], Fn(T) -> Bool) -> Option[Int]",
		"(Seq[T], Fn(T) -> List[T], Fn(T) -> Bool, Fn(T) -> Int) -> Option[Int]"},
	"dijkstra": {"(T, Fn(T) -> List[Pair[T, Int]]) -> Map[T, Int]",
		"(T, Fn(T) -> List[Pair[T, Int]], Fn(T) -> Bool) -> Option[Int]",
		"(T, Fn(T) -> List[Pair[T, Int]], T) -> Option[Int]",
		"(T, Fn(T) -> List[Pair[T, Int]], Fn(T) -> Bool, Fn(T) -> Int) -> Option[Int]",
		"(Seq[T], Fn(T) -> List[Pair[T, Int]]) -> Map[T, Int]",
		"(Seq[T], Fn(T) -> List[Pair[T, Int]], Fn(T) -> Bool) -> Option[Int]"},
	"range": {"(Int, Int) -> List[Int]", "(Int, Int, Int) -> List[Int]"},

	"grid": {"(Text) -> Grid[Text]", "(List[Text]) -> Grid[Text]", "(List[List[T]]) -> Grid[T]",
		"(Int, Int, T) -> Grid[T]"},
	"rows":       {"(Grid[T]) -> Int"},
	"cols":       {"(Grid[T]) -> Int"},
	"positions":  {"(Grid[T], Fn(T) -> Bool) -> List[Pos]", "(Grid[T], T) -> List[Pos]"},
	"neighbors":  {"(Grid[T], Pos) -> List[Pos]"},
	"neighbors8": {"(Grid[T], Pos) -> List[Pos]"},

	"push":          {"(List[T], T) -> Unit", "(Heap[P, V], P, V) -> Unit"},
	"pop":           {"(List[T]) -> T", "(Heap[P, V]) -> Pair[P, V]"},
	"extend":        {"(List[T], Seq[T]) -> Unit"},
	"swap":          {"(List[T], Int, Int) -> Unit"},
	"sort_in_place": {"(List[T]) -> Unit"},

	"empty_map":  {"() -> Map[K, V]", "(V) -> Map[K, V]"},
	"empty_set":  {"() -> Set[T]"},
	"empty_heap": {"() -> Heap[P, V]"},
	"set_of":     {"(Text) -> Set[Text]", "(Seq[T]) -> Set[T]"},
	"map_of":     {"(Seq[Pair[K, V]]) -> Map[K, V]"},
	"keys":       {"(Map[K, V]) -> List[K]"},
	"values":     {"(Map[K, V]) -> List[V]"},
	"entries":    {"(Map[K, V]) -> List[Pair[K, V]]"},
	"union":      {"(Set[T], Set[T]) -> Set[T]"},
	"intersect":  {"(Set[T], Set[T]) -> Set[T]"},
	"difference": {"(Set[T], Set[T]) -> Set[T]"},
	"add":        {"(Set[T], T) -> Bool"},
	"remove":     {"(Set[T], T) -> Bool", "(Map[K, V], K) -> Bool"},
	"clear":      {"(List[T]) -> Unit", "(Set[T]) -> Unit", "(Map[K, V]) -> Unit", "(Heap[P, V]) -> Unit"},
	"retain": {"(List[T], Fn(T) -> Bool) -> Unit", "(Set[T], Fn(T) -> Bool) -> Unit",
		"(Map[K, V], Fn(K, V) -> Bool) -> Unit"},

	"abs":       {"(N) -> N"},
	"sign":      {"(Int) -> Int", "(Frac) -> Int"},
	"frac":      {"(Int) -> Frac", "(Int, Int) -> Frac"},
	"num":       {"(Frac) -> Int"},
	"den":       {"(Frac) -> Int"},
	"is_int":    {"(Frac) -> Bool"},
	"pow":       {"(Int, Int) -> Int", "(Float, Float) -> Float"},
	"gcd":       {"(Int, Int) -> Int"},
	"div_ceil":  {"(Int, Int) -> Int"},
	"to_base":   {"(Int, Int) -> Text"},
	"from_base": {"(Text, Int) -> Int"},
	"lcm":       {"(Int, Int) -> Int"},
	"sqrt":      {"(Int) -> Float", "(Float) -> Float"},
	"isqrt":     {"(Int) -> Int"},
	"floor":     {"(Int) -> Int", "(Float) -> Int", "(Frac) -> Int"},
	"ceil":      {"(Int) -> Int", "(Float) -> Int", "(Frac) -> Int"},
	"round":     {"(Int) -> Int", "(Float) -> Int", "(Frac) -> Int"},
	"trunc":     {"(Int) -> Int", "(Float) -> Int", "(Frac) -> Int"},

	"bit_count":      {"(Int) -> Int"},
	"trailing_zeros": {"(Int) -> Int"},

	"solve": {"(List[List[Int]], List[Int]) -> Option[List[Frac]]",
		"(List[List[Int]], List[Frac]) -> Option[List[Frac]]",
		"(List[List[Frac]], List[Int]) -> Option[List[Frac]]",
		"(List[List[Frac]], List[Frac]) -> Option[List[Frac]]",
		"(List[Map[K, Int]], List[Int]) -> Option[Map[K, Frac]]",
		"(List[Map[K, Int]], List[Frac]) -> Option[Map[K, Frac]]",
		"(List[Map[K, Frac]], List[Int]) -> Option[Map[K, Frac]]",
		"(List[Map[K, Frac]], List[Frac]) -> Option[Map[K, Frac]]"},
}

// Builtins whose argument is a sequence of sequences are typed by code (see check.go), since `Seq`
// inside `Seq` would need the inner choice to wait for a lambda's result. So is `bfs`, whose first
// argument is one state or a List or Set of them, told apart by the states `next` takes (its
// signatures above are for messages and `view`).
var customBuiltins = map[string]bool{"flat_map": true, "flatten": true, "transpose": true, "bfs": true,
	"shortest": true, "dijkstra": true}

type bsig struct {
	params []*TypeExpr
	ret    *TypeExpr
	src    string // as written, for messages
}

var (
	sigMu   sync.Mutex
	sigMemo = map[string][]bsig{}
)

// builtinSigs returns name's alternatives, parsed on first use: parsing them all cost 0.35 ms and
// 3,800 allocations at every start-up, and a program calls a few dozen builtins at most.
func builtinSigs(name string) []bsig {
	sigMu.Lock()
	defer sigMu.Unlock()
	if s, ok := sigMemo[name]; ok {
		return s
	}
	var out []bsig
	for _, src := range builtinSigSrc[name] {
		params, ret := parseSig(src)
		for _, alt := range expandSeq(append(params, ret), 0) {
			out = append(out, bsig{params: alt[:len(alt)-1], ret: alt[len(alt)-1], src: name + src})
		}
	}
	sigMemo[name] = out
	return out
}

func init() {
	// builtins.go's init has run (files initialize in name order): every public builtin needs a type.
	// TestBuiltinSigsParse checks that each signature parses.
	for _, b := range builtinList {
		if !strings.HasPrefix(b.Name, "__") && builtinSigSrc[b.Name] == nil && !customBuiltins[b.Name] {
			panic("builtin " + b.Name + " has no signature in sigs.go")
		}
	}
}

func parseSig(src string) ([]*TypeExpr, *TypeExpr) {
	toks, d := Lex("<builtin>", src)
	if d != nil {
		panic(d.Error())
	}
	p := &parser{file: "<builtin>", toks: toks}
	var params []*TypeExpr
	p.expectPunct("(")
	for !p.isPunct(")") {
		params = append(params, p.typeExpr())
		if !p.accept(TPunct, ",") {
			break
		}
	}
	p.expectPunct(")")
	p.expectPunct("->")
	return params, p.typeExpr()
}

// isTypeVar reports whether a name in a builtin signature is a type variable.
func isTypeVar(name string) bool { return !builtinTypeNames[name] && name != "Seq" }

// expandSeq replaces the first `Seq[X]` in ts with each kind of sequence, recursively.
func expandSeq(ts []*TypeExpr, fresh int) [][]*TypeExpr {
	var path []int
	var find func(t *TypeExpr) bool
	find = func(t *TypeExpr) bool {
		if t.Name == "Seq" {
			return true
		}
		for i, a := range t.Args {
			path = append(path, i)
			if find(a) {
				return true
			}
			path = path[:len(path)-1]
		}
		return false
	}
	at := -1
	for i, t := range ts {
		path = nil
		if find(t) {
			at = i
			break
		}
	}
	if at < 0 {
		return [][]*TypeExpr{ts}
	}
	seq := ts[at]
	for _, i := range path {
		seq = seq.Args[i]
	}
	x := seq.Args[0]
	w := &TypeExpr{Name: fmt.Sprintf("Seq%dValue", fresh)}
	kinds := []*TypeExpr{{Name: "List", Args: []*TypeExpr{x}}, {Name: "Set", Args: []*TypeExpr{x}},
		{Name: "Map", Args: []*TypeExpr{x, w}}}
	var out [][]*TypeExpr
	for _, k := range kinds {
		out = append(out, expandSeq(replaceAt(ts, at, path, k), fresh+1)...)
	}
	if len(x.Args) == 0 && (isTypeVar(x.Name) || x.Name == "Int") {
		// A Range yields Ints: the element variable becomes Int everywhere, and Seq[Int] takes one too.
		r := replaceAt(ts, at, path, &TypeExpr{Name: "Range"})
		for i := range r {
			r[i] = substTE(r[i], x.Name, &TypeExpr{Name: "Int"})
		}
		out = append(out, expandSeq(r, fresh+1)...)
	}
	return out
}

func replaceAt(ts []*TypeExpr, at int, path []int, with *TypeExpr) []*TypeExpr {
	var rep func(t *TypeExpr, path []int) *TypeExpr
	rep = func(t *TypeExpr, path []int) *TypeExpr {
		if len(path) == 0 {
			return with
		}
		cp := *t
		cp.Args = append([]*TypeExpr{}, t.Args...)
		cp.Args[path[0]] = rep(t.Args[path[0]], path[1:])
		return &cp
	}
	out := append([]*TypeExpr{}, ts...)
	out[at] = rep(ts[at], path)
	return out
}

func substTE(t *TypeExpr, name string, with *TypeExpr) *TypeExpr {
	if t.Name == name && len(t.Args) == 0 {
		return with
	}
	cp := *t
	cp.Args = nil
	for _, a := range t.Args {
		cp.Args = append(cp.Args, substTE(a, name, with))
	}
	return &cp
}

// sigTy instantiates a signature type, creating each variable in env on first use.
func sigTy(t *TypeExpr, env map[string]*Ty) *Ty {
	if len(t.Args) == 0 && isTypeVar(t.Name) {
		v, ok := env[t.Name]
		if !ok {
			v = newVar()
			env[t.Name] = v
		}
		return v
	}
	args := make([]*Ty, len(t.Args))
	for i, a := range t.Args {
		args[i] = sigTy(a, env)
	}
	return &Ty{name: t.Name, args: args}
}

// fit reports whether a value of type a can be passed where the signature expects p. sure is false
// when that depends on a variable of a not bound yet; loose counts known parts of a matched only by a
// type variable of p, so a smaller count means a more specific alternative.
func fit(p *TypeExpr, a *Ty) (ok, sure bool, loose int) {
	a = a.prune()
	if len(p.Args) == 0 && isTypeVar(p.Name) {
		if !a.isVar() {
			loose = 1
		}
		return true, true, loose
	}
	if a.isVar() {
		return true, false, 0
	}
	if a.rigid || a.name != p.Name || len(a.args) != len(p.Args) {
		return false, true, 0
	}
	sure = true
	for i, pa := range p.Args {
		ok, s, l := fit(pa, a.args[i])
		if !ok {
			return false, true, 0
		}
		sure = sure && s
		loose += l
	}
	return true, sure, loose
}

// sigList describes a builtin's alternatives for a message, with Seq written once.
func sigList(name string) string {
	var out []string
	for _, s := range builtinSigSrc[name] {
		out = append(out, "`"+name+strings.TrimSpace(s)+"`")
	}
	return strings.Join(out, ", ")
}
