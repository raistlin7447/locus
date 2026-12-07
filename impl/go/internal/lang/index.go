package lang

import (
	"sort"
	"strings"
)

// The analysis behind `locus query`, `locus view` and `locus rename` (spec/CLI.md): every top-level name a
// program declares, where it is declared, and every place the checker resolved a name to it. References
// come from check.go's name resolution, so a local, parameter or field that happens to share a name with
// a def is never one of them.

// Symbol kinds.
const (
	SymDef     = "def"
	SymConst   = "const"
	SymType    = "type"
	SymCtor    = "ctor"
	SymField   = "field" // named Type.field
	SymTest    = "test"
	SymBuiltin = "builtin"
)

// How a reference names its target.
const (
	UseCall       = "call"        // f(x), x.f(), Ctor(x)
	UseValue      = "value"       // f, Ctor or a const used as a value
	UseType       = "type"        // a type annotation
	UsePattern    = "pattern"     // a constructor in a pattern
	UseRecord     = "record"      // Type { ... }
	UseField      = "field"       // x.field
	UseFieldInit  = "field_init"  // Type { field: ... } or x with { field: ... }
	UseTestClause = "test_clause" // a def's `test` clause
)

// Sym is a top-level name: a def, const, type, constructor, field (Type.field), test or builtin. A
// record's type and constructor are two symbols with one name.
type Sym struct{ Kind, Name string }

func fieldSym(typ, field string) Sym { return Sym{SymField, typ + "." + field} }

// Ref is one resolved use of To inside the definition From. Pos is where the name is spelled.
type Ref struct {
	From, To Sym
	Pos      Pos
	Use      string
}

func (k *checker) ref(to Sym, pos Pos, use string) {
	if k.c.wantRefs {
		k.c.refs = append(k.c.refs, Ref{k.from, to, pos, use})
	}
}

// typeRefs records the declared types an annotation names, resolving names as tyOf does.
func (k *checker) typeRefs(te *TypeExpr) { k.c.typeRefs(k.from, te, k.tenv) }

func (c *compiler) typeRefs(from Sym, te *TypeExpr, tparams map[string]*Ty) {
	if !c.wantRefs || te == nil {
		return
	}
	if _, isParam := tparams[te.Name]; (!isParam || len(te.Args) > 0) && c.tdecls[te.Name] != nil {
		c.refs = append(c.refs, Ref{from, Sym{SymType, te.Name}, te.Pos, UseType})
	}
	for _, a := range te.Args {
		c.typeRefs(from, a, tparams)
	}
}

// declRefs records the references the checker does not see: field types in type declarations and the
// tests a def's `test` clause names.
func (c *compiler) declRefs() {
	if !c.wantRefs {
		return
	}
	for _, td := range c.mod.Types {
		if c.tdecls[td.Name] != td {
			continue
		}
		env := map[string]*Ty{}
		for _, p := range td.TParams {
			env[p] = nil
		}
		from := Sym{SymType, td.Name}
		for _, f := range td.Fields {
			c.typeRefs(from, f.Type, env)
		}
		for _, cd := range td.Ctors {
			for _, f := range cd.Fields {
				c.typeRefs(from, f.Type, env)
			}
		}
	}
	tests := map[string]bool{}
	for _, t := range c.mod.Tests {
		tests[t.Name] = true
	}
	for _, d := range c.mod.Defs {
		for i, tn := range d.Tests {
			if tests[tn] {
				c.refs = append(c.refs, Ref{Sym{SymDef, d.Name}, Sym{SymTest, tn}, d.TestPos[i], UseTestClause})
			}
		}
	}
}

// Decl is where a symbol is declared. Sites are the positions that spell its name: a def's name and
// the label of its `end`, a field's name in each constructor that has it, and so on.
type Decl struct {
	Sym   Sym
	Pos   Pos   // start of the declaration (`def`, `type`, `const`, `test`)
	Sites []Pos // where the declaration spells the name
	Def   *Def
	Type  *TypeDecl // for types, constructors and fields: the type that declares them
	Const *ConstDecl
	Test  *TestDecl
}

// Analysis is one file's program with its declarations and resolved references.
type Analysis struct {
	File     string
	Src      string // the source as lexed: without a byte-order mark
	BOM      bool
	Mod      *Module
	Refs     []Ref
	Decls    map[Sym]*Decl
	Order    []Sym // declarations in source order
	Toks     []Token
	Comments []Comment
	ConstTy  map[string]string // each constant's inferred type
	lineOff  []int
}

// Analyze parses and checks a file and indexes it. It returns the diagnostics instead when the program
// does not compile, since references in a broken program may be missing.
func Analyze(file, src string) (*Analysis, []*Diag) {
	ix := &Analysis{File: file, Decls: map[Sym]*Decl{}, ConstTy: map[string]string{}}
	if strings.HasPrefix(src, "\xef\xbb\xbf") {
		ix.BOM, src = true, src[3:]
	}
	ix.Src = src
	toks, comments, d := LexAll(file, src)
	if d != nil {
		return nil, []*Diag{d}
	}
	ix.Toks, ix.Comments = toks, comments
	mod, d := Parse(file, src)
	if d != nil {
		return nil, []*Diag{d}
	}
	ix.Mod = mod
	c := compile(mod, true)
	if len(c.diags) > 0 {
		return nil, c.diags
	}
	for name, t := range c.constTy {
		ix.ConstTy[name] = t.prune().String()
	}
	ix.lineOff = []int{0}
	for i := 0; i < len(src); i++ {
		if src[i] == '\n' {
			ix.lineOff = append(ix.lineOff, i+1)
		}
	}
	ix.Refs = dedupRefs(c.refs)
	ix.collectDecls()
	return ix, nil
}

// dedupRefs drops repeats (a pending check can resolve a field twice) and sorts by position.
func dedupRefs(refs []Ref) []Ref {
	seen := map[Ref]bool{}
	var out []Ref
	for _, r := range refs {
		if !seen[r] {
			seen[r] = true
			out = append(out, r)
		}
	}
	sort.SliceStable(out, func(i, j int) bool { return posLess(out[i].Pos, out[j].Pos) })
	return out
}

func posLess(a, b Pos) bool { return a.Line < b.Line || a.Line == b.Line && a.Col < b.Col }

func (ix *Analysis) add(d *Decl) {
	if old := ix.Decls[d.Sym]; old != nil {
		old.Sites = append(old.Sites, d.Sites...)
		return
	}
	ix.Decls[d.Sym] = d
	ix.Order = append(ix.Order, d.Sym)
}

func (ix *Analysis) collectDecls() {
	for _, d := range ix.Mod.Defs {
		ix.add(&Decl{Sym: Sym{SymDef, d.Name}, Pos: d.Pos, Sites: []Pos{d.NamePos, d.EndPos}, Def: d})
	}
	for _, td := range ix.Mod.Types {
		ix.add(&Decl{Sym: Sym{SymType, td.Name}, Pos: td.Pos, Sites: []Pos{td.NamePos, td.EndPos}, Type: td})
		if !td.IsUnion {
			ix.add(&Decl{Sym: Sym{SymCtor, td.Name}, Pos: td.Pos, Sites: []Pos{td.NamePos, td.EndPos}, Type: td})
		}
		fields := td.Fields
		for _, cd := range td.Ctors {
			ix.add(&Decl{Sym: Sym{SymCtor, cd.Name}, Pos: td.Pos, Sites: []Pos{cd.Pos}, Type: td})
			fields = append(append([]Param{}, fields...), cd.Fields...)
		}
		for _, f := range fields {
			if f.Name != "" {
				ix.add(&Decl{Sym: fieldSym(td.Name, f.Name), Pos: td.Pos, Sites: []Pos{f.Pos}, Type: td})
			}
		}
	}
	for _, k := range ix.Mod.Consts {
		ix.add(&Decl{Sym: Sym{SymConst, k.Name}, Pos: k.Pos, Sites: []Pos{k.NamePos}, Const: k})
	}
	for _, t := range ix.Mod.Tests {
		ix.add(&Decl{Sym: Sym{SymTest, t.Name}, Pos: t.Pos, Sites: []Pos{t.NamePos, t.EndPos}, Test: t})
	}
	sort.SliceStable(ix.Order, func(i, j int) bool {
		return posLess(ix.Decls[ix.Order[i]].Pos, ix.Decls[ix.Order[j]].Pos)
	})
}

// Offset is the byte offset of a position in ix.Src.
func (ix *Analysis) Offset(p Pos) int {
	if p.Line < 1 || p.Line > len(ix.lineOff) {
		return len(ix.Src)
	}
	return min(ix.lineOff[p.Line-1]+p.Col-1, len(ix.Src))
}

// Lookup finds the declared symbols a query names: `Type.field` for a field, otherwise every def,
// const, type, constructor and test with that name. A name that is only a builtin is a builtin.
func (ix *Analysis) Lookup(name string) []Sym {
	var out []Sym
	if strings.Contains(name, ".") {
		if ix.Decls[Sym{SymField, name}] != nil {
			out = append(out, Sym{SymField, name})
		}
		return out
	}
	for _, k := range []string{SymDef, SymConst, SymType, SymCtor, SymTest} {
		if ix.Decls[Sym{k, name}] != nil {
			out = append(out, Sym{k, name})
		}
	}
	if len(out) == 0 && IsBuiltin(name) {
		out = append(out, Sym{SymBuiltin, name})
	}
	return out
}

// Owner is the definition a symbol belongs to in the dependency graph: a constructor or field belongs
// to its type.
func (ix *Analysis) Owner(s Sym) Sym {
	if s.Kind == SymCtor || s.Kind == SymField {
		if d := ix.Decls[s]; d != nil && d.Type != nil {
			return Sym{SymType, d.Type.Name}
		}
	}
	return s
}

// Source is the text of a declaration, from its leading `//` comment lines to its terminator.
func (ix *Analysis) Source(d *Decl) string {
	start := ix.leadingComments(d.Pos)
	end := len(ix.Src)
	switch {
	case d.Def != nil:
		end = ix.Offset(d.Def.EndPos) + len(d.Def.Name)
	case d.Type != nil:
		end = ix.Offset(d.Type.EndPos) + len(d.Type.Name)
	case d.Test != nil:
		end = ix.Offset(d.Test.EndPos) + len(d.Test.Name)
	case d.Const != nil:
		end = ix.tokenEndAfter(d.Const.X)
	}
	return ix.Src[start:end]
}

// Header is a def's text up to `body` (signature, effects, contracts, why and tests) with its leading
// comment; for anything else it is Source.
func (ix *Analysis) Header(d *Decl) string {
	if d.Def == nil {
		return ix.Source(d)
	}
	return strings.TrimRight(ix.Src[ix.leadingComments(d.Pos):ix.Offset(d.Def.BodyPos)], " \t\r\n")
}

// leadingComments is the offset where the run of whole-line comments just above p begins, or p's line.
func (ix *Analysis) leadingComments(p Pos) int {
	line := p.Line
	for line > 1 {
		prev := ix.Src[ix.lineOff[line-2] : ix.lineOff[line-1]-1]
		if !strings.HasPrefix(strings.TrimSpace(prev), "//") {
			break
		}
		line--
	}
	return ix.lineOff[line-1]
}

// tokenEndAfter is the end offset of the last token of an expression: the token before the first one
// that starts a new top-level declaration after it.
func (ix *Analysis) tokenEndAfter(e Expr) int {
	start := ix.Offset(e.P())
	end := start
	for _, t := range ix.Toks {
		if t.Off < start {
			continue
		}
		if t.Kind == TEOF || t.Off > start && t.NL && t.Kind == TKeyword &&
			(t.Text == "def" || t.Text == "type" || t.Text == "const" || t.Text == "test" || t.Text == "private") {
			break
		}
		end = t.End
	}
	return end
}

// IsBuiltin reports whether name is a standard library function.
func IsBuiltin(name string) bool {
	_, ok := builtinIndex[name]
	return ok && !strings.HasPrefix(name, "__")
}

// BuiltinSignatures lists a builtin's typed signatures, such as `length(Text) -> Int`.
func BuiltinSignatures(name string) []string {
	var out []string
	for _, s := range builtinSigSrc[name] {
		out = append(out, name+strings.TrimSpace(s))
	}
	if s, ok := customSigs[name]; ok {
		out = append(out, name+s)
	}
	return out
}

// customSigs describe the builtins that check.go types by code (customBuiltin).
var customSigs = map[string]string{"flat_map": "(Seq[T], Fn(T) -> Seq[U]) -> List[U]",
	"flatten": "(Seq[Seq[T]]) -> List[T]", "transpose": "(Seq[Seq[T]]) -> List[List[T]]"}

// BuiltinEffect is the effect a builtin needs, or "".
func BuiltinEffect(name string) string {
	if !IsBuiltin(name) {
		return ""
	}
	return builtinList[builtinIndex[name]].Effect
}

// Closest is the candidate nearest to name by edit distance, if any is within 2 edits.
func Closest(name string, candidates []string) string {
	best, bd := "", 3
	sort.Strings(candidates)
	for _, c := range candidates {
		if d := editDistance(name, c); d < bd {
			best, bd = c, d
		}
	}
	return best
}

// IsKeyword reports whether s is a reserved word.
func IsKeyword(s string) bool { return keywords[s] }

// IsBuiltinType reports whether s names a built-in type (Int, List, Option...).
func IsBuiltinType(s string) bool {
	return builtinTypeNames[s] || s == "Fn" || s == "Option" || s == "Result" || s == "Pair"
}

// IsBuiltinCtor reports whether s is a built-in constructor (Some, None, Ok, Err, Pair).
func IsBuiltinCtor(s string) bool {
	return s == "Some" || s == "None" || s == "Ok" || s == "Err" || s == "Pair"
}

// IsSnake and IsPascal are the naming rules for values and for types and constructors.
func IsSnake(s string) bool  { return isSnake(s) }
func IsPascal(s string) bool { return isPascal(s) }

// PosOf is the position of a byte offset in a.Src.
func (a *Analysis) PosOf(off int) Pos {
	line := sort.Search(len(a.lineOff), func(i int) bool { return a.lineOff[i] > off })
	return Pos{Line: line, Col: off - a.lineOff[line-1] + 1}
}

// Line is the text of a 1-based line, trimmed.
func (a *Analysis) Line(n int) string {
	if n < 1 || n > len(a.lineOff) {
		return ""
	}
	end := len(a.Src)
	if n < len(a.lineOff) {
		end = a.lineOff[n] - 1
	}
	return strings.TrimSpace(a.Src[a.lineOff[n-1]:end])
}
