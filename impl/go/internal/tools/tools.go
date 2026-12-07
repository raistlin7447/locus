// Package tools implements `locus query`, `locus view` and `locus rename` (spec/CLI.md) on top of the
// checker's resolved references (lang.Analyze). Each file is its own program: Locus has no imports yet.
package tools

import (
	"encoding/json"
	"fmt"
	"io"
	"os"
	"regexp"
	"sort"
	"strings"

	"locus/internal/lang"
)

// Opts are the CLI flags these commands take.
type Opts struct {
	JSON   bool
	DryRun bool
}

// Env is where a command writes; tests capture it.
type Env struct {
	Out, Err io.Writer
	Opts     Opts
}

// emit prints one JSON object per line, keys sorted, with `<`, `>` and `&` left as they are (source
// text is full of `->`).
func (e *Env) emit(m map[string]any) {
	enc := json.NewEncoder(e.Out)
	enc.SetEscapeHTML(false)
	enc.Encode(m)
}

// fail reports a tool diagnostic (file and pos may be empty) and returns exit code 1.
func (e *Env) fail(code, file string, pos lang.Pos, fix, format string, args ...any) int {
	e.diags([]*lang.Diag{{Code: code, File: file, Pos: pos, Msg: fmt.Sprintf(format, args...), Fix: fix}})
	return 1
}

func (e *Env) diags(ds []*lang.Diag) {
	for _, d := range ds {
		if e.Opts.JSON {
			fmt.Fprintln(e.Out, d.JSON())
		} else {
			fmt.Fprintln(e.Err, d.Error())
		}
	}
}

func span(p lang.Pos) map[string]int { return map[string]int{"line": p.Line, "col": p.Col} }

// load analyzes every file; it reports diagnostics and returns nil if any file does not compile.
func (e *Env) load(files []string) []*lang.Analysis {
	var out []*lang.Analysis
	ok := true
	for _, f := range files {
		src, err := os.ReadFile(f)
		if err != nil {
			e.diags([]*lang.Diag{{Code: "E-IO", File: f, Msg: err.Error()}})
			ok = false
			continue
		}
		ix, ds := lang.Analyze(f, string(src))
		if len(ds) > 0 {
			e.diags(ds)
			ok = false
			continue
		}
		out = append(out, ix)
	}
	if !ok {
		return nil
	}
	return out
}

func symText(s lang.Sym) string { return s.Kind + " " + s.Name }

// ---- query ----

// QueryKinds are the kinds `locus query` answers.
var QueryKinds = []string{"callers", "deps", "dependents", "effects-of"}

// Query runs `locus query <kind> <name> <file>...`.
func Query(e *Env, kind, name string, files []string) int {
	ixs := e.load(files)
	if ixs == nil {
		return 1
	}
	found := false
	for _, ix := range ixs {
		syms := ix.Lookup(name)
		if len(syms) == 0 {
			continue
		}
		found = true
		switch kind {
		case "callers":
			e.callers(ix, syms)
		case "deps":
			e.deps(ix, owners(ix, syms))
		case "dependents":
			e.dependents(ix, name, syms)
		case "effects-of":
			e.effectsOf(ix, syms)
		}
	}
	if !found {
		return e.unknown(ixs, name, files)
	}
	return 0
}

// unknown reports a name no file declares, suggesting a field's full name or the nearest declared name.
func (e *Env) unknown(ixs []*lang.Analysis, name string, files []string) int {
	var fields, names []string
	for _, ix := range ixs {
		for _, s := range ix.Order {
			names = append(names, s.Name)
			if _, f, ok := strings.Cut(s.Name, "."); ok && f == name {
				fields = append(fields, "`"+s.Name+"`")
			}
		}
	}
	fix := ""
	if len(fields) > 0 {
		fix = "a field is named with its type: " + strings.Join(fields, " or ")
	} else if c := lang.Closest(name, names); c != "" {
		fix = "did you mean `" + c + "`?"
	}
	return e.fail("E-QUERY-UNKNOWN", strings.Join(files, ", "), lang.Pos{}, fix,
		"`%s` is not declared in %s", name, strings.Join(files, ", "))
}

// owners maps symbols to the definitions that hold them (a constructor or field to its type).
func owners(ix *lang.Analysis, syms []lang.Sym) []lang.Sym {
	var out []lang.Sym
	seen := map[lang.Sym]bool{}
	for _, s := range syms {
		if s.Kind == lang.SymBuiltin {
			continue
		}
		o := ix.Owner(s)
		if !seen[o] {
			seen[o] = true
			out = append(out, o)
		}
	}
	return out
}

func isTarget(syms []lang.Sym, s lang.Sym) bool {
	for _, t := range syms {
		if t == s {
			return true
		}
	}
	return false
}

func (e *Env) callers(ix *lang.Analysis, syms []lang.Sym) {
	for _, r := range ix.Refs {
		if !isTarget(syms, r.To) {
			continue
		}
		if e.Opts.JSON {
			e.emit(map[string]any{"kind": "ref", "file": ix.File, "span": span(r.Pos), "name": r.To.Name,
				"target_kind": r.To.Kind, "from": r.From.Name, "from_kind": r.From.Kind, "use": r.Use})
			continue
		}
		target := ""
		if len(syms) > 1 {
			target = " of " + symText(r.To)
		}
		fmt.Fprintf(e.Out, "%s:%d:%d  %s  %s%s\n", ix.File, r.Pos.Line, r.Pos.Col, symText(r.From), r.Use, target)
	}
}

type dep struct {
	to    lang.Sym
	first lang.Pos
	uses  int
}

// directDeps lists what owner references, in order of first use.
func directDeps(ix *lang.Analysis, owner lang.Sym) []*dep {
	var out []*dep
	byTo := map[lang.Sym]*dep{}
	for _, r := range ix.Refs {
		if r.From != owner {
			continue
		}
		d := byTo[r.To]
		if d == nil {
			d = &dep{to: r.To, first: r.Pos}
			byTo[r.To] = d
			out = append(out, d)
		}
		d.uses++
	}
	return out
}

func (e *Env) deps(ix *lang.Analysis, os []lang.Sym) {
	for _, o := range os {
		for _, d := range directDeps(ix, o) {
			if e.Opts.JSON {
				e.emit(map[string]any{"kind": "dep", "file": ix.File, "name": o.Name, "from_kind": o.Kind,
					"target": d.to.Name, "target_kind": d.to.Kind, "uses": d.uses, "span": span(d.first)})
				continue
			}
			plural := "s"
			if d.uses == 1 {
				plural = ""
			}
			fmt.Fprintf(e.Out, "%s:%d:%d  %s  (%d use%s)\n", ix.File, d.first.Line, d.first.Col, symText(d.to),
				d.uses, plural)
		}
	}
}

// dependents lists every definition that reaches one of syms through references, nearest first.
func (e *Env) dependents(ix *lang.Analysis, name string, syms []lang.Sym) {
	// Edges run from a definition to the owners of what it references.
	callersOf := map[lang.Sym][]lang.Sym{}
	for _, r := range ix.Refs {
		to := ix.Owner(r.To)
		callersOf[to] = append(callersOf[to], r.From)
	}
	depth := map[lang.Sym]int{}
	var frontier []lang.Sym
	for _, s := range syms {
		frontier = append(frontier, s, ix.Owner(s))
	}
	for _, s := range frontier {
		depth[s] = 0
	}
	var found []lang.Sym
	for d := 1; len(frontier) > 0; d++ {
		var next []lang.Sym
		for _, s := range frontier {
			for _, c := range callersOf[s] {
				if _, seen := depth[c]; !seen {
					depth[c] = d
					next = append(next, c)
					found = append(found, c)
				}
			}
		}
		frontier = next
	}
	pos := func(s lang.Sym) lang.Pos {
		if d := ix.Decls[s]; d != nil {
			return d.Pos
		}
		return lang.Pos{}
	}
	sort.SliceStable(found, func(i, j int) bool {
		a, b := found[i], found[j]
		if depth[a] != depth[b] {
			return depth[a] < depth[b]
		}
		pa, pb := pos(a), pos(b)
		return pa.Line < pb.Line || pa.Line == pb.Line && pa.Col < pb.Col
	})
	for _, s := range found {
		p := pos(s)
		if e.Opts.JSON {
			e.emit(map[string]any{"kind": "dependent", "file": ix.File, "name": name, "from": s.Name,
				"from_kind": s.Kind, "depth": depth[s], "span": span(p)})
			continue
		}
		fmt.Fprintf(e.Out, "%s:%d:%d  %s  (depth %d)\n", ix.File, p.Line, p.Col, symText(s), depth[s])
	}
}

// effectsOf lists each effect a def declares (or a builtin needs) and the direct callees that need it.
func (e *Env) effectsOf(ix *lang.Analysis, syms []lang.Sym) {
	for _, s := range syms {
		var declared []string
		switch s.Kind {
		case lang.SymDef:
			declared = ix.Decls[s].Def.Effects
		case lang.SymBuiltin:
			if eff := lang.BuiltinEffect(s.Name); eff != "" {
				declared = []string{eff}
			}
		default:
			continue // constants, types and tests are pure
		}
		if len(declared) == 0 && !e.Opts.JSON {
			fmt.Fprintf(e.Out, "%s is pure\n", symText(s))
		}
		for _, eff := range declared {
			via := []string{}
			seen := map[string]bool{}
			for _, r := range ix.Refs {
				if r.From != s || seen[r.To.Name] || !needs(ix, r.To, eff) {
					continue
				}
				seen[r.To.Name] = true
				via = append(via, r.To.Name)
			}
			if e.Opts.JSON {
				e.emit(map[string]any{"kind": "effect", "file": ix.File, "name": s.Name, "from_kind": s.Kind,
					"effect": eff, "via": via})
				continue
			}
			line := fmt.Sprintf("%s  %s", symText(s), eff)
			switch {
			case len(via) > 0:
				line += "  via " + strings.Join(via, ", ")
			case s.Kind == lang.SymDef:
				line += "  (declared, not needed by any call)"
			}
			fmt.Fprintln(e.Out, line)
		}
	}
}

func needs(ix *lang.Analysis, s lang.Sym, eff string) bool {
	switch s.Kind {
	case lang.SymBuiltin:
		return lang.BuiltinEffect(s.Name) == eff
	case lang.SymDef:
		for _, x := range ix.Decls[s].Def.Effects {
			if x == eff {
				return true
			}
		}
	}
	return false
}

// ---- view ----

// View runs `locus view <name> <file>...`: the definition, then what it uses.
func View(e *Env, name string, files []string) int {
	ixs := e.load(files)
	if ixs == nil {
		return 1
	}
	found := false
	for _, ix := range ixs {
		syms := ix.Lookup(name)
		os := owners(ix, syms)
		if len(os) == 0 {
			continue
		}
		found = true
		for _, o := range os {
			e.view(ix, o)
		}
	}
	if !found {
		if lang.IsBuiltin(name) {
			return e.fail("E-QUERY-UNKNOWN", "", lang.Pos{}, "", "`%s` is a builtin: %s", name,
				strings.Join(lang.BuiltinSignatures(name), ", "))
		}
		return e.unknown(ixs, name, files)
	}
	return 0
}

func (e *Env) view(ix *lang.Analysis, o lang.Sym) {
	d := ix.Decls[o]
	var usedBy []string
	seen := map[lang.Sym]bool{o: true}
	for _, r := range ix.Refs {
		if ix.Owner(r.To) == o && !seen[r.From] {
			seen[r.From] = true
			usedBy = append(usedBy, symText(r.From))
		}
	}
	if e.Opts.JSON {
		e.emit(map[string]any{"kind": "view", "file": ix.File, "name": o.Name, "def_kind": o.Kind,
			"span": span(d.Pos), "source": ix.Source(d), "used_by": orEmpty(usedBy)})
	} else {
		fmt.Fprintf(e.Out, "// %s  (%s:%d)\n", symText(o), ix.File, d.Pos.Line)
		if len(usedBy) > 0 {
			fmt.Fprintf(e.Out, "// used by: %s\n", strings.Join(usedBy, ", "))
		}
		fmt.Fprintln(e.Out, ix.Source(d))
	}
	shown := map[lang.Sym]bool{o: true}
	for _, dp := range directDeps(ix, o) {
		t := ix.Owner(dp.to)
		if shown[t] {
			continue
		}
		shown[t] = true
		ctx := map[string]any{"kind": "context", "file": ix.File, "name": o.Name, "target": t.Name,
			"target_kind": t.Kind}
		var title, text string
		if t.Kind == lang.SymBuiltin {
			sigs := lang.BuiltinSignatures(t.Name)
			text = strings.Join(sigs, "\n")
			title = "builtin " + t.Name
			if eff := lang.BuiltinEffect(t.Name); eff != "" {
				ctx["effect"] = eff
				title += "  (effect " + eff + ")"
			}
		} else {
			td := ix.Decls[t]
			if td == nil {
				// A built-in type such as Option or Pair.
				title, text = "type "+t.Name+"  (built in)", ""
			} else {
				text = contextText(ix, td)
				title = fmt.Sprintf("%s  (%s:%d)", symText(t), ix.File, td.Pos.Line)
				ctx["span"] = span(td.Pos)
			}
		}
		ctx["source"] = text
		if e.Opts.JSON {
			e.emit(ctx)
			continue
		}
		fmt.Fprintf(e.Out, "\n// uses %s\n", title)
		if text != "" {
			fmt.Fprintln(e.Out, text)
		}
	}
}

// contextText is what view shows of something the viewed definition uses: a def's header, a type's or
// test's whole declaration, and a constant's declaration unless it runs past three lines.
func contextText(ix *lang.Analysis, d *lang.Decl) string {
	if d.Const != nil {
		src := ix.Source(d)
		if strings.Count(src, "\n") < 3 {
			return src
		}
		ty := ix.ConstTy[d.Const.Name]
		return fmt.Sprintf("const %s: %s = ...  // %d lines", d.Const.Name, ty, strings.Count(src, "\n")+1)
	}
	return ix.Header(d)
}

func orEmpty(xs []string) []string {
	if xs == nil {
		return []string{}
	}
	return xs
}

// ---- rename ----

var identRe = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*$`)

type edit struct {
	pos      lang.Pos
	off      int
	sym      lang.Sym
	use      string // a Ref's use, or "declaration"
	old, new string
}

type fileRename struct {
	ix       *lang.Analysis
	edits    []edit
	src      string // the renamed source (with any byte-order mark)
	mentions []mention
}

type mention struct {
	pos  lang.Pos
	in   string // "comment" or "text"
	line string
}

// Rename runs `locus rename <old> <new> <file>...`. Every file that declares old is rewritten, and only
// if all of them still compile with every reference resolving as before.
func Rename(e *Env, old, newName string, files []string) int {
	if !identRe.MatchString(newName) || lang.IsKeyword(newName) || newName == "_" {
		return e.fail("E-RENAME-NAME", "", lang.Pos{}, "", "`%s` is not a valid name", newName)
	}
	typeName, field, isField := strings.Cut(old, ".")
	if isField && (strings.Contains(field, ".") || !identRe.MatchString(typeName) || !identRe.MatchString(field)) {
		return e.fail("E-RENAME-NAME", "", lang.Pos{}, "write a field as `Type.field`", "`%s` is not a name", old)
	}
	oldSpelled := old
	if isField {
		oldSpelled = field
	}
	if oldSpelled == newName {
		return e.fail("E-RENAME-NAME", "", lang.Pos{}, "", "`%s` already has that name", old)
	}
	ixs := e.load(files)
	if ixs == nil {
		return 1
	}
	var plans []*fileRename
	for _, ix := range ixs {
		var syms []lang.Sym
		for _, s := range ix.Lookup(old) {
			if s.Kind != lang.SymBuiltin {
				syms = append(syms, s)
			}
		}
		if len(syms) == 0 {
			continue
		}
		if code := e.checkNewName(ix, syms, isField, typeName, newName); code != 0 {
			return code
		}
		plan, code := e.planRename(ix, syms, oldSpelled, newName)
		if code != 0 {
			return code
		}
		plans = append(plans, plan)
	}
	if len(plans) == 0 {
		if lang.IsBuiltin(old) {
			return e.fail("E-RENAME-BUILTIN", "", lang.Pos{}, "", "`%s` is a builtin and cannot be renamed", old)
		}
		return e.unknown(ixs, old, files)
	}
	write := !e.Opts.DryRun
	if write {
		for _, p := range plans {
			info, err := os.Stat(p.ix.File)
			mode := os.FileMode(0o644)
			if err == nil {
				mode = info.Mode().Perm()
			}
			if err := os.WriteFile(p.ix.File, []byte(p.src), mode); err != nil {
				return e.fail("E-IO", p.ix.File, lang.Pos{}, "", "%v", err)
			}
		}
	}
	e.report(plans, old, newName, write)
	return 0
}

// checkNewName refuses a new name that breaks the naming rules or is already taken.
func (e *Env) checkNewName(ix *lang.Analysis, syms []lang.Sym, isField bool, typeName, newName string) int {
	pascal := false
	for _, s := range syms {
		pascal = pascal || s.Kind == lang.SymType || s.Kind == lang.SymCtor
	}
	if pascal && !lang.IsPascal(newName) {
		return e.fail("E-NAME-CASE", ix.File, lang.Pos{}, "", "types and constructors are PascalCase, not `%s`",
			newName)
	}
	if !pascal && !lang.IsSnake(newName) {
		return e.fail("E-NAME-CASE", ix.File, lang.Pos{}, "", "values, functions, fields and tests are "+
			"snake_case, not `%s`", newName)
	}
	if isField {
		if d := ix.Decls[lang.Sym{Kind: lang.SymField, Name: typeName + "." + newName}]; d != nil {
			return e.fail("E-RENAME-COLLISION", ix.File, d.Sites[0], "", "`%s` already has a field `%s`",
				typeName, newName)
		}
		return 0
	}
	for _, k := range []string{lang.SymDef, lang.SymConst, lang.SymType, lang.SymCtor, lang.SymTest} {
		if d := ix.Decls[lang.Sym{Kind: k, Name: newName}]; d != nil {
			return e.fail("E-RENAME-COLLISION", ix.File, d.Pos, "", "%s `%s` already exists", k, newName)
		}
	}
	if lang.IsBuiltin(newName) || lang.IsBuiltinType(newName) || lang.IsBuiltinCtor(newName) {
		return e.fail("E-RENAME-COLLISION", ix.File, lang.Pos{}, "",
			"`%s` is built in; a definition with that name would hide it", newName)
	}
	return 0
}

// planRename computes one file's edits, applies them, and checks that the result compiles and that
// every reference still resolves to the same definition (now spelled newName).
func (e *Env) planRename(ix *lang.Analysis, syms []lang.Sym, oldSpelled, newName string) (*fileRename, int) {
	plan := &fileRename{ix: ix}
	byOff := map[int]bool{}
	add := func(p lang.Pos, s lang.Sym, use string) {
		off := ix.Offset(p)
		if byOff[off] {
			return
		}
		byOff[off] = true
		plan.edits = append(plan.edits, edit{pos: p, off: off, sym: s, use: use, old: oldSpelled, new: newName})
	}
	for _, s := range syms {
		for _, p := range ix.Decls[s].Sites {
			add(p, s, "declaration")
		}
	}
	for _, r := range ix.Refs {
		if isTarget(syms, r.To) {
			add(r.Pos, r.To, r.Use)
		}
	}
	sort.Slice(plan.edits, func(i, j int) bool { return plan.edits[i].off < plan.edits[j].off })
	var sb strings.Builder
	last := 0
	for _, ed := range plan.edits {
		if ed.off+len(oldSpelled) > len(ix.Src) || ix.Src[ed.off:ed.off+len(oldSpelled)] != oldSpelled {
			return nil, e.fail("E-RENAME-INTERNAL", ix.File, ed.pos, "",
				"expected `%s` here; the index is out of step with the source", oldSpelled)
		}
		sb.WriteString(ix.Src[last:ed.off])
		sb.WriteString(newName)
		last = ed.off + len(oldSpelled)
	}
	sb.WriteString(ix.Src[last:])
	renamed := sb.String()
	nix, ds := lang.Analyze(ix.File, renamed)
	if len(ds) > 0 {
		code := e.fail("E-RENAME-BROKEN", ix.File, lang.Pos{}, "",
			"renaming `%s` to `%s` would not compile; nothing was written", oldSpelled, newName)
		e.diags(ds)
		return nil, code
	}
	if code := e.sameRefs(ix, nix, plan.edits, syms, oldSpelled, newName); code != 0 {
		return nil, code
	}
	if ix.BOM {
		renamed = "\xef\xbb\xbf" + renamed
	}
	plan.src = renamed
	plan.mentions = mentions(ix, oldSpelled, byOff)
	return plan, 0
}

// sameRefs checks that the renamed program resolves every name as the original did. A difference means
// the new name is captured by a local (or captures one), which the collision check cannot see.
func (e *Env) sameRefs(ix, nix *lang.Analysis, edits []edit, syms []lang.Sym, oldSpelled, newName string) int {
	delta := len(newName) - len(oldSpelled)
	shift := func(p lang.Pos) lang.Pos {
		n := 0
		for _, ed := range edits {
			if ed.pos.Line == p.Line && ed.pos.Col < p.Col {
				n++
			}
		}
		return lang.Pos{Line: p.Line, Col: p.Col + n*delta}
	}
	renamedTypes := map[string]bool{}
	for _, s := range syms {
		if s.Kind == lang.SymType {
			renamedTypes[s.Name] = true
		}
	}
	mapSym := func(s lang.Sym) lang.Sym {
		if isTarget(syms, s) {
			if s.Kind == lang.SymField {
				t, _, _ := strings.Cut(s.Name, ".")
				return lang.Sym{Kind: s.Kind, Name: t + "." + newName}
			}
			return lang.Sym{Kind: s.Kind, Name: newName}
		}
		if t, f, ok := strings.Cut(s.Name, "."); ok && s.Kind == lang.SymField && renamedTypes[t] {
			return lang.Sym{Kind: s.Kind, Name: newName + "." + f}
		}
		return s
	}
	type key struct {
		pos  lang.Pos
		from lang.Sym
	}
	want := map[key]lang.Ref{} // what each reference must resolve to, in the renamed program
	orig := map[key]lang.Ref{} // the reference before renaming
	var order []key
	for _, r := range ix.Refs {
		k := key{shift(r.Pos), mapSym(r.From)}
		want[k] = lang.Ref{From: k.from, To: mapSym(r.To), Pos: k.pos, Use: r.Use}
		orig[k] = r
		order = append(order, k)
	}
	got := map[key]lang.Ref{}
	for _, r := range nix.Refs {
		got[key{r.Pos, r.From}] = r
	}
	shadow := func(p lang.Pos, format string, args ...any) int {
		return e.fail("E-RENAME-SHADOW", ix.File, p, "choose another name",
			"renaming `%s` to `%s` would change what a name means: "+format,
			append([]any{oldSpelled, newName}, args...)...)
	}
	for _, k := range order {
		r, ok := got[k]
		o := orig[k]
		switch {
		case !ok:
			return shadow(o.Pos, "at %d:%d in %s it would name a local variable instead of %s",
				o.Pos.Line, o.Pos.Col, symText(o.From), symText(o.To))
		case r.To != want[k].To:
			return shadow(o.Pos, "at %d:%d in %s it would name %s instead of %s",
				o.Pos.Line, o.Pos.Col, symText(o.From), symText(r.To), symText(o.To))
		}
	}
	for _, r := range nix.Refs {
		if _, ok := want[key{r.Pos, r.From}]; !ok {
			return shadow(r.Pos, "the `%s` at %d:%d in %s (a local before) would name %s",
				newName, r.Pos.Line, r.Pos.Col, symText(r.From), symText(r.To))
		}
	}
	return 0
}

// mentions finds the old name, as a whole word, in comments and text literals: rename leaves those
// alone (they are not resolved names), so it reports them for the author to check.
func mentions(ix *lang.Analysis, word string, edited map[int]bool) []mention {
	var out []mention
	scan := func(off, end int, in string) {
		text := ix.Src[off:end]
		for i := 0; ; {
			j := strings.Index(text[i:], word)
			if j < 0 {
				return
			}
			at := i + j
			before := at == 0 || !isWordByte(text[at-1])
			after := at+len(word) >= len(text) || !isWordByte(text[at+len(word)])
			if before && after && !edited[off+at] {
				p := ix.PosOf(off + at)
				out = append(out, mention{pos: p, in: in, line: ix.Line(p.Line)})
			}
			i = at + len(word)
		}
	}
	for _, c := range ix.Comments {
		scan(c.Off, c.End, "comment")
	}
	for _, t := range ix.Toks {
		if t.Kind == lang.TText {
			scan(t.Off, t.End, "text")
		}
	}
	sort.Slice(out, func(i, j int) bool {
		a, b := out[i].pos, out[j].pos
		return a.Line < b.Line || a.Line == b.Line && a.Col < b.Col
	})
	return out
}

func isWordByte(c byte) bool {
	return c == '_' || c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= '0' && c <= '9'
}

func (e *Env) report(plans []*fileRename, old, newName string, written bool) {
	asJSON := e.Opts.JSON || e.Opts.DryRun
	total := 0
	var names []string
	for _, p := range plans {
		total += len(p.edits)
		names = append(names, p.ix.File)
		if !asJSON {
			continue
		}
		for _, ed := range p.edits {
			e.emit(map[string]any{"kind": "edit", "file": p.ix.File, "span": span(ed.pos), "old": ed.old,
				"new": ed.new, "target_kind": ed.sym.Kind, "use": ed.use})
		}
		for _, m := range p.mentions {
			e.emit(map[string]any{"kind": "mention", "file": p.ix.File, "span": span(m.pos), "in": m.in,
				"text": m.line})
		}
	}
	if asJSON {
		e.emit(map[string]any{"kind": "rename", "old": old, "new": newName, "files": names, "edits": total,
			"written": written})
		return
	}
	fmt.Fprintf(e.Out, "renamed %s to %s: %d edits in %s\n", old, newName, total, strings.Join(names, ", "))
	for _, p := range plans {
		for _, m := range p.mentions {
			fmt.Fprintf(e.Out, "%s:%d:%d  not renamed (%s): %s\n", p.ix.File, m.pos.Line, m.pos.Col, m.in, m.line)
		}
	}
}
