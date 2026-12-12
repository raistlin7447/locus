package lang

import (
	"fmt"
	"slices"
	"sort"
	"strings"
)

type Global struct {
	Name  string
	Proto int
}

type TestInfo struct {
	Name  string
	Proto int
	Pos   Pos
}

type Program struct {
	File      string
	Protos    []*Proto
	Defs      map[string]int
	Ctors     map[string]*CtorInfo
	CtorList  []*CtorInfo
	Types     map[string]*CtorInfo // record types by type name; unions map to their first ctor
	Unions    map[string][]string
	Globals   []Global
	GlobalIdx map[string]int
	Tests     []TestInfo
	FieldPos  [][]int16 // [field name id][constructor id]: the field's index, or -1
}

type local struct {
	slot    int
	mutable bool
	// enumOf >= 0 marks a fused `enumerate` loop's Pair parameter, which is never built unless used
	// whole: slot holds its second field and enumOf its first plus one (see inlineHO).
	enumOf int
	// captured marks a lambda's copy of a name from an enclosing function (see lookupCapture).
	captured bool
}

type capture struct {
	name string
	idx  int // the slot in the enclosing function
}

type loopCtx struct {
	markSlot  int
	breaks    []int
	continues []int
}

type funcState struct {
	c        *compiler
	proto    *Proto
	parent   *funcState
	scopes   []map[string]*local
	caps     []capture
	capIdx   map[string]int
	capLocal []*local // the slot each capture is copied into when the lambda is entered
	// callOnly is the lambda, written in place as an argument, that the builtin being compiled only
	// calls: its closure cannot outlive the call (see lambda).
	callOnly *Lambda
	loops    []*loopCtx
	effects  map[string]bool // declared effects of the enclosing def (nil = consts and tests: pure)
	owner    string          // def / const / test name for diagnostics
	exits    []int           // `?` and `return` jumps to the epilogue
	patFail  []int           // const indexes of message and code: a failed pattern test aborts with them
	trustTag bool            // the next constructor pattern needs no tag test (see match)
	prov     *provMarks      // calls that tell where a None or Err came from (provenance.go)
	provPC   map[*Call]int32 // the pcs of those calls once compiled
}

type compiler struct {
	mod      *Module
	prog     *Program
	diags    []*Diag
	defs     map[string]*Def
	nullary  map[int]Value  // one shared value per constructor without fields
	fieldIDs map[string]int // field name -> row of Program.FieldPos
	// Static types (types.go, check.go).
	exprTy    map[Expr]*Ty          // every checked expression's type
	constTy   map[string]*Ty        // constants' types, inferred on first use
	constBusy map[string]bool       // constants being inferred (a cycle stops there)
	constDecl map[string]*ConstDecl // the declaration each constant name refers to
	tdecls    map[string]*TypeDecl  // types by name, Option, Result and Pair included
	ctorDecls map[string][]Param    // each constructor's declared fields
	// Generic defs with `T: Num` parameters compile once per numeric instantiation: the def's own
	// proto is the one where every such parameter is Int, others are added as calls need them.
	numParams map[string][]*Ty // a def's `T: Num` parameters, rigid, in order
	inst      map[Expr][]*Ty   // what a call or use of such a def gives them
	insts     map[string]int   // "name[Float]" -> proto
	instQueue []instJob
	// Resolved references, recorded by check.go for the query tools when wantRefs is set (index.go).
	wantRefs bool
	refs     []Ref
}

// Compile checks and compiles a module. It returns every diagnostic it finds.
func Compile(mod *Module) (*Program, []*Diag) {
	c := compile(mod, false)
	return c.prog, c.diags
}

// compile checks and compiles a module; with wantRefs it also records the resolved references.
func compile(mod *Module, wantRefs bool) *compiler {
	c := &compiler{mod: mod, defs: map[string]*Def{}, nullary: map[int]Value{}, wantRefs: wantRefs,
		numParams: map[string][]*Ty{}, inst: map[Expr][]*Ty{}, insts: map[string]int{},
		prog: &Program{
			File: mod.File, Defs: map[string]int{}, Ctors: map[string]*CtorInfo{}, Types: map[string]*CtorInfo{},
			Unions: map[string][]string{}, GlobalIdx: map[string]int{},
		}}
	c.registerBuiltinTypes()
	c.registerTypes()
	c.registerTypeDecls()
	c.registerFieldTypes()
	c.registerFieldPos()
	c.registerDefs()
	c.checkProgram()
	c.declRefs()
	for _, d := range mod.Defs {
		if idx, ok := c.prog.Defs[d.Name]; ok && c.prog.Protos[idx].Def == d {
			c.compileDef(d)
		}
	}
	for _, k := range mod.Consts {
		if _, ok := c.prog.GlobalIdx[k.Name]; ok {
			c.compileConst(k)
		}
	}
	for _, t := range mod.Tests {
		p := &Proto{Name: "test " + t.Name}
		c.prog.Tests = append(c.prog.Tests, TestInfo{Name: t.Name, Proto: len(c.prog.Protos), Pos: t.Pos})
		c.prog.Protos = append(c.prog.Protos, p)
		c.compileTest(t, p)
	}
	for len(c.instQueue) > 0 {
		j := c.instQueue[0]
		c.instQueue = c.instQueue[1:]
		c.compileDefAt(j.def, c.prog.Protos[j.proto], j.types)
	}
	for _, p := range c.prog.Protos {
		threadJumps(p)
		fuse(p)
	}
	borrowParams(c.prog)
	sort.SliceStable(c.diags, func(i, j int) bool {
		a, b := c.diags[i].Pos, c.diags[j].Pos
		return a.Line < b.Line || a.Line == b.Line && a.Col < b.Col
	})
	return c
}

// registerFieldPos numbers every field name and tabulates where each constructor keeps it.
func (c *compiler) registerFieldPos() {
	c.fieldIDs = map[string]int{}
	for _, ci := range c.prog.CtorList {
		for _, f := range ci.Fields {
			if _, ok := c.fieldIDs[f]; !ok && f != "" {
				c.fieldIDs[f] = len(c.prog.FieldPos)
				row := make([]int16, len(c.prog.CtorList))
				for i := range row {
					row[i] = -1
				}
				c.prog.FieldPos = append(c.prog.FieldPos, row)
			}
		}
	}
	for _, ci := range c.prog.CtorList {
		for i, f := range ci.Fields {
			if f != "" {
				c.prog.FieldPos[c.fieldIDs[f]][ci.ID] = int16(i)
			}
		}
	}
}

// jumpsViaA are the ops whose A operand is a jump target within the same proto.
var jumpsViaA = map[Op]bool{OpJmp: true, OpJmpF: true, OpJmpT: true, OpJmpFKeep: true, OpJmpTKeep: true,
	OpJmpFEq: true, OpJmpFNe: true, OpJmpFLt: true, OpJmpFLe: true, OpJmpFGt: true, OpJmpFGe: true,
	OpJmpNotTag: true, OpJmpRelease: true, OpTry: true, OpReturn: true, OpJmpFCmpF: true, OpJmpFEqT: true,
	OpTextPat: true, OpJmpFEqTLL: true}

func init() {
	for op := OpJmpFLtI; op <= OpJmpFNeSK; op++ {
		jumpsViaA[op] = true
	}
}

// threadJumps points each jump that lands on an unconditional `JMP` at that jump's target instead.
func threadJumps(p *Proto) {
	for i := range p.Code {
		in := &p.Code[i]
		if !jumpsViaA[in.Op] {
			continue
		}
		for hops := 0; hops < 8 && int(in.A) < len(p.Code); hops++ {
			next := p.Code[in.A]
			if next.Op != OpJmp || next.A == in.A {
				break
			}
			in.A = next.A
		}
		// A jump to a return is the return itself.
		if in.Op == OpJmp && int(in.A) < len(p.Code) {
			if next := p.Code[in.A]; next.Op == OpRet || next.Op == OpRetCheck {
				*in = next
			}
		}
	}
}

func (c *compiler) errAt(pos Pos, owner, code, fix, format string, args ...any) {
	c.diags = append(c.diags, &Diag{Code: code, File: c.mod.File, Pos: pos, Def: owner,
		Msg: fmt.Sprintf(format, args...), Fix: fix})
}

// ---- registration ----

func (c *compiler) addCtor(typeName, name string, fields []string, isRecord bool, siblings []string) *CtorInfo {
	ci := &CtorInfo{ID: len(c.prog.CtorList), Type: typeName, Name: name, Fields: fields, IsRecord: isRecord,
		Siblings: siblings}
	ci.initPacked()
	if std := stdCtors[name]; std != nil && std.ID == ci.ID {
		ci.packed = std.packed // builtins build these too: one header, so equal values look alike
	}
	c.prog.CtorList = append(c.prog.CtorList, ci)
	c.prog.Ctors[name] = ci
	return ci
}

func (c *compiler) registerBuiltinTypes() {
	c.addCtor("Option", "Some", []string{"value"}, false, []string{"Some", "None"})
	c.addCtor("Option", "None", nil, false, []string{"Some", "None"})
	c.addCtor("Result", "Ok", []string{"value"}, false, []string{"Ok", "Err"})
	c.addCtor("Result", "Err", []string{"error"}, false, []string{"Ok", "Err"})
	c.prog.Unions["Option"] = []string{"Some", "None"}
	c.prog.Unions["Result"] = []string{"Ok", "Err"}
	c.prog.Types["Pair"] = c.addCtor("Pair", "Pair", []string{"first", "second"}, true, nil)
	c.prog.Types["Pos"] = c.addCtor("Pos", "Pos", []string{"r", "c"}, true, nil)
}

var builtinTypeNames = map[string]bool{"Int": true, "Float": true, "Bool": true, "Text": true, "Unit": true,
	"List": true, "Map": true, "Set": true, "Heap": true, "Option": true, "Result": true, "Pair": true,
	"Fn": true, "Range": true, "Grid": true, "Pos": true, "Frac": true}

func isSnake(s string) bool {
	if s == "" || !(s[0] >= 'a' && s[0] <= 'z' || s[0] == '_') {
		return false
	}
	for i := 0; i < len(s); i++ {
		ch := s[i]
		if !(ch >= 'a' && ch <= 'z' || ch >= '0' && ch <= '9' || ch == '_') {
			return false
		}
	}
	return true
}

func isPascal(s string) bool { return isUpper(s) && !strings.Contains(s, "_") }

func toSnake(s string) string {
	var sb strings.Builder
	for i, r := range s {
		if r >= 'A' && r <= 'Z' {
			if i > 0 {
				sb.WriteByte('_')
			}
			sb.WriteRune(r + 32)
		} else {
			sb.WriteRune(r)
		}
	}
	return sb.String()
}

func (c *compiler) checkSnake(pos Pos, owner, what, name string) {
	if !isSnake(name) {
		c.errAt(pos, owner, "E-NAME-CASE", "rename to `"+toSnake(name)+"`", "%s `%s` must be snake_case", what, name)
	}
}

func (c *compiler) registerTypes() {
	for _, td := range c.mod.Types {
		if !isPascal(td.Name) {
			c.errAt(td.Pos, "", "E-NAME-CASE", "", "type `%s` must be PascalCase", td.Name)
		}
		if builtinTypeNames[td.Name] || c.prog.Types[td.Name] != nil || c.prog.Unions[td.Name] != nil {
			fix := ""
			switch td.Name {
			case "Pos":
				fix = "`Pos` is built in: `Pos(r, c)` with fields `r` and `c`, and `+`/`-`; use it or rename yours"
			case "Grid":
				fix = "`Grid[T]` is built in: `grid(text)` reads one; rename yours"
			case "Frac":
				fix = "`Frac` is built in: `frac(n, d)` is an exact fraction; use it or rename yours"
			}
			c.errAt(td.Pos, "", "E-NAME-DUPLICATE", fix, "type `%s` is already defined", td.Name)
			continue
		}
		if !td.IsUnion {
			var fields []string
			for _, f := range td.Fields {
				c.checkSnake(f.Pos, td.Name, "field", f.Name)
				fields = append(fields, f.Name)
			}
			c.prog.Types[td.Name] = c.addCtor(td.Name, td.Name, fields, true, nil)
			continue
		}
		var names []string
		for _, cd := range td.Ctors {
			names = append(names, cd.Name)
		}
		c.prog.Unions[td.Name] = names
		for _, cd := range td.Ctors {
			if !isPascal(cd.Name) {
				c.errAt(cd.Pos, td.Name, "E-NAME-CASE", "", "constructor `%s` must be PascalCase", cd.Name)
			}
			if c.prog.Ctors[cd.Name] != nil {
				c.errAt(cd.Pos, td.Name, "E-NAME-DUPLICATE", "", "constructor `%s` is already defined", cd.Name)
				continue
			}
			var fields []string
			for _, f := range cd.Fields {
				fields = append(fields, f.Name)
			}
			c.addCtor(td.Name, cd.Name, fields, false, names)
		}
	}
}

func (c *compiler) registerDefs() {
	for _, d := range c.mod.Defs {
		c.checkSnake(d.Pos, "", "function", d.Name)
		if _, dup := c.defs[d.Name]; dup {
			c.errAt(d.Pos, "", "E-NAME-DUPLICATE", "", "function `%s` is already defined", d.Name)
			continue
		}
		c.defs[d.Name] = d
		p := &Proto{Name: d.Name, Def: d, NParams: len(d.Params)}
		c.prog.Defs[d.Name] = len(c.prog.Protos)
		c.prog.Protos = append(c.prog.Protos, p)
	}
	tests := map[string]bool{}
	for _, t := range c.mod.Tests {
		c.checkSnake(t.Pos, "", "test", t.Name)
		if tests[t.Name] {
			c.errAt(t.Pos, "", "E-NAME-DUPLICATE", "", "test `%s` is already defined", t.Name)
		}
		tests[t.Name] = true
	}
	for _, d := range c.mod.Defs {
		for i, tn := range d.Tests {
			if !tests[tn] {
				c.errAt(d.TestPos[i], d.Name, "E-TEST-UNDEFINED", "define `test "+tn+" ... end "+tn+"`",
					"`%s` names test `%s`, which does not exist", d.Name, tn)
			}
		}
		for i, e := range d.Effects {
			if !knownEffects[e] {
				c.errAt(d.EffPos[i], d.Name, "E-EFFECT-UNKNOWN", "", "unknown effect `%s` (known: %s)", e,
					strings.Join(sortedKeys(knownEffects), ", "))
			}
		}
	}
	for _, k := range c.mod.Consts {
		c.checkSnake(k.Pos, "", "constant", k.Name)
		if _, dup := c.prog.GlobalIdx[k.Name]; dup || c.defs[k.Name] != nil {
			c.errAt(k.Pos, "", "E-NAME-DUPLICATE", "", "`%s` is already defined", k.Name)
			continue
		}
		p := &Proto{Name: "const " + k.Name}
		c.prog.GlobalIdx[k.Name] = len(c.prog.Globals)
		c.prog.Globals = append(c.prog.Globals, Global{Name: k.Name, Proto: len(c.prog.Protos)})
		c.prog.Protos = append(c.prog.Protos, p)
	}
}

var knownEffects = map[string]bool{"console": true, "io.fs.read": true, "io.fs.write": true, "clock": true,
	"random": true, "net": true}

func sortedKeys[V any](m map[string]V) []string {
	var ks []string
	for k := range m {
		ks = append(ks, k)
	}
	sort.Strings(ks)
	return ks
}

func (c *compiler) typeCheckFor(t *TypeExpr, tparams []string) typeCheck {
	if t == nil {
		return typeCheck{skip: true}
	}
	for _, tp := range tparams {
		if tp == t.Name {
			return typeCheck{skip: true}
		}
	}
	switch t.Name {
	case "Int":
		return typeCheck{kind: KInt, scalar: true}
	case "Float":
		return typeCheck{kind: KFloat, scalar: true}
	case "Bool":
		return typeCheck{kind: KBool, scalar: true}
	case "Text":
		return typeCheck{kind: KText, scalar: true}
	case "Unit":
		return typeCheck{kind: KUnit}
	case "List":
		return typeCheck{kind: KList}
	case "Map":
		return typeCheck{kind: KMap}
	case "Set":
		return typeCheck{kind: KSet}
	case "Heap":
		return typeCheck{kind: KHeap}
	case "Grid":
		return typeCheck{kind: KGrid}
	case "Fn":
		return typeCheck{kind: KFunc}
	case "Range":
		return typeCheck{kind: KRange}
	case "Frac":
		return typeCheck{kind: KFrac}
	}
	if c.prog.Types[t.Name] != nil || c.prog.Unions[t.Name] != nil {
		return typeCheck{kind: KData, typeName: t.Name}
	}
	return typeCheck{skip: true} // an unknown type, which the checker reports
}

// ---- function state ----

func (c *compiler) newFunc(p *Proto, parent *funcState, effects map[string]bool, owner string) *funcState {
	return &funcState{c: c, proto: p, parent: parent, scopes: []map[string]*local{{}}, capIdx: map[string]int{},
		effects: effects, owner: owner}
}

func (fs *funcState) emit(pos Pos, op Op, abcd ...int) int {
	in := Instr{Op: op}
	if len(abcd) > 0 {
		in.A = int32(abcd[0])
	}
	if len(abcd) > 1 {
		in.B = int32(abcd[1])
	}
	if len(abcd) > 2 {
		in.C = int32(abcd[2])
	}
	if len(abcd) > 3 {
		in.D = int32(abcd[3])
	}
	fs.proto.Code = append(fs.proto.Code, in)
	fs.proto.Lines = append(fs.proto.Lines, int32(pos.Line))
	return len(fs.proto.Code) - 1
}

func (fs *funcState) here() int { return len(fs.proto.Code) }

func (fs *funcState) patch(at int) {
	in := &fs.proto.Code[at]
	switch in.Op {
	case OpIterNext, OpForRange:
		in.C = int32(fs.here())
	default:
		in.A = int32(fs.here())
	}
}

func (fs *funcState) constIdx(v Value) int {
	for i, k := range fs.proto.Consts {
		if k.K() == v.K() && k.N == v.N && (v.K() != KText || k.S() == v.S()) &&
			(v.K() != KData && v.K() != KFrac && v.K() != KList || k.p == v.p) {
			return i
		}
	}
	fs.proto.Consts = append(fs.proto.Consts, v)
	return len(fs.proto.Consts) - 1
}

func (fs *funcState) newSlot() int {
	s := fs.proto.NLocals
	fs.proto.NLocals++
	return s
}

func (fs *funcState) declare(pos Pos, name string, mutable bool) int {
	if name != "_" && name != "result" {
		fs.c.checkSnake(pos, fs.owner, "variable", name)
	}
	s := fs.newSlot()
	fs.scopes[len(fs.scopes)-1][name] = &local{slot: s, mutable: mutable, enumOf: -1}
	return s
}

// releaseChecks keeps the scalar parameter checks, which --release still runs.
func releaseChecks(cs []typeCheck) []typeCheck {
	var out []typeCheck
	any := false
	for _, tc := range cs {
		if !tc.scalar {
			tc.skip = true
		}
		any = any || !tc.skip
		out = append(out, tc)
	}
	if !any {
		return nil
	}
	return out
}

func (fs *funcState) push() { fs.scopes = append(fs.scopes, map[string]*local{}) }
func (fs *funcState) pop()  { fs.scopes = fs.scopes[:len(fs.scopes)-1] }

// lookupLocal finds name among this function's locals; in a lambda, a name from an enclosing function
// is a local too, holding the captured copy.
func (fs *funcState) lookupLocal(name string) *local {
	if l := fs.scopeLocal(name); l != nil {
		return l
	}
	if fs.parent == nil {
		return nil
	}
	if i, ok := fs.lookupCapture(name); ok {
		return fs.capLocal[i]
	}
	return nil
}

// scopeLocal finds name among the locals this function declares.
func (fs *funcState) scopeLocal(name string) *local {
	for i := len(fs.scopes) - 1; i >= 0; i-- {
		if l, ok := fs.scopes[i][name]; ok {
			return l
		}
	}
	return nil
}

// lookupCapture finds name in an enclosing function and threads a capture through every lambda between.
// Each capture gets a slot of the lambda's own, which the VM fills from the closure on entry, so a
// capture is read like any local: fused reads apply, and borrow.go can borrow it (see lambda).
func (fs *funcState) lookupCapture(name string) (int, bool) {
	if i, ok := fs.capIdx[name]; ok {
		return i, true
	}
	if fs.parent == nil || !fs.isCapturable(name) {
		return 0, false
	}
	l := fs.parent.lookupLocal(name)
	fs.caps = append(fs.caps, capture{name: name, idx: l.slot})
	s := fs.newSlot()
	fs.capLocal = append(fs.capLocal, &local{slot: s, enumOf: -1, captured: true})
	fs.proto.CapSlots = append(fs.proto.CapSlots, int32(s))
	fs.proto.CapNames = append(fs.proto.CapNames, name)
	fs.capIdx[name] = len(fs.caps) - 1
	return len(fs.caps) - 1, true
}

// ---- definitions ----

type instJob struct {
	def   *Def
	proto int
	types []*Ty
}

func (c *compiler) compileDef(d *Def) {
	var types []*Ty
	for range c.numParams[d.Name] {
		types = append(types, tyInt)
	}
	c.compileDefAt(d, c.prog.Protos[c.prog.Defs[d.Name]], types)
}

// defProto is the proto a call or use e of def name runs: for a def with `T: Num` parameters, the
// instantiation for the types e gives them (Int when they stay unknown), compiled on first use.
func (c *compiler) defProto(name string, e Expr) int {
	di := c.prog.Defs[name]
	nums := c.inst[e]
	if nums == nil {
		return di
	}
	var types []*Ty
	var names []string
	allInt := true
	for _, t := range nums {
		t = t.prune()
		if t.rigid || t.name != "Float" && t.name != "Frac" {
			t = tyInt
		}
		allInt = allInt && t == tyInt
		types = append(types, t)
		names = append(names, t.name)
	}
	if allInt {
		return di
	}
	key := name + "[" + strings.Join(names, ", ") + "]"
	if idx, ok := c.insts[key]; ok {
		return idx
	}
	d := c.defs[name]
	idx := len(c.prog.Protos)
	c.prog.Protos = append(c.prog.Protos, &Proto{Name: d.Name, Def: d, NParams: len(d.Params)})
	c.insts[key] = idx
	c.instQueue = append(c.instQueue, instJob{d, idx, types})
	return idx
}

// compileDefAt compiles d into p with its `T: Num` parameters bound to types.
func (c *compiler) compileDefAt(d *Def, p *Proto, types []*Ty) {
	for i, t := range c.numParams[d.Name] {
		t.ref = types[i]
		defer func() { t.ref = nil }()
	}
	if p != c.prog.Protos[c.prog.Defs[d.Name]] {
		// Another instantiation of a body already compiled: its diagnostics were reported then.
		n := len(c.diags)
		defer func() { c.diags = c.diags[:n] }()
	}
	effects := map[string]bool{}
	for _, e := range d.Effects {
		effects[e] = true
	}
	fs := c.newFunc(p, nil, effects, d.Name)
	for _, tp := range d.TParams {
		if !isPascal(tp) {
			c.errAt(d.Pos, d.Name, "E-NAME-CASE", "", "type parameter `%s` must be PascalCase", tp)
		}
	}
	for _, prm := range d.Params {
		fs.declare(prm.Pos, prm.Name, false)
		p.ParamCheck = append(p.ParamCheck, c.typeCheckFor(prm.Type, d.TParams))
	}
	p.ReleaseCheck = releaseChecks(p.ParamCheck)
	p.RetCheck = c.typeCheckFor(d.Ret, d.TParams)
	// Each clause is a compare-and-jump to a failure stub placed after the body, so a passing clause
	// costs one instruction.
	var reqFails [][]int
	if len(d.Requires) > 0 {
		skip := fs.emit(d.Pos, OpJmpRelease, 0)
		for _, r := range d.Requires {
			reqFails = append(reqFails, fs.jumpIf(r, false))
		}
		fs.patch(skip)
	}
	p.ProvRet = d.Ret != nil && (d.Ret.Name == "Option" || d.Ret.Name == "Result")
	fs.startProv(d.Body, p.ProvRet)
	fs.push()
	fs.block(d.Body, true)
	fs.pop()
	// A body ending in a bare local returns it without sharing: the frame dies, so ownership moves.
	if n := len(d.Body.Stmts); n > 0 {
		if es, ok := d.Body.Stmts[n-1].(*ExprStmt); ok {
			if _, isIdent := es.X.(*Ident); isIdent && p.Code[len(p.Code)-1].Op == OpLoad {
				p.Code[len(p.Code)-1].Op = OpLoadMove
			}
		}
	}
	tail := d.Pos
	if n := len(d.Body.Stmts); n > 0 && p.ProvRet {
		tail = d.Body.Stmts[n-1].P()
	}
	fs.epilogue(tail, d.Ensures)
	for i, js := range reqFails {
		for _, j := range js {
			fs.patch(j)
		}
		fs.emit(d.Requires[i].P(), OpFalse)
		fs.emit(d.Requires[i].P(), OpRequire, i)
	}
}

// epilogue: the body's value is on the stack. `?` and `return` jumps land here with their value on the
// stack. In a def that returns an Option or Result each of them gets a copy of its own, whose return
// carries its line (A) for a None's or Err's note (provenance.go); the body's value returns at pos.
func (fs *funcState) epilogue(pos Pos, ensures []Expr) {
	exits := fs.exits
	if !fs.proto.ProvRet {
		for _, j := range exits {
			fs.patch(j)
		}
		fs.epilogueCopy(pos, ensures, -1)
		return
	}
	rs := fs.epilogueCopy(pos, ensures, -1)
	for _, j := range exits {
		fs.patch(j)
		fs.epilogueCopy(Pos{Line: int(fs.proto.Lines[j])}, ensures, rs)
	}
}

// epilogueCopy emits one epilogue; with ensures it binds `result` to slot rs, or to a new slot when
// rs < 0, and returns the slot.
func (fs *funcState) epilogueCopy(pos Pos, ensures []Expr, rs int) int {
	if len(ensures) == 0 {
		if fs.proto.Def == nil {
			fs.emit(pos, OpRet)
		} else {
			fs.emit(pos, OpRetCheck, pos.Line)
		}
		return rs
	}
	fs.push()
	if rs < 0 {
		rs = fs.declare(pos, "result", false)
	} else {
		fs.scopes[len(fs.scopes)-1]["result"] = &local{slot: rs, enumOf: -1}
	}
	fs.proto.ResultSlot = rs
	fs.emit(pos, OpStore, rs)
	skip := fs.emit(pos, OpJmpRelease, 0)
	for i, e := range ensures {
		fs.expr(e)
		fs.emit(e.P(), OpEnsure, i)
	}
	fs.patch(skip)
	fs.emit(pos, OpCheckRet, pos.Line)
	fs.emit(pos, OpLoadMove, rs)
	fs.emit(pos, OpRet)
	fs.pop()
	return rs
}

// startProv finds the calls of a body that take part in a None's or Err's note.
func (fs *funcState) startProv(b *Block, pass bool) {
	fs.prov = scanProv(b, pass)
	fs.provPC = map[*Call]int32{}
	fs.proto.ProvPass = map[int32]bool{}
	fs.proto.ProvSites = map[int32]int32{}
}

func (c *compiler) compileConst(k *ConstDecl) {
	p := c.prog.Protos[c.prog.Globals[c.prog.GlobalIdx[k.Name]].Proto]
	if p.Code != nil {
		return
	}
	fs := c.newFunc(p, nil, nil, k.Name)
	fs.expr(k.X)
	fs.finish(k.Pos)
}

func (c *compiler) compileTest(t *TestDecl, p *Proto) {
	fs := c.newFunc(p, nil, nil, t.Name)
	fs.startProv(t.Body, false)
	fs.push()
	n := len(t.Body.Stmts)
	if n > 0 {
		if es, ok := t.Body.Stmts[n-1].(*ExprStmt); ok {
			if b, ok := es.X.(*Binary); ok && b.Op == "==" {
				for _, s := range t.Body.Stmts[:n-1] {
					fs.stmt(s, false)
				}
				fs.expr(b.L)
				fs.expr(b.R)
				fs.emit(b.Pos, OpTestEq)
				fs.finish(t.Pos)
				return
			}
		}
	}
	fs.block(t.Body, true)
	fs.finish(t.Pos)
}

// finish ends a const or test body: `?` failures and `return` leave with their value directly.
func (fs *funcState) finish(pos Pos) {
	for _, j := range fs.exits {
		fs.patch(j)
	}
	fs.emit(pos, OpRet)
}

// ---- statements ----

// block compiles statements; when wantValue, leaves the block's value (or unit) on the stack.
func (fs *funcState) block(b *Block, wantValue bool) {
	n := len(b.Stmts)
	for i, s := range b.Stmts {
		last := i == n-1
		fs.stmt(s, last && wantValue)
	}
	if wantValue {
		if n == 0 {
			fs.emit(b.Pos, OpUnit)
		} else if _, ok := b.Stmts[n-1].(*ExprStmt); !ok {
			fs.emit(b.Pos, OpUnit)
		}
	}
}

func (fs *funcState) stmt(s Stmt, keep bool) {
	switch s := s.(type) {
	case *LetStmt:
		if fs.heapPopLet(s) {
			return
		}
		fs.expr(s.X)
		if b, ok := s.Pat.(*PBind); ok {
			slot := fs.declare(b.Pos, b.Name, s.Mutable)
			fs.emit(s.Pos, OpStore, slot)
			if t := fs.tyAt(s.X); s.Mutable && t != nil && t.name == "List" && !t.rigid {
				fs.proto.ListVars = append(fs.proto.ListVars, int32(slot))
			}
			return
		}
		tmp := fs.newSlot()
		fs.emit(s.Pos, OpStore, tmp)
		at := fs.here()
		fs.patternOrFail(s.Pos, tmp, s.Pat, "value does not match the `let` pattern", "E-RT-LET-PATTERN")
		if fs.prov != nil && at < fs.here() && fs.proto.Code[at].Op == OpCheckTag {
			fs.provSite(s, int32(at))
		}
	case *AssignStmt:
		fs.assign(s)
	case *ExprStmt:
		if keep {
			fs.expr(s.X)
		} else {
			fs.discard(s.X)
		}
	}
}

// discard compiles e for its effects only and leaves nothing on the stack. Control flow in statement
// position then needs no unit value to push and pop.
func (fs *funcState) discard(e Expr) {
	switch e := e.(type) {
	case *If:
		fs.ifExpr(e, false)
	case *Match:
		fs.match(e, false)
	case *BlockExpr:
		fs.push()
		fs.block(e.B, false)
		fs.pop()
	case *For, *While:
		fs.expr(e)
		// Loops end by pushing unit, and their exits jump to it; dropping it sends them to what follows.
		if n := len(fs.proto.Code); fs.proto.Code[n-1].Op == OpUnit {
			fs.proto.Code = fs.proto.Code[:n-1]
			fs.proto.Lines = fs.proto.Lines[:n-1]
		} else {
			fs.emit(e.P(), OpPop)
		}
	default:
		fs.expr(e)
		fs.emit(e.P(), OpPop)
	}
}

// placeRoot returns the var behind an assignable place (x, x[i], x[i][j]) and its index expressions.
func (fs *funcState) placeRoot(e Expr, what string) (*local, []Expr, bool) {
	var idxs []Expr
	for {
		switch x := e.(type) {
		case *Index:
			idxs = append([]Expr{x.Idx}, idxs...)
			e = x.X
			continue
		case *Ident:
			l := fs.lookupLocal(x.Name)
			if l != nil && l.captured {
				fs.c.errAt(x.Pos, fs.owner, "E-MUT-CAPTURED", "", "`%s` is captured by this fn and cannot be %s",
					x.Name, what)
				return nil, nil, false
			}
			if l == nil {
				fs.c.errAt(x.Pos, fs.owner, "E-MUT-NOT-VAR", "", "`%s` is not a local variable and cannot be %s",
					x.Name, what)
				return nil, nil, false
			}
			if !l.mutable {
				fs.c.errAt(x.Pos, fs.owner, "E-MUT-NOT-VAR", "declare it with `var "+x.Name+" = ...`",
					"`%s` is bound with `let` and cannot be %s", x.Name, what)
				return nil, nil, false
			}
			return l, idxs, true
		case *Field:
			fs.c.errAt(x.Pos, fs.owner, "E-MUT-FIELD", "use `x = x with { "+x.Name+": ... }`",
				"records are immutable; field `%s` cannot be %s", x.Name, what)
			return nil, nil, false
		default:
			fs.c.errAt(e.P(), fs.owner, "E-MUT-NOT-VAR", "", "only a `var` (or an element of one) can be %s", what)
			return nil, nil, false
		}
	}
}

func (fs *funcState) assign(s *AssignStmt) {
	l, idxs, ok := fs.placeRoot(s.Target, "assigned")
	if !ok {
		return
	}
	if len(idxs) == 0 {
		if s.Op != "=" && fs.intArith(s.Op, s.Target, s.X) {
			fs.emit(s.Pos, OpStore, l.slot)
			return
		}
		if s.Op != "=" {
			fs.emit(s.Pos, OpLoadB, l.slot)
		}
		fs.value(s)
		fs.emit(s.Pos, OpStore, l.slot)
		return
	}
	if s.Op == "=" && len(idxs) == 1 {
		// An index in a plain local is read after the value, which cannot change it (no assignment).
		if i := fs.localSlot(idxs[0]); i >= 0 && inlineable(s.X) {
			fs.expr(s.X)
			fs.emit(s.Pos, OpSetIndexL, l.slot, i)
			return
		}
		fs.expr(idxs[0])
		fs.expr(s.X)
		fs.emit(s.Pos, OpSetIndex, l.slot)
		return
	}
	if s.Op != "=" && len(idxs) == 1 && l.enumOf < 0 {
		// `g[p] op= v` on a Grid and `xs[i] op= v` on a List: the index once, into a local, the element
		// read as `g[p]` reads it, then set as `g[p] = w` sets it (so as fast as writing that out).
		t := fs.tyAt(s.Target.(*Index).X)
		list := t != nil && t.name == "List" && !t.rigid && fs.typeOf(idxs[0]) == tInt
		if list || (t != nil && t.name == "Grid" && !t.rigid) {
			i := fs.newSlot()
			fs.expr(idxs[0])
			fs.emit(s.Pos, OpStore, i)
			if list {
				fs.emit(s.Pos, OpIndexLL, l.slot, i)
			} else {
				fs.emit(s.Pos, OpLoad, i)
				fs.emit(s.Pos, OpGridAt, 0, l.slot+1)
			}
			fs.value(s)
			fs.emit(s.Pos, OpSetIndexL, l.slot, i)
			return
		}
	}
	if s.Op == "=" {
		for _, ix := range idxs {
			fs.expr(ix)
		}
	} else {
		// Each index is evaluated once, then used both to read the old element and to store the new one.
		tmps := make([]int, len(idxs))
		for i, ix := range idxs {
			tmps[i] = fs.newSlot()
			fs.expr(ix)
			fs.emit(s.Pos, OpStore, tmps[i])
		}
		for _, t := range tmps {
			fs.emit(s.Pos, OpLoad, t)
		}
		fs.emit(s.Pos, OpLoadB, l.slot)
		for _, t := range tmps {
			fs.emit(s.Pos, OpLoad, t)
			fs.emit(s.Pos, OpIndex)
		}
	}
	fs.value(s)
	fs.emit(s.Pos, OpMut, l.slot, len(idxs)-1, builtinIndex["__set_index"], 2)
	fs.emit(s.Pos, OpPop)
}

// value pushes the value an assignment stores; for `x op= v` the old value of x is already on the stack.
func (fs *funcState) value(s *AssignStmt) {
	fs.expr(s.X)
	if s.Op != "=" && !fs.posArith(s.Pos, s.Op, s.Target) {
		fs.binOp(s.Pos, s.Op, fs.typeOf(s.Target), fs.typeOf(s.X))
	}
}

// ---- patterns ----

// pattern tests the value in slot against pat, binding names; failed tests append jumps to fails.
// failUnmatched aborts with code when control reaches any of the fails jumps from pattern.
func (fs *funcState) failUnmatched(pos Pos, fails []int, msg, code string) {
	if len(fails) == 0 {
		return
	}
	skip := fs.emit(pos, OpJmp, 0)
	for _, f := range fails {
		fs.patch(f)
	}
	fs.emit(pos, OpFail, fs.constIdx(Text(msg)), fs.constIdx(Text(code)))
	fs.patch(skip)
}

// patternOrFail tests the value in slot against pat, aborting with code when it does not match.
func (fs *funcState) patternOrFail(pos Pos, slot int, pat Pattern, msg, code string) {
	var fails []int
	fs.patFail = []int{fs.constIdx(Text(msg)), fs.constIdx(Text(code))}
	fs.pattern(slot, pat, &fails)
	fs.patFail = nil
	fs.failUnmatched(pos, fails, msg, code)
}

func (fs *funcState) pattern(slot int, pat Pattern, fails *[]int) {
	switch p := pat.(type) {
	case *PWild:
	case *PBind:
		s := fs.declare(p.Pos, p.Name, false)
		fs.emit(p.Pos, OpLoad, slot)
		fs.emit(p.Pos, OpStore, s)
	case *PLit:
		fs.emit(p.Pos, OpLoadB, slot)
		fs.expr(p.X)
		if _, text := p.X.(*TextLit); text {
			// The checker made the value a Text too: the Text jump, as Rust's JmpEqT.
			*fails = append(*fails, fs.emit(p.Pos, OpJmpFEqT, 0, 0))
		} else {
			*fails = append(*fails, fs.emit(p.Pos, OpJmpFEq, 0))
		}
	case *PText:
		tp := textPat{lits: []string{""}}
		for _, part := range p.Parts {
			switch q := part.(type) {
			case *PLit:
				tp.lits[len(tp.lits)-1] += q.X.(*TextLit).V
			case *PBind:
				tp.slots = append(tp.slots, int32(fs.declare(q.Pos, q.Name, false)))
				tp.lits = append(tp.lits, "")
			case *PWild:
				tp.slots = append(tp.slots, -1)
				tp.lits = append(tp.lits, "")
			}
		}
		fs.proto.TextPats = append(fs.proto.TextPats, tp)
		*fails = append(*fails, fs.emit(p.Pos, OpTextPat, 0, slot, len(fs.proto.TextPats)-1))
	case *PCtor:
		trusted := fs.trustTag
		fs.trustTag = false
		ci := fs.c.prog.Ctors[p.Name]
		if ci == nil {
			fs.c.errAt(p.Pos, fs.owner, "E-NAME-UNDEFINED", "", "unknown constructor `%s`", p.Name)
			return
		}
		if len(p.Args) != len(ci.Fields) && !(len(p.Args) == 0 && ci.IsRecord) {
			fs.c.errAt(p.Pos, fs.owner, "E-ARITY", "", "constructor `%s` has %d fields, pattern gives %d",
				p.Name, len(ci.Fields), len(p.Args))
			return
		}
		// A record type has one constructor, and the checker proved the value has this type.
		switch {
		case ci.IsRecord || trusted:
		case fs.patFail != nil:
			fs.emit(p.Pos, OpCheckTag, slot, ci.ID, fs.patFail[0], fs.patFail[1])
		default:
			*fails = append(*fails, fs.emit(p.Pos, OpJmpNotTag, 0, slot, ci.ID))
		}
		for i, a := range p.Args {
			switch ap := a.(type) {
			case *PWild:
				continue
			case *PBind:
				fs.emit(ap.Pos, OpFieldStore, slot, i, fs.declare(ap.Pos, ap.Name, false))
			default:
				tmp := fs.newSlot()
				fs.emit(a.P(), OpFieldStore, slot, i, tmp)
				fs.pattern(tmp, a, fails)
			}
		}
	}
}

// ---- expressions ----

func (fs *funcState) expr(e Expr) {
	switch e := e.(type) {
	case *IntLit:
		v := Int(e.V)
		if t := fs.tyAt(e); t != nil && t.name == "Float" {
			v = Float(float64(e.V)) // an Int literal of type `T: Num`, in T's Float instantiation
		} else if t != nil && t.name == "Frac" {
			v = newFrac(e.V, 1)
		}
		fs.emit(e.Pos, OpConst, fs.constIdx(v))
	case *FloatLit:
		fs.emit(e.Pos, OpConst, fs.constIdx(Float(e.V)))
	case *TextLit:
		fs.emit(e.Pos, OpConst, fs.constIdx(Text(e.V)))
	case *BoolLit:
		if e.V {
			fs.emit(e.Pos, OpTrue)
		} else {
			fs.emit(e.Pos, OpFalse)
		}
	case *Ident:
		fs.ident(e, false)
	case *ListLit:
		if fs.constLit(e) {
			return
		}
		for _, x := range e.Elems {
			fs.expr(x)
		}
		fs.emit(e.Pos, OpList, len(e.Elems))
	case *RecordLit:
		if fs.constLit(e) {
			return
		}
		fs.recordLit(e)
	case *Call:
		if fs.constLit(e) {
			return
		}
		fs.call(e)
		fs.provCall(e)
	case *Field:
		// A fused `enumerate` loop's Pair is never built for its fields.
		if id, ok := e.X.(*Ident); ok {
			if l := fs.lookupLocal(id.Name); l != nil && l.enumOf >= 0 && (e.Name == "first" || e.Name == "second") {
				if e.Name == "first" {
					fs.emit(e.Pos, OpAddLK, l.enumOf, -1)
				} else {
					fs.emit(e.Pos, OpLoad, l.slot)
				}
				return
			}
		}
		// A field of a record whose type the checker knows is at a fixed index.
		if t := fs.tyAt(e.X); t != nil && !t.rigid {
			if ci := fs.c.prog.Ctors[t.name]; ci != nil && ci.IsRecord && ci.Type == t.name {
				if i := slices.Index(ci.Fields, e.Name); i >= 0 {
					if slot := fs.localSlot(e.X); slot >= 0 {
						fs.emit(e.Pos, OpFieldLL, slot, i)
					} else {
						fs.expr(e.X)
						fs.emit(e.Pos, OpFieldAt, i)
					}
					return
				}
			}
		}
		fs.borrowOrExpr(e.X)
		id, ok := fs.c.fieldIDs[e.Name]
		if !ok {
			id = -1
		}
		fs.emit(e.Pos, OpGetField, fs.constIdx(Text(e.Name)), id)
	case *Index:
		if t := fs.tyAt(e.X); t != nil && t.name == "List" && !t.rigid && fs.typeOf(e.Idx) == tInt {
			fs.listIndex(e)
			return
		}
		if t := fs.tyAt(e.X); t != nil && t.name == "Grid" && !t.rigid {
			g := fs.gridOperand(e.X)
			fs.emit(e.Pos, OpGridAt, fs.gridPos(e.Idx), g)
			return
		}
		fs.borrowOrExpr(e.X)
		fs.expr(e.Idx)
		fs.emit(e.Pos, OpIndex)
	case *Unary:
		fs.expr(e.X)
		if e.Op == "not" {
			fs.emit(e.Pos, OpNot)
		} else if e.Op == "~" {
			fs.emit(e.Pos, OpBitNot)
		} else {
			fs.emit(e.Pos, OpNeg)
		}
	case *Binary:
		fs.binary(e)
	case *Range:
		fs.expr(e.Lo)
		fs.expr(e.Hi)
		inc := 0
		if e.Inclusive {
			inc = 1
		}
		fs.emit(e.Pos, OpRange, inc)
	case *If:
		fs.ifExpr(e, true)
	case *Match:
		fs.match(e, true)
	case *BlockExpr:
		fs.push()
		fs.block(e.B, true)
		fs.pop()
	case *For:
		fs.forExpr(e)
	case *While:
		fs.whileExpr(e)
	case *Break, *Continue:
		fs.jumpOut(e)
	case *Lambda:
		fs.lambda(e)
	case *With:
		fs.expr(e.X)
		names := make([]string, len(e.Fields))
		for i, f := range e.Fields {
			names[i] = f.Name
			fs.expr(f.X)
		}
		fs.proto.NameLists = append(fs.proto.NameLists, names)
		fs.emit(e.Pos, OpWith, len(fs.proto.NameLists)-1, len(e.Fields))
	case *Try:
		fs.expr(e.X)
		fs.exits = append(fs.exits, fs.emit(e.Pos, OpTry, 0))
	case *Return:
		fs.expr(e.X)
		// As for a body's final local: the frame is about to die, so its value need not be shared.
		if _, isIdent := e.X.(*Ident); isIdent && fs.proto.Code[len(fs.proto.Code)-1].Op == OpLoad {
			fs.proto.Code[len(fs.proto.Code)-1].Op = OpLoadMove
		}
		fs.exits = append(fs.exits, fs.emit(e.Pos, OpReturn, 0))
	default:
		panic(fmt.Sprintf("compiler: unhandled expression %T", e))
	}
}

// listIndex compiles xs[i] for a known List and Int, reading locals in place where it can.
func (fs *funcState) listIndex(e *Index) {
	xs, i := fs.localSlot(e.X), fs.localSlot(e.Idx)
	switch {
	case xs >= 0 && i >= 0:
		fs.emit(e.Pos, OpIndexLL, xs, i)
	case i >= 0:
		fs.expr(e.X)
		fs.emit(e.Pos, OpIndexSL, i)
	default:
		fs.borrowOrExpr(e.X)
		fs.expr(e.Idx)
		fs.emit(e.Pos, OpIndexL)
	}
}

// callsOnly gives, for each builtin that only calls a function argument (never keeps or returns it,
// and does not mutate its first argument), that argument's index.
var callsOnly = map[string]int{"map": 1, "flat_map": 1, "filter": 1, "any": 1, "all": 1, "count": 1,
	"find": 1, "fold": 2, "scan": 2, "sort_by": 1, "sort_by_desc": 1,
	"min_by": 1, "max_by": 1, "bfs": 1}

func callsOnlyArg(name string) int {
	if i, ok := callsOnly[name]; ok {
		return i
	}
	return -1
}

// localSlot is the slot of e when it is a plain local of this function, or -1.
func (fs *funcState) localSlot(e Expr) int {
	if id, ok := e.(*Ident); ok {
		if l := fs.lookupLocal(id.Name); l != nil && l.enumOf < 0 {
			return l.slot
		}
	}
	return -1
}

// borrowOrExpr loads a plain local without sharing it, for ops that read and do not retain.
func (fs *funcState) borrowOrExpr(e Expr) {
	if id, ok := e.(*Ident); ok {
		if l := fs.lookupLocal(id.Name); l != nil && l.enumOf < 0 {
			fs.emit(id.Pos, OpLoadB, l.slot)
			return
		}
	}
	fs.expr(e)
}

func (fs *funcState) ident(e *Ident, asCallee bool) {
	if l := fs.lookupLocal(e.Name); l != nil {
		if l.enumOf >= 0 {
			fs.loadEnumPair(e.Pos, l.enumOf, l.slot)
			return
		}
		fs.emit(e.Pos, OpLoad, l.slot)
		return
	}
	if gi, ok := fs.c.prog.GlobalIdx[e.Name]; ok {
		fs.emit(e.Pos, OpGlobal, gi)
		return
	}
	if _, ok := fs.c.prog.Defs[e.Name]; ok {
		fs.checkEffects(e.Pos, e.Name, fs.c.defs[e.Name].Effects)
		fs.emit(e.Pos, OpFunc, fs.c.defProto(e.Name, e))
		return
	}
	if ci := fs.c.prog.Ctors[e.Name]; ci != nil {
		if len(ci.Fields) == 0 {
			fs.emit(e.Pos, OpConst, fs.constIdx(fs.c.nullaryValue(ci)))
		} else {
			fs.c.errAt(e.Pos, fs.owner, "E-CTOR-VALUE", "wrap it: `fn(x) => "+e.Name+"(x)`",
				"constructor `%s` takes %d fields and cannot be used as a value", e.Name, len(ci.Fields))
		}
		return
	}
	if bi, ok := builtinIndex[e.Name]; ok && !strings.HasPrefix(e.Name, "__") {
		b := builtinList[bi]
		if b.Mutates {
			fs.c.errAt(e.Pos, fs.owner, "E-MUT-VALUE", "", "`%s` mutates a var and cannot be used as a value", e.Name)
		}
		if b.Effect != "" {
			fs.checkEffects(e.Pos, e.Name, []string{b.Effect})
		}
		if t := fs.tyAt(e); (e.Name == "sum" || e.Name == "product") && t != nil && t.name == "Fn" {
			switch r := t.args[len(t.args)-1].prune(); {
			case e.Name == "sum" && scalarOf(r) == tFloat:
				bi = builtinIndex["__fsum"]
			case r.name == "Frac":
				bi = builtinIndex["__q"+e.Name]
			}
		}
		fs.emit(e.Pos, OpBuiltin, bi)
		return
	}
	fs.undefined(e.Pos, e.Name)
}

func (fs *funcState) undefined(pos Pos, name string) {
	var cands []string
	for f := fs; f != nil; f = f.parent {
		for _, sc := range f.scopes {
			for n := range sc {
				cands = append(cands, n)
			}
		}
	}
	for n := range fs.c.prog.Defs {
		cands = append(cands, n)
	}
	for n := range fs.c.prog.GlobalIdx {
		cands = append(cands, n)
	}
	for n := range fs.c.prog.Ctors {
		cands = append(cands, n)
	}
	for n := range builtinIndex {
		if !strings.HasPrefix(n, "__") {
			cands = append(cands, n)
		}
	}
	best, bd := "", 3
	sort.Strings(cands)
	for _, cnd := range cands {
		if d := editDistance(name, cnd); d < bd {
			best, bd = cnd, d
		}
	}
	fix := foreignHint(name)
	if fix == "" && best != "" {
		fix = "did you mean `" + best + "`?"
	}
	fs.c.errAt(pos, fs.owner, "E-NAME-UNDEFINED", fix, "`%s` is not defined", name)
}

func editDistance(a, b string) int {
	prev := make([]int, len(b)+1)
	for j := range prev {
		prev[j] = j
	}
	for i := 1; i <= len(a); i++ {
		cur := make([]int, len(b)+1)
		cur[0] = i
		for j := 1; j <= len(b); j++ {
			cost := 1
			if a[i-1] == b[j-1] {
				cost = 0
			}
			cur[j] = min(prev[j]+1, cur[j-1]+1, prev[j-1]+cost)
		}
		prev = cur
	}
	return prev[len(b)]
}

func (fs *funcState) checkEffects(pos Pos, callee string, needed []string) {
	for _, e := range needed {
		if fs.effects != nil && fs.effects[e] {
			continue
		}
		if fs.effects == nil {
			fs.c.errAt(pos, fs.owner, "E-EFFECT-UNDECLARED", "",
				"`%s` needs effect %s, but constants and tests must be pure", callee, e)
			continue
		}
		fs.c.errAt(pos, fs.owner, "E-EFFECT-UNDECLARED", fmt.Sprintf("add `effects [%s]` to `%s`", e, fs.owner),
			"call to `%s` needs effect %s, which `%s` does not declare", callee, e, fs.owner)
	}
}

func (fs *funcState) recordLit(e *RecordLit) {
	ci := fs.c.prog.Types[e.Type]
	if ci == nil {
		if fs.c.prog.Ctors[e.Type] != nil {
			fs.c.errAt(e.Pos, fs.owner, "E-RECORD-SYNTAX", "use `"+e.Type+"(...)`",
				"`%s` is a union constructor; braces are for records", e.Type)
		} else {
			fs.c.errAt(e.Pos, fs.owner, "E-NAME-UNDEFINED", "", "unknown record type `%s`", e.Type)
		}
		return
	}
	given := map[string]Expr{}
	for _, f := range e.Fields {
		if _, dup := given[f.Name]; dup {
			fs.c.errAt(f.Pos, fs.owner, "E-RECORD-FIELD", "", "field `%s` is given twice", f.Name)
		}
		given[f.Name] = f.X
	}
	for _, f := range e.Fields {
		found := false
		for _, n := range ci.Fields {
			found = found || n == f.Name
		}
		if !found {
			fs.c.errAt(f.Pos, fs.owner, "E-RECORD-FIELD", "", "`%s` has no field `%s` (fields: %s)", e.Type, f.Name,
				strings.Join(ci.Fields, ", "))
		}
	}
	for _, n := range ci.Fields {
		x, ok := given[n]
		if !ok {
			fs.c.errAt(e.Pos, fs.owner, "E-RECORD-FIELD", "", "`%s` is missing field `%s`", e.Type, n)
			fs.emit(e.Pos, OpUnit)
			continue
		}
		fs.expr(x)
	}
	fs.emit(e.Pos, OpData, ci.ID, len(ci.Fields))
}

func (fs *funcState) call(e *Call) {
	id, isIdent := e.Fn.(*Ident)
	if !isIdent {
		fs.expr(e.Fn)
		for _, a := range e.Args {
			fs.expr(a)
		}
		fs.emit(e.Pos, OpCall, len(e.Args))
		return
	}
	name := id.Name
	// A local holding a function value shadows global names (not for method syntax).
	if !e.Method {
		if l := fs.lookupLocal(name); l != nil {
			fs.ident(id, true)
			fs.args(e.Args)
			fs.emit(e.Pos, OpCall, len(e.Args))
			return
		}
	}
	if _, ok := fs.c.prog.Defs[name]; ok {
		di := fs.c.defProto(name, e)
		d := fs.c.defs[name]
		if len(e.Args) != len(d.Params) {
			fs.c.errAt(e.Pos, fs.owner, "E-ARITY", hiddenBuiltinFix(name), "`%s` takes %d arguments, got %d", name,
				len(d.Params), len(e.Args))
		}
		fs.checkEffects(e.Pos, name, d.Effects)
		for i, a := range e.Args {
			// A local passed to a def may be borrowed (borrow.go), when no later argument can change it
			// before the call.
			if slot := fs.localSlot(a); slot >= 0 && allInlineable(e.Args[i+1:]...) {
				fs.emit(a.P(), OpLoadArg, slot, di, i)
			} else {
				fs.expr(a)
			}
		}
		fs.emit(e.Pos, OpCallFn, di, len(e.Args))
		return
	}
	if ci := fs.c.prog.Ctors[name]; ci != nil {
		if len(e.Args) != len(ci.Fields) {
			fs.c.errAt(e.Pos, fs.owner, "E-ARITY", "", "constructor `%s` takes %d fields, got %d", name,
				len(ci.Fields), len(e.Args))
		}
		fs.args(e.Args)
		fs.emit(e.Pos, OpData, ci.ID, len(e.Args))
		return
	}
	if bi, ok := builtinIndex[name]; ok && !strings.HasPrefix(name, "__") {
		b := builtinList[bi]
		if len(e.Args) < b.Min || len(e.Args) > b.Max {
			want := fmt.Sprint(b.Min)
			if b.Max != b.Min {
				want = fmt.Sprintf("%d to %d", b.Min, b.Max)
			}
			fix := ""
			if name == "range" && len(e.Args) == 1 {
				fix = "for 0 up to n write `0..n` (or `range(0, n)` for a List)"
			}
			fs.c.errAt(e.Pos, fs.owner, "E-ARITY", fix, "`%s` takes %s arguments, got %d", name, want, len(e.Args))
			return
		}
		if b.Effect != "" {
			fs.checkEffects(e.Pos, name, []string{b.Effect})
		}
		if b.Mutates {
			l, idxs, ok := fs.placeRoot(e.Args[0], "changed by `"+name+"`")
			if !ok {
				return
			}
			for _, ix := range idxs {
				fs.expr(ix)
			}
			fs.args(e.Args[1:])
			fs.emit(e.Pos, OpMut, l.slot, len(idxs), bi, len(e.Args)-1)
			return
		}
		if fs.inlineHO(e, name) || fs.gridCall(e, name) {
			return
		}
		if name == "sum" && fs.typeOf(e) == tFloat {
			bi = builtinIndex["__fsum"]
		}
		if (name == "sum" || name == "product") && fs.isFracAt(e) {
			bi = builtinIndex["__q"+name]
		}
		if name == "bfs" && fs.bfsMany(e) {
			bi = builtinIndex["__bfs_many"]
		}
		if (name == "shortest" || name == "dijkstra") && fs.shortestMany(e) {
			bi = builtinIndex["__"+name+"_many"]
		}
		if name == "solve" && fs.solveMaps(e) {
			bi = builtinIndex["__solve_map"]
		}
		for i, a := range e.Args {
			if i == 0 && b.Borrow {
				fs.borrowOrExpr(a)
			} else if lam, ok := a.(*Lambda); ok && callsOnlyArg(name) == i && allInlineable(e.Args[i+1:]...) {
				// Nothing can change a var the lambda captures before the builtin returns.
				saved := fs.callOnly
				fs.callOnly = lam
				fs.expr(a)
				fs.callOnly = saved
			} else {
				fs.expr(a)
			}
		}
		fs.emit(e.Pos, OpCallBuiltin, bi, len(e.Args))
		return
	}
	if e.Method {
		fs.c.errAt(id.Pos, fs.owner, "E-NAME-UNDEFINED", foreignHint(name), "no function `%s` for method call `.%s(...)`",
			name, name)
		return
	}
	fs.undefined(id.Pos, name)
}

func (fs *funcState) isCapturable(name string) bool {
	for f := fs.parent; f != nil; f = f.parent {
		if f.scopeLocal(name) != nil {
			return true
		}
	}
	return false
}

func (fs *funcState) args(as []Expr) {
	for _, a := range as {
		fs.expr(a)
	}
}

var binOps = map[string]Op{"+": OpAdd, "-": OpSub, "*": OpMul, "/": OpDiv, "%": OpMod, "++": OpConcat,
	"==": OpEq, "!=": OpNe, "<": OpLt, "<=": OpLe, ">": OpGt, ">=": OpGe}

func (fs *funcState) binary(e *Binary) {
	switch e.Op {
	case "and":
		fs.expr(e.L)
		j := fs.emit(e.Pos, OpJmpFKeep, 0)
		fs.expr(e.R)
		fs.patch(j)
		return
	case "or":
		fs.expr(e.L)
		j := fs.emit(e.Pos, OpJmpTKeep, 0)
		fs.expr(e.R)
		fs.patch(j)
		return
	}
	if k, ok := bitKinds[e.Op]; ok {
		fs.expr(e.L)
		if lit, isLit := e.R.(*IntLit); isLit && lit.V == int64(int32(lit.V)) {
			fs.emit(e.Pos, OpBitSK, k, int(lit.V))
			return
		}
		fs.expr(e.R)
		fs.emit(e.Pos, OpBitI, k)
		return
	}
	if e.Op == "==" || e.Op == "!=" {
		if x, ci := fs.tagComparison(e); ci != nil {
			fs.expr(x)
			fs.emit(e.Pos, OpTestTag, ci.ID)
			if e.Op == "!=" {
				fs.emit(e.Pos, OpNot)
			}
			return
		}
	}
	if fs.intArith(e.Op, e.L, e.R) {
		return
	}
	fs.expr(e.L)
	fs.expr(e.R)
	if fs.posArith(e.Pos, e.Op, e.L) {
		return
	}
	fs.binOp(e.Pos, e.Op, fs.typeOf(e.L), fs.typeOf(e.R))
}

// posArith emits `+` or `-` of two Pos values already on the stack, when the checker proved l a Pos.
func (fs *funcState) posArith(pos Pos, op string, l Expr) bool {
	if t := fs.tyAt(l); t == nil || t.name != "Pos" || t.rigid || op != "+" && op != "-" {
		return false
	}
	fs.emit(pos, OpPosArith, arithKinds[op])
	return true
}

// gridCall compiles a call of get_or, contains or get-by-index on a value the checker proved a Grid
// to a GRID instruction, and reports whether it did.
func (fs *funcState) gridCall(e *Call, name string) bool {
	var op Op
	switch {
	case name == "get_or" && len(e.Args) == 3:
		op = OpGridGetOr
	case name == "contains" && len(e.Args) == 2:
		op = OpGridHas
	default:
		return false
	}
	if t := fs.tyAt(e.Args[0]); t == nil || t.name != "Grid" || t.rigid {
		return false
	}
	g := fs.gridOperand(e.Args[0])
	parts := fs.gridPos(e.Args[1])
	for _, a := range e.Args[2:] {
		fs.expr(a)
	}
	fs.emit(e.Pos, op, parts, g)
	return true
}

// gridOperand returns a GRID instruction's B operand for grid g: 1 + its slot when it is a plain local,
// read in place, else 0 after pushing it.
func (fs *funcState) gridOperand(g Expr) int {
	if s := fs.localSlot(g); s >= 0 {
		return s + 1
	}
	fs.expr(g)
	return 0
}

// gridPos compiles the Pos argument of a GRID instruction and returns the instruction's A operand: 1
// when it is written `Pos(r, c)` or `Pos { r: .., c: .. }`, which pushes r and c without building the
// Pos, else 0.
func (fs *funcState) gridPos(e Expr) int {
	var r, c Expr
	switch x := e.(type) {
	case *Call:
		if id, ok := x.Fn.(*Ident); ok && id.Name == "Pos" && len(x.Args) == 2 {
			r, c = x.Args[0], x.Args[1]
		}
	case *RecordLit:
		if x.Type == "Pos" && len(x.Fields) == 2 && x.Fields[0].Name == "r" && x.Fields[1].Name == "c" {
			r, c = x.Fields[0].X, x.Fields[1].X
		}
	}
	if r == nil || fs.typeOf(r) != tInt || fs.typeOf(c) != tInt || fs.lookupLocal("Pos") != nil {
		fs.expr(e)
		return 0
	}
	fs.expr(r)
	fs.expr(c)
	return 1
}

var cmpKinds = map[string]int{"<": 0, "<=": 1, ">": 2, ">=": 3, "==": 4, "!=": 5}

var arithKinds = map[string]int{"+": 0, "-": 1, "*": 2, "/": 3, "%": 4}

// bitKinds are the bit operators' operands of BIT_I and BIT_SK.
var bitKinds = map[string]int{"&": 0, "|": 1, "^": 2, "<<": 3, ">>": 4}

// binOp emits operator op for two operands already on the stack, typed when both have known type
// l == r (the checker makes the two sides agree).
func (fs *funcState) binOp(pos Pos, op string, l, r sType) {
	if k, ok := bitKinds[op]; ok {
		fs.emit(pos, OpBitI, k)
		return
	}
	if l == r {
		ak, isArith := arithKinds[op]
		ck, isCmp := cmpKinds[op]
		switch {
		case l == tInt && isArith:
			fs.emit(pos, intOps[op][0])
			return
		case l == tFloat && isArith:
			fs.emit(pos, OpArithF, ak)
			return
		case l == tInt && isCmp:
			fs.emit(pos, OpCmpI, ck)
			return
		case l == tFloat && isCmp:
			fs.emit(pos, OpCmpF, ck)
			return
		case l == tText && (op == "==" || op == "!="):
			fs.emit(pos, OpEqT, ck-4)
			return
		case l == tText && op == "++":
			fs.emit(pos, OpConcatT)
			return
		}
	}
	fs.emit(pos, binOps[op])
}

// typedJumpUnless compiles a comparison of two known Floats, or `==`/`!=` on two known Texts, as a
// typed jump taken when it is false; it returns -1 for other operands.
func (fs *funcState) typedJumpUnless(e *Binary) int {
	t, ck := fs.typeOf(e.L), cmpKinds[e.Op]
	if t != fs.typeOf(e.R) || !(t == tFloat || t == tText && ck >= 4) {
		return -1
	}
	fs.expr(e.L)
	fs.expr(e.R)
	if t == tFloat {
		return fs.emit(e.Pos, OpJmpFCmpF, 0, ck)
	}
	return fs.emit(e.Pos, OpJmpFEqT, 0, ck-4)
}

// Typed Int instructions, one per arithmetic operator and operand shape (see bytecode.go).
var intOps = map[string][5]Op{ // stack-stack, local-local, local-immediate, stack-local, stack-immediate
	"+": {OpAddI, OpAddLL, OpAddLK, OpAddSL, OpAddSK}, "-": {OpSubI, OpSubLL, OpSubLK, OpSubSL, OpSubSK},
	"*": {OpMulI, OpMulLL, OpMulLK, OpMulSL, OpMulSK}, "/": {OpDivI, OpDivLL, OpDivLK, OpDivSL, OpDivSK},
	"%": {OpModI, OpModLL, OpModLK, OpModSL, OpModSK},
}

// Typed Int compare-and-branch instructions (jump unless): stack-stack, local-local, local-immediate,
// stack-immediate.
var intJumps = map[string][4]Op{
	"<": {OpJmpFLtI, OpJmpFLtLL, OpJmpFLtLK, OpJmpFLtSK}, "<=": {OpJmpFLeI, OpJmpFLeLL, OpJmpFLeLK, OpJmpFLeSK},
	">": {OpJmpFGtI, OpJmpFGtLL, OpJmpFGtLK, OpJmpFGtSK}, ">=": {OpJmpFGeI, OpJmpFGeLL, OpJmpFGeLK, OpJmpFGeSK},
	"==": {OpJmpFEqI, OpJmpFEqLL, OpJmpFEqLK, OpJmpFEqSK}, "!=": {OpJmpFNeI, OpJmpFNeLL, OpJmpFNeLK, OpJmpFNeSK},
}

// flipped is the comparison with its operands swapped: `0 < x` is `x > 0`.
var flipped = map[string]string{"<": ">", "<=": ">=", ">": "<", ">=": "<=", "==": "==", "!=": "!="}

const (
	opndExpr = iota
	opndLocal
	opndImm
)

// intOperand classifies an Int operand: a local (its slot), an Int literal that fits an int32
// operand (its value), or any other expression.
func (fs *funcState) intOperand(e Expr) (int, int) {
	switch x := e.(type) {
	case *Ident:
		if l := fs.lookupLocal(x.Name); l != nil && fs.typeOf(x) == tInt {
			return opndLocal, l.slot
		}
	case *IntLit:
		if x.V == int64(int32(x.V)) {
			return opndImm, int(x.V)
		}
	}
	return opndExpr, 0
}

// intArith compiles `l op r` as a typed instruction when both sides are known Ints, and reports
// whether it did. Operands are evaluated left to right, as in the generic form.
func (fs *funcState) intArith(op string, l, r Expr) bool {
	ops, ok := intOps[op]
	if !ok || fs.typeOf(l) != tInt || fs.typeOf(r) != tInt {
		return false
	}
	pos := l.P()
	lk, lv := fs.intOperand(l)
	rk, rv := fs.intOperand(r)
	switch {
	case lk == opndLocal && rk == opndLocal:
		fs.emit(pos, ops[1], lv, rv)
	case lk == opndLocal && rk == opndImm:
		fs.emit(pos, ops[2], lv, rv)
	case lk == opndImm && rk == opndLocal && (op == "+" || op == "*"):
		fs.emit(pos, ops[2], rv, lv)
	case rk == opndLocal:
		fs.expr(l)
		fs.emit(pos, ops[3], rv)
	case rk == opndImm:
		fs.expr(l)
		fs.emit(pos, ops[4], rv)
	default:
		fs.expr(l)
		fs.expr(r)
		fs.emit(pos, ops[0])
	}
	return true
}

// intJumpUnless compiles a comparison of two known Ints as a typed jump taken when it is false, and
// returns the jump to patch, or -1 when the operands are not both known Ints.
func (fs *funcState) intJumpUnless(e *Binary) int {
	ops, ok := intJumps[e.Op]
	if !ok || fs.typeOf(e.L) != tInt || fs.typeOf(e.R) != tInt {
		return -1
	}
	lk, lv := fs.intOperand(e.L)
	rk, rv := fs.intOperand(e.R)
	switch {
	case lk == opndLocal && rk == opndLocal:
		return fs.emit(e.Pos, ops[1], 0, lv, rv)
	case lk == opndLocal && rk == opndImm:
		return fs.emit(e.Pos, ops[2], 0, lv, rv)
	case lk == opndImm && rk == opndLocal:
		return fs.emit(e.Pos, intJumps[flipped[e.Op]][2], 0, rv, lv)
	case rk == opndImm:
		fs.expr(e.L)
		return fs.emit(e.Pos, ops[3], 0, 0, rv)
	}
	fs.expr(e.L)
	fs.expr(e.R)
	return fs.emit(e.Pos, ops[0], 0)
}

// tagComparison recognizes `x == None` (either way round): equality with a constructor that has no
// fields only needs a tag test. It returns the other operand and the constructor.
func (fs *funcState) tagComparison(e *Binary) (Expr, *CtorInfo) {
	if ci := fs.nullaryCtor(e.R); ci != nil {
		return e.L, ci
	}
	if ci := fs.nullaryCtor(e.L); ci != nil {
		return e.R, ci
	}
	return nil, nil
}

// nullaryCtor returns the constructor e names when it is one without fields and nothing shadows it.
func (fs *funcState) nullaryCtor(e Expr) *CtorInfo {
	id, ok := e.(*Ident)
	if !ok || fs.lookupLocal(id.Name) != nil || fs.isCapturable(id.Name) {
		return nil
	}
	if _, ok := fs.capIdx[id.Name]; ok {
		return nil
	}
	if _, ok := fs.c.prog.GlobalIdx[id.Name]; ok {
		return nil
	}
	if _, ok := fs.c.prog.Defs[id.Name]; ok {
		return nil
	}
	if ci := fs.c.prog.Ctors[id.Name]; ci != nil && len(ci.Fields) == 0 {
		return ci
	}
	return nil
}

func (c *compiler) nullaryValue(ci *CtorInfo) Value {
	v, ok := c.nullary[ci.ID]
	if !ok {
		v = dataVal(newData(ci, 0))
		if ci.ID == noneID {
			v = noneValue
		}
		c.nullary[ci.ID] = v
	}
	return v
}

var jumpUnless = map[string]Op{"==": OpJmpFEq, "!=": OpJmpFNe, "<": OpJmpFLt, "<=": OpJmpFLe, ">": OpJmpFGt,
	">=": OpJmpFGe}

// jumpIf compiles a condition as branches: the returned jumps, to be patched, are taken when the
// condition's value is `sense`; otherwise control falls through. Comparisons fuse with their jump.
func (fs *funcState) jumpIf(cond Expr, sense bool) []int {
	switch e := cond.(type) {
	case *Unary:
		if e.Op == "not" {
			return fs.jumpIf(e.X, !sense)
		}
	case *Binary:
		switch {
		case e.Op == "and" && !sense, e.Op == "or" && sense:
			return append(fs.jumpIf(e.L, sense), fs.jumpIf(e.R, sense)...)
		case e.Op == "and" || e.Op == "or":
			skip := fs.jumpIf(e.L, !sense)
			js := fs.jumpIf(e.R, sense)
			for _, j := range skip {
				fs.patch(j)
			}
			return js
		}
		if op, ok := jumpUnless[e.Op]; ok && !sense {
			if j := fs.intJumpUnless(e); j >= 0 {
				return []int{j}
			}
			if j := fs.typedJumpUnless(e); j >= 0 {
				return []int{j}
			}
			if _, ci := fs.tagComparison(e); ci == nil {
				fs.expr(e.L)
				fs.expr(e.R)
				return []int{fs.emit(e.Pos, op, 0)}
			}
		}
	}
	fs.expr(cond)
	if sense {
		return []int{fs.emit(cond.P(), OpJmpT, 0)}
	}
	return []int{fs.emit(cond.P(), OpJmpF, 0)}
}

// ifExpr compiles an `if`; when want, it leaves its value on the stack.
func (fs *funcState) ifExpr(e *If, want bool) {
	if want && e.Else == nil {
		// An `if` without `else` is Unit, whichever branch runs.
		fs.ifExpr(e, false)
		fs.emit(e.Pos, OpUnit)
		return
	}
	var ends []int
	for i, cond := range e.Conds {
		next := fs.jumpIf(cond, false)
		fs.push()
		fs.block(e.Thens[i], want)
		fs.pop()
		if i < len(e.Conds)-1 || e.Else != nil || want {
			ends = append(ends, fs.emit(e.Pos, OpJmp, 0))
		}
		for _, j := range next {
			fs.patch(j)
		}
	}
	if e.Else != nil {
		fs.push()
		fs.block(e.Else, want)
		fs.pop()
	} else if want {
		fs.emit(e.Pos, OpUnit)
	}
	for _, j := range ends {
		fs.patch(j)
	}
}

// match compiles a `match`; when want, it leaves its value on the stack.
func (fs *funcState) match(e *Match, want bool) {
	// A `let` or parameter is matched in place; anything else is evaluated once into a slot.
	tmp := -1
	if id, ok := e.Scrut.(*Ident); ok {
		if l := fs.lookupLocal(id.Name); l != nil && !l.mutable && l.enumOf < 0 {
			tmp = l.slot
		}
	}
	if tmp < 0 {
		fs.expr(e.Scrut)
		tmp = fs.newSlot()
		fs.emit(e.Pos, OpStore, tmp)
	}
	exhaustive := fs.checkExhaustive(e)
	if fs.switchMatch(e, tmp, want) {
		return
	}
	var ends []int
	for i, arm := range e.Arms {
		fs.push()
		var fails []int
		// Each constructor of an exhaustive match has an arm that takes all its values, so only the last
		// arm's own constructor reaches the last arm: its tag needs no test.
		fs.trustTag = exhaustive && i == len(e.Arms)-1
		fs.pattern(tmp, arm.Pat, &fails)
		fs.trustTag = false
		if arm.Guard != nil {
			fails = append(fails, fs.jumpIf(arm.Guard, false)...)
		}
		if want {
			fs.expr(arm.Body)
		} else {
			fs.discard(arm.Body)
		}
		fs.pop()
		ends = append(ends, fs.emit(arm.Pos, OpJmp, 0))
		for _, f := range fails {
			fs.patch(f)
		}
	}
	fs.emit(e.Pos, OpFail, fs.constIdx(Text("no match arm fits the value")), fs.constIdx(Text("E-RT-MATCH")))
	for _, j := range ends {
		fs.patch(j)
	}
}

// switchMatch compiles a match whose arms are distinct union constructors with names or `_` for
// fields and no guards (optionally ending in `_` or a name) as one SWITCH_TAG jump, instead of a tag test
// per arm. It reports whether the match had that shape.
func (fs *funcState) switchMatch(e *Match, slot int, want bool) bool {
	arms := e.Arms
	var last *Arm
	if n := len(arms); n > 0 && irrefutable(arms[n-1].Pat) && arms[n-1].Guard == nil {
		last, arms = arms[n-1], arms[:n-1]
	}
	if len(arms) < 3 {
		return false
	}
	seen := map[int]bool{}
	lo, hi := -1, -1
	for _, a := range arms {
		pc, ok := a.Pat.(*PCtor)
		if !ok || a.Guard != nil {
			return false
		}
		ci := fs.c.prog.Ctors[pc.Name]
		if ci == nil || ci.IsRecord || seen[ci.ID] || len(pc.Args) != len(ci.Fields) {
			return false
		}
		for _, sub := range pc.Args {
			if !irrefutable(sub) {
				return false
			}
		}
		seen[ci.ID] = true
		if lo < 0 || ci.ID < lo {
			lo = ci.ID
		}
		hi = max(hi, ci.ID)
	}
	sw := tagSwitch{lo: lo, pcs: make([]int32, hi-lo+1)}
	for i := range sw.pcs {
		sw.pcs[i] = -1
	}
	idx := len(fs.proto.Switches)
	fs.proto.Switches = append(fs.proto.Switches, sw)
	fs.emit(e.Pos, OpSwitchTag, slot, idx)
	var ends []int
	arm := func(a *Arm) {
		fs.push()
		fs.trustTag = true
		var fails []int
		fs.pattern(slot, a.Pat, &fails)
		fs.trustTag = false
		if want {
			fs.expr(a.Body)
		} else {
			fs.discard(a.Body)
		}
		fs.pop()
		ends = append(ends, fs.emit(a.Pos, OpJmp, 0))
	}
	for _, a := range arms {
		fs.proto.Switches[idx].pcs[fs.c.prog.Ctors[a.Pat.(*PCtor).Name].ID-lo] = int32(fs.here())
		arm(a)
	}
	fs.proto.Switches[idx].def = int32(fs.here())
	if last != nil {
		arm(last)
	} else {
		fs.emit(e.Pos, OpFail, fs.constIdx(Text("no match arm fits the value")), fs.constIdx(Text("E-RT-MATCH")))
	}
	for _, j := range ends {
		fs.patch(j)
	}
	return true
}

func irrefutable(p Pattern) bool {
	switch p.(type) {
	case *PWild, *PBind:
		return true
	}
	return false
}

// alwaysMatches reports whether p matches every value of its type: `_`, a name, or a record pattern
// whose parts always match.
func (c *compiler) alwaysMatches(p Pattern) bool {
	switch p := p.(type) {
	case *PWild, *PBind:
		return true
	case *PCtor:
		ci := c.prog.Ctors[p.Name]
		if ci == nil || !ci.IsRecord {
			return false
		}
		for _, a := range p.Args {
			if !c.alwaysMatches(a) {
				return false
			}
		}
		return true
	}
	return false
}

// checkExhaustive reports a match that misses a case, and whether it covers every value.
func (fs *funcState) checkExhaustive(e *Match) bool {
	covered := map[string]bool{}
	var siblings []string
	for _, arm := range e.Arms {
		if arm.Guard != nil {
			continue
		}
		switch p := arm.Pat.(type) {
		case *PWild, *PBind:
			return true
		case *PCtor:
			ci := fs.c.prog.Ctors[p.Name]
			if ci == nil {
				return false
			}
			all := true
			for _, a := range p.Args {
				all = all && fs.c.alwaysMatches(a)
			}
			if ci.IsRecord {
				if all {
					return true
				}
				continue
			}
			siblings = ci.Siblings
			if all {
				covered[p.Name] = true
			}
		case *PLit:
			if b, ok := p.X.(*BoolLit); ok {
				covered[fmt.Sprint(b.V)] = true
				siblings = []string{"true", "false"}
			}
		}
	}
	var missing []string
	for _, s := range siblings {
		if !covered[s] {
			missing = append(missing, s)
		}
	}
	if siblings != nil && len(missing) == 0 {
		return true
	}
	if len(missing) > 0 {
		fs.c.errAt(e.Pos, fs.owner, "E-MATCH-NONEXHAUSTIVE", "add arms for: "+strings.Join(missing, ", "),
			"match does not cover: %s", strings.Join(missing, ", "))
		return false
	}
	fs.c.errAt(e.Pos, fs.owner, "E-MATCH-NONEXHAUSTIVE", "add a final `_ -> ...` arm",
		"match on literals or text patterns needs a final `_` arm")
	return false
}

// callsBuiltin reports whether c calls the builtin name with argc arguments, not a def, constructor or
// local function value of the same name.
func (fs *funcState) callsBuiltin(c *Call, name string, argc int) bool {
	id, ok := c.Fn.(*Ident)
	if !ok || id.Name != name || len(c.Args) != argc {
		return false
	}
	if _, ok := fs.c.prog.Defs[name]; ok {
		return false
	}
	if fs.c.prog.Ctors[name] != nil {
		return false
	}
	if !c.Method && (fs.lookupLocal(name) != nil || fs.isCapturable(name)) {
		return false
	}
	_, ok = builtinIndex[name]
	return ok
}

// forPairs compiles `for pat in pairs(xs)` as two index loops, so the pair list is never built.
// A `Pair(a, b)` pattern whose parts are names or `_` binds the elements without making a Pair.
func (fs *funcState) forPairs(e *For, xs Expr) {
	mark := fs.newSlot()
	fs.emit(e.Pos, OpMark, mark)
	loop := &loopCtx{markSlot: mark}
	fs.push()
	fs.expr(xs)
	fs.emit(e.Pos, OpCallBuiltin, builtinIndex["to_list"], 1)
	list := fs.newSlot()
	fs.emit(e.Pos, OpStore, list)
	fs.emit(e.Pos, OpLoadB, list)
	fs.emit(e.Pos, OpCallBuiltin, builtinIndex["length"], 1)
	n := fs.newSlot()
	fs.emit(e.Pos, OpStore, n)
	i, j := fs.newSlot(), fs.newSlot()
	fs.emit(e.Pos, OpConst, fs.constIdx(Int(0)))
	fs.emit(e.Pos, OpStore, i)
	// Both loops test once on entry and then step at the bottom (RANGE_NEXT), like `for i in a..b`.
	exitOuter := fs.emit(e.Pos, OpForRange, i, n, 0)
	outer := fs.here()
	fs.emit(e.Pos, OpAddLK, i, 1)
	fs.emit(e.Pos, OpStore, j)
	exitInner := fs.emit(e.Pos, OpForRange, j, n, 0)
	inner := fs.here()
	element := func(counter int) { fs.emit(e.Pos, OpIndexLL, list, counter) }
	pat := e.Pats[0]
	if pc, ok := pat.(*PCtor); ok && pc.Name == "Pair" && len(pc.Args) == 2 && fs.c.prog.Ctors["Pair"] != nil &&
		fs.c.prog.Ctors["Pair"].Type == "Pair" && isNameOrWild(pc.Args[0]) && isNameOrWild(pc.Args[1]) {
		for k, a := range pc.Args {
			if b, ok := a.(*PBind); ok {
				slot := fs.declare(b.Pos, b.Name, false)
				element([]int{i, j}[k])
				fs.emit(b.Pos, OpStore, slot)
			}
		}
	} else {
		element(i)
		element(j)
		fs.emit(e.Pos, OpData, fs.c.prog.Ctors["Pair"].ID, 2)
		if b, ok := pat.(*PBind); ok {
			fs.emit(e.Pos, OpStore, fs.declare(b.Pos, b.Name, false))
		} else {
			tmp := fs.newSlot()
			fs.emit(e.Pos, OpStore, tmp)
			fs.patternOrFail(e.Pos, tmp, pat, "element does not match the `for` pattern", "E-RT-FOR-PATTERN")
		}
	}
	fs.loops = append(fs.loops, loop)
	fs.push()
	fs.block(e.Body, false)
	fs.pop()
	fs.loops = fs.loops[:len(fs.loops)-1]
	for _, c := range loop.continues {
		fs.patch(c)
	}
	fs.emit(e.Pos, OpRangeNext, j, n, inner, fs.here()+1)
	fs.patch(exitInner)
	fs.emit(e.Pos, OpRangeNext, i, n, outer, fs.here()+1)
	fs.patch(exitOuter)
	for _, b := range loop.breaks {
		fs.patch(b)
	}
	fs.pop()
	fs.emit(e.Pos, OpUnit)
}

// pairNames returns the two sub-patterns of `Pair(a, b)` when each is a name or `_` and Pair is the
// built-in record.
func (fs *funcState) pairNames(p Pattern) (Pattern, Pattern, bool) {
	pc, ok := p.(*PCtor)
	if !ok || pc.Name != "Pair" || len(pc.Args) != 2 || fs.c.prog.Ctors["Pair"] == nil ||
		fs.c.prog.Ctors["Pair"].Type != "Pair" || !isNameOrWild(pc.Args[0]) || !isNameOrWild(pc.Args[1]) {
		return nil, nil, false
	}
	return pc.Args[0], pc.Args[1], true
}

// heapPopLet compiles `let Pair(p, v) = h.pop()`, with names or `_` for p and v and a var h holding a
// Heap, as one HEAP_POP that writes both, so the Pair is never built.
func (fs *funcState) heapPopLet(s *LetStmt) bool {
	a, b, ok := fs.pairNames(s.Pat)
	c, call := s.X.(*Call)
	if !ok || !call || !fs.callsBuiltin(c, "pop", 1) {
		return false
	}
	id, ok := c.Args[0].(*Ident)
	if t := fs.tyAt(c.Args[0]); !ok || t == nil || t.name != "Heap" || t.rigid {
		return false
	}
	l := fs.lookupLocal(id.Name)
	if l == nil || !l.mutable || l.captured || l.enumOf >= 0 {
		return false
	}
	p, v := fs.declareOrSlot(a), fs.declareOrSlot(b)
	fs.emit(c.Pos, OpHeapPop, l.slot, p, v)
	return true
}

// declareOrSlot declares a name pattern's local, or takes an unnamed slot for `_`.
func (fs *funcState) declareOrSlot(p Pattern) int {
	if b, ok := p.(*PBind); ok {
		return fs.declare(b.Pos, b.Name, false)
	}
	return fs.newSlot()
}

func isNameOrWild(p Pattern) bool {
	switch p.(type) {
	case *PBind, *PWild:
		return true
	}
	return false
}

func (fs *funcState) forExpr(e *For) {
	if c, ok := e.Iter.(*Call); ok && len(e.Pats) == 1 && fs.callsBuiltin(c, "pairs", 1) {
		fs.forPairs(e, c.Args[0])
		return
	}
	mark := fs.newSlot()
	fs.emit(e.Pos, OpMark, mark)
	loop := &loopCtx{markSlot: mark}
	fs.push()
	var top, exitJ int
	var counter int
	var step func() // emits a bottom-of-loop step that jumps back to top; nil for iterators
	single, simple := "", len(e.Pats) == 1
	if simple {
		switch p := e.Pats[0].(type) {
		case *PBind:
			single = p.Name
		case *PWild:
		default:
			simple = false
		}
	}
	if r, ok := e.Iter.(*Range); ok && simple {
		checked := fs.typeOf(r.Lo) == tInt && fs.typeOf(r.Hi) == tInt
		fs.expr(r.Lo)
		fs.expr(r.Hi)
		if !checked {
			fs.emit(e.Pos, OpCheckInts, 2)
		}
		if r.Inclusive {
			fs.emit(e.Pos, OpAddSK, 1)
		}
		end := fs.newSlot()
		fs.emit(e.Pos, OpStore, end)
		if single != "" {
			counter = fs.declare(e.Pos, single, false)
		} else {
			counter = fs.newSlot()
		}
		fs.emit(e.Pos, OpStore, counter)
		exitJ = fs.emit(e.Pos, OpForRange, counter, end, 0)
		top = fs.here()
		step = func() { fs.emit(e.Pos, OpRangeNext, counter, end, top, fs.here()+1) }
	} else if t := fs.tyAt(e.Iter); t != nil && t.name == "List" && !t.rigid && len(e.Pats) == 1 {
		fs.expr(e.Iter)
		src, idx := fs.newSlot(), fs.newSlot()
		fs.emit(e.Pos, OpStore, src)
		fs.emit(e.Pos, OpConst, fs.constIdx(Int(0)))
		fs.emit(e.Pos, OpStore, idx)
		x, op := -1, OpListNext
		if a, b, ok := fs.pairNames(e.Pats[0]); ok {
			// `for Pair(a, b) in xs` binds the fields straight from the list: no element slot, no test.
			x, op = fs.declareOrSlot(a), OpListNextPair
			fs.declareOrSlot(b) // x + 1
			simple = true
		} else if single != "" {
			x = fs.declare(e.Pos, single, false)
		} else {
			x = fs.newSlot()
		}
		exitJ = fs.emit(e.Pos, OpJmp, 0) // to the first step
		top = fs.here()
		if !simple {
			fs.patternOrFail(e.Pos, x, e.Pats[0], "element does not match the `for` pattern", "E-RT-FOR-PATTERN")
		}
		step = func() {
			fs.patch(exitJ)
			exitJ = -1
			fs.emit(e.Pos, op, src, x, top, fs.here()+1)
		}
	} else {
		fs.expr(e.Iter)
		it := fs.newSlot()
		fs.emit(e.Pos, OpIterInit, it)
		top = fs.here()
		exitJ = fs.emit(e.Pos, OpIterNext, it, len(e.Pats), 0)
		slots := make([]int, len(e.Pats))
		for i, pat := range e.Pats {
			if b, ok := pat.(*PBind); ok {
				slots[i] = fs.declare(b.Pos, b.Name, false)
			} else {
				slots[i] = fs.newSlot()
			}
		}
		for i := len(slots) - 1; i >= 0; i-- {
			fs.emit(e.Pos, OpStore, slots[i])
		}
		for i, pat := range e.Pats {
			if _, ok := pat.(*PBind); !ok {
				fs.patternOrFail(e.Pos, slots[i], pat, "element does not match the `for` pattern", "E-RT-FOR-PATTERN")
			}
		}
		counter = -1
	}
	fs.loops = append(fs.loops, loop)
	fs.push()
	fs.block(e.Body, false)
	fs.pop()
	fs.loops = fs.loops[:len(fs.loops)-1]
	for _, c := range loop.continues {
		fs.patch(c)
	}
	if step != nil {
		step()
	} else {
		fs.emit(e.Pos, OpJmp, top)
	}
	if exitJ >= 0 {
		fs.patch(exitJ)
	}
	for _, b := range loop.breaks {
		fs.patch(b)
	}
	fs.pop()
	fs.emit(e.Pos, OpUnit)
}

func (fs *funcState) whileExpr(e *While) {
	mark := fs.newSlot()
	fs.emit(e.Pos, OpMark, mark)
	loop := &loopCtx{markSlot: mark}
	top := fs.here()
	exits := fs.jumpIf(e.Cond, false)
	fs.loops = append(fs.loops, loop)
	fs.push()
	fs.block(e.Body, false)
	fs.pop()
	fs.loops = fs.loops[:len(fs.loops)-1]
	for _, c := range loop.continues {
		fs.patch(c)
	}
	fs.emit(e.Pos, OpJmp, top)
	for _, j := range exits {
		fs.patch(j)
	}
	for _, b := range loop.breaks {
		fs.patch(b)
	}
	fs.emit(e.Pos, OpUnit)
}

func (fs *funcState) jumpOut(e Expr) {
	if len(fs.loops) == 0 {
		fs.c.errAt(e.P(), fs.owner, "E-LOOP-OUTSIDE", "", "`break` and `continue` must be inside a loop")
		fs.emit(e.P(), OpUnit)
		return
	}
	loop := fs.loops[len(fs.loops)-1]
	fs.emit(e.P(), OpReset, loop.markSlot)
	j := fs.emit(e.P(), OpJmp, 0)
	if _, ok := e.(*Break); ok {
		loop.breaks = append(loop.breaks, j)
	} else {
		loop.continues = append(loop.continues, j)
	}
	fs.emit(e.P(), OpUnit) // unreachable; keeps the expression's stack shape
}

func (fs *funcState) lambda(e *Lambda) {
	p := &Proto{Name: fs.owner + ".fn@" + e.Pos.String(), NParams: len(e.Params), IsLambda: true}
	idx := len(fs.c.prog.Protos)
	fs.c.prog.Protos = append(fs.c.prog.Protos, p)
	inner := fs.c.newFunc(p, fs, fs.effects, fs.owner)
	for _, prm := range e.Params {
		inner.declare(prm.Pos, prm.Name, false)
		p.ParamCheck = append(p.ParamCheck, fs.c.typeCheckFor(prm.Type, nil))
	}
	p.ReleaseCheck = releaseChecks(p.ParamCheck)
	p.RetCheck = typeCheck{skip: true}
	inner.expr(e.Body)
	inner.epilogue(e.Pos, nil)
	// A closure that only lives for the builtin call it is passed to may borrow what it captures, like a
	// def's parameter: LOAD_ARG (A=slot, B=the lambda's proto, C=capture index) becomes LOAD_B when the
	// lambda only reads that capture (borrow.go).
	for i, cp := range inner.caps {
		if e == fs.callOnly {
			fs.emit(e.Pos, OpLoadArg, cp.idx, idx, i)
		} else {
			fs.emit(e.Pos, OpLoad, cp.idx)
		}
	}
	fs.emit(e.Pos, OpClosure, idx, len(inner.caps))
}

// bfsMany reports whether call e to `bfs` starts from a List or Set of states rather than one state:
// the checker gave its first argument a type other than the states' (see check.go).
func (fs *funcState) bfsMany(e *Call) bool {
	r, a := fs.tyAt(e), fs.tyAt(e.Args[0])
	if r == nil || a == nil || r.name != "Map" || len(r.args) != 2 {
		return false
	}
	return !sameType(a, r.args[0])
}

// shortestMany reports whether call e to `shortest` or `dijkstra` starts from a List or Set of states: the checker
// gave its first argument a type other than the one `next` takes.
func (fs *funcState) shortestMany(e *Call) bool {
	f, a := fs.tyAt(e.Args[1]), fs.tyAt(e.Args[0])
	if f == nil || a == nil || f.name != "Fn" || len(f.args) != 2 {
		return false
	}
	return !sameType(a, f.args[0])
}

// solveMaps reports whether a solve call's rows are Maps: its result is an Option of a Map.
func (fs *funcState) solveMaps(e *Call) bool {
	r := fs.tyAt(e)
	return r != nil && r.name == "Option" && len(r.args) == 1 && r.args[0].prune().name == "Map"
}
