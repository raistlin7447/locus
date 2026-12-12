package lang

import (
	"fmt"
	"strings"
)

type Op uint8

const (
	OpConst       Op = iota // A=const index
	OpUnit                  // push unit
	OpTrue                  // push true
	OpFalse                 // push false
	OpLoad                  // A=slot; push local, marking a collection shared
	OpLoadB                 // A=slot; push local without sharing (borrowed by an op that does not retain it)
	OpLoadMove              // A=slot; push local as the frame's result (the slot dies)
	OpStore                 // A=slot; pop into local
	OpLoadCap               // A=capture index
	OpGlobal                // A=global index (lazily initialized const)
	OpFunc                  // A=proto index; push the function as a value
	OpBuiltin               // A=builtin index; push the builtin as a value
	OpPop                   //
	OpAdd                   //
	OpSub                   //
	OpMul                   //
	OpDiv                   //
	OpMod                   //
	OpNeg                   //
	OpConcat                //
	OpNot                   //
	OpEq                    //
	OpNe                    //
	OpLt                    //
	OpLe                    //
	OpGt                    //
	OpGe                    //
	OpJmp                   // A=target
	OpJmpF                  // A=target; pop, jump if false
	OpJmpFKeep              // A=target; if top is false jump (keep it), else pop
	OpJmpTKeep              // A=target; if top is true jump (keep it), else pop
	OpCall                  // A=argc; callee sits below the arguments
	OpCallFn                // A=proto index, B=argc
	OpCallBuiltin           // A=builtin index, B=argc
	OpMut                   // A=slot, B=path depth, C=builtin index, D=argc; mutate a var in place
	OpRet                   // return top of stack
	OpList                  // A=count
	OpData                  // A=ctor id, B=field count
	OpRange                 // A=1 if inclusive
	OpGetField              // A=const index of field name
	OpWith                  // A=name-list index, B=count
	OpIndex                 //
	OpTry                   // A=epilogue target
	OpClosure               // A=proto index, B=capture count
	OpIterInit              // A=slot; pop iterable into an iterator in slot
	OpIterNext              // A=slot, B=var count, C=exit target
	OpForRange              // A=counter slot, B=end slot, C=exit target
	OpIncr                  // A=slot
	OpTestTag               // A=ctor id; pop value, push whether it was built by that constructor
	OpFieldAt               // A=field index; pop data value, push its field
	OpFail                  // A=const index of message, B=const index of code
	OpRequire               // A=clause index; pop bool
	OpEnsure                // A=clause index; pop bool
	OpTestEq                // pop r, l; push l == r and record both on failure
	OpMark                  // A=slot; save the stack height (for break/continue)
	OpReset                 // A=slot; restore the stack height
	OpCheckRet              //
	OpJmpRelease            // A=target; jump in --release mode (skips contract clauses)
	OpReturn                // A=epilogue target; leave the function with the top of stack
	OpJmpT                  // A=target; pop Bool, jump if true
	OpJmpFEq                // A=target; pop r, l; jump unless l == r
	OpJmpFNe                // A=target; pop r, l; jump unless l != r
	OpJmpFLt                // A=target; pop r, l; jump unless l < r
	OpJmpFLe                // A=target; pop r, l; jump unless l <= r
	OpJmpFGt                // A=target; pop r, l; jump unless l > r
	OpJmpFGe                // A=target; pop r, l; jump unless l >= r
	OpJmpNotTag             // A=target, B=slot, C=ctor id; jump unless the slot's value was built by that ctor
	OpCheckTag              // A=slot, B=ctor id, C=const index of message, D=const index of code; fail unless it was
	OpFieldStore            // A=src slot, B=field index, C=dest slot
	OpSetIndex              // A=slot; pop v, i; set slot[i] = v in place

	// Typed instructions: the compiler proved the operands are Ints (see types.go), so they skip the
	// kind checks. Overflow and division by zero are still checked. An immediate is an Int literal
	// that fits in an int32 operand.
	OpAddI      // pop r, l (both Int); push l op r
	OpSubI      // pop r, l (both Int); push l op r
	OpMulI      // pop r, l (both Int); push l op r
	OpDivI      // pop r, l (both Int); push l op r
	OpModI      // pop r, l (both Int); push l op r
	OpAddLL     // A, B=Int slots; push A op B
	OpSubLL     // A, B=Int slots; push A op B
	OpMulLL     // A, B=Int slots; push A op B
	OpDivLL     // A, B=Int slots; push A op B
	OpModLL     // A, B=Int slots; push A op B
	OpAddLK     // A=Int slot, B=immediate; push A op B
	OpSubLK     // A=Int slot, B=immediate; push A op B
	OpMulLK     // A=Int slot, B=immediate; push A op B
	OpDivLK     // A=Int slot, B=immediate; push A op B
	OpModLK     // A=Int slot, B=immediate; push A op B
	OpAddSL     // A=Int slot; replace the Int on top with top op A
	OpSubSL     // A=Int slot; replace the Int on top with top op A
	OpMulSL     // A=Int slot; replace the Int on top with top op A
	OpDivSL     // A=Int slot; replace the Int on top with top op A
	OpModSL     // A=Int slot; replace the Int on top with top op A
	OpAddSK     // A=immediate; replace the Int on top with top op A
	OpSubSK     // A=immediate; replace the Int on top with top op A
	OpMulSK     // A=immediate; replace the Int on top with top op A
	OpDivSK     // A=immediate; replace the Int on top with top op A
	OpModSK     // A=immediate; replace the Int on top with top op A
	OpJmpFLtI   // A=target; pop r, l (both Int); jump unless l op r
	OpJmpFLeI   // A=target; pop r, l (both Int); jump unless l op r
	OpJmpFGtI   // A=target; pop r, l (both Int); jump unless l op r
	OpJmpFGeI   // A=target; pop r, l (both Int); jump unless l op r
	OpJmpFEqI   // A=target; pop r, l (both Int); jump unless l op r
	OpJmpFNeI   // A=target; pop r, l (both Int); jump unless l op r
	OpJmpFLtLL  // A=target, B, C=Int slots; jump unless B op C
	OpJmpFLeLL  // A=target, B, C=Int slots; jump unless B op C
	OpJmpFGtLL  // A=target, B, C=Int slots; jump unless B op C
	OpJmpFGeLL  // A=target, B, C=Int slots; jump unless B op C
	OpJmpFEqLL  // A=target, B, C=Int slots; jump unless B op C
	OpJmpFNeLL  // A=target, B, C=Int slots; jump unless B op C
	OpJmpFLtLK  // A=target, B=Int slot, C=immediate; jump unless B op C
	OpJmpFLeLK  // A=target, B=Int slot, C=immediate; jump unless B op C
	OpJmpFGtLK  // A=target, B=Int slot, C=immediate; jump unless B op C
	OpJmpFGeLK  // A=target, B=Int slot, C=immediate; jump unless B op C
	OpJmpFEqLK  // A=target, B=Int slot, C=immediate; jump unless B op C
	OpJmpFNeLK  // A=target, B=Int slot, C=immediate; jump unless B op C
	OpJmpFLtSK  // A=target, C=immediate; pop an Int l; jump unless l op C
	OpJmpFLeSK  // A=target, C=immediate; pop an Int l; jump unless l op C
	OpJmpFGtSK  // A=target, C=immediate; pop an Int l; jump unless l op C
	OpJmpFGeSK  // A=target, C=immediate; pop an Int l; jump unless l op C
	OpJmpFEqSK  // A=target, C=immediate; pop an Int l; jump unless l op C
	OpJmpFNeSK  // A=target, C=immediate; pop an Int l; jump unless l op C
	OpCheckInts // A=count; fail unless the top A values are Ints (range bounds)

	// More typed instructions. A comparison operand is 0 <, 1 <=, 2 >, 3 >=, 4 ==, 5 !=; an arithmetic
	// one is 0 +, 1 -, 2 *, 3 /, 4 %.
	OpArithF    // A=operator; pop r, l (both Float); push l op r
	OpCmpI      // A=comparison; pop r, l (both Int); push whether l op r
	OpCmpF      // A=comparison; pop r, l (both Float); push whether l op r
	OpJmpFCmpF  // A=target, B=comparison; pop r, l (both Float); jump unless l op r
	OpEqT       // A=0 for ==, 1 for !=; pop r, l (both Text); push whether l op r
	OpJmpFEqT   // A=target, B=0 for ==, 1 for !=; pop r, l (both Text); jump unless l op r
	OpConcatT   // pop r, l (both Text); push l ++ r
	OpIndexL    // pop i (Int), xs (List); push xs[i]
	OpIndexLL   // A=List slot, B=Int slot; push A[B]
	OpIndexSL   // A=Int slot; replace the List on top with its element A
	OpTextPat   // A=target, B=Text slot, C=TextPats index; bind the pattern's names or jump
	OpAppend    // A=slot holding a List only this frame has seen; pop v and append it in place
	OpListCap   // A=Int slot; push an empty List with room for that many elements
	OpRetCheck  // apply the result check (CHECK_RET) to the top of stack, then RET; for defs without ensures
	OpSwitchTag // A=slot, B=Switches index; jump to the arm for the slot's constructor
	OpListNext  // A=List slot (A+1 = index), B=element slot, C=target, D=exit; next element to B and go to C, or go to D
	OpRangeNext // A=counter slot, B=end slot, C=target, D=exit; counter++, then go to C while below end, else to D
	OpFieldLL   // A=slot holding a record, B=field index; push that field

	// Fused instructions, made from common sequences by fuse.go after codegen. Each does the work of
	// the sequence it replaces without the stack traffic in between.
	OpAddLLS       // A, B=Int slots, C=dest slot; C = A op B (ADD_LL; STORE)
	OpSubLLS       // A, B=Int slots, C=dest slot; C = A op B
	OpMulLLS       // A, B=Int slots, C=dest slot; C = A op B
	OpDivLLS       // A, B=Int slots, C=dest slot; C = A op B
	OpModLLS       // A, B=Int slots, C=dest slot; C = A op B
	OpAddLKS       // A=Int slot, B=immediate, C=dest slot; C = A op B (ADD_LK; STORE)
	OpSubLKS       // A=Int slot, B=immediate, C=dest slot; C = A op B
	OpMulLKS       // A=Int slot, B=immediate, C=dest slot; C = A op B
	OpDivLKS       // A=Int slot, B=immediate, C=dest slot; C = A op B
	OpModLKS       // A=Int slot, B=immediate, C=dest slot; C = A op B
	OpIndexLLS     // A=List slot, B=Int slot, C=dest slot; C = A[B] (INDEX_LL; STORE)
	OpMove         // A=src slot, B=dest slot; B = A, sharing it (LOAD; STORE)
	OpConstS       // A=const index, B=dest slot (CONST; STORE)
	OpFieldStore2  // A=src slot, B, C=dest slots; B = A's field 0, C = A's field 1 (two FIELD_STOREs)
	OpJmpFEqTLL    // A=target, B=0 for ==, 1 for !=, C, D=Text slots; jump unless C op D (LOAD; LOAD; JMP_F_EQ_T)
	OpSomeL        // A=slot; push Some(A) (LOAD; DATA Some 1)
	OpSetIndexL    // A=slot, B=index slot; pop v; set A[B] = v in place (emitted by assign, not fused)
	OpCharsNext    // A=Text slot, B=byte offset slot (B+1 counts characters), C=target, D=character slot
	OpListNextPair // A=List slot (A+1 = index slot), B, B+1=slots for the next Pair's fields, C=target, D=exit

	// Grid and Pos instructions, for operands the checker proved to be a Grid and Pos values.
	OpPosArith // A=0 for +, 1 for -; pop r, l (both Pos); push l op r
	// With A=1 the Pos p is instead two Ints r, c (pushed in that order): `g[Pos(r, c)]` builds no Pos.
	// With B > 0 the grid g is not on the stack but in slot B-1.
	OpGridAt    // pop p (Pos), g (Grid); push g[p], aborting outside the grid
	OpGridGetOr // pop d, p (Pos), g (Grid); push g[p], or d outside the grid
	OpGridHas   // pop p (Pos), g (Grid); push whether p is inside the grid

	OpToIntL // A=slot; push to_int(A), parsing a Text of digits in place (LOAD; CALL_BUILTIN to_int 1)

	// Bit operators on Ints the checker proved; an operator operand is 0 &, 1 |, 2 ^, 3 <<, 4 >>.
	OpBitI   // A=operator; pop r, l (both Int); push l op r
	OpBitSK  // A=operator, B=immediate; replace the Int on top with top op B
	OpBitNot // replace the Int on top with ~top

	OpHeapPop // A=Heap var slot, B, C=dest slots; pop A's least entry: B = its priority, C = its value

	// OpLoadArg loads a local as argument C of a call to the def whose proto is B, or as capture C of a
	// closure of lambda B that only lives for one builtin call. Codegen emits it; borrow.go then turns it
	// into LOAD_B when that parameter or capture is only read, else into LOAD. The VM never sees it.
	OpLoadArg // A=slot, B=callee proto index, C=parameter or capture index
)

var opNames = [...]string{"CONST", "UNIT", "TRUE", "FALSE", "LOAD", "LOAD_B", "LOAD_MOVE", "STORE", "LOAD_CAP",
	"GLOBAL", "FUNC", "BUILTIN", "POP", "ADD", "SUB", "MUL", "DIV", "MOD", "NEG", "CONCAT", "NOT", "EQ", "NE",
	"LT", "LE", "GT", "GE", "JMP", "JMP_F", "JMP_F_KEEP", "JMP_T_KEEP", "CALL", "CALL_FN", "CALL_BUILTIN", "MUT",
	"RET", "LIST", "DATA", "RANGE", "GET_FIELD", "WITH", "INDEX", "TRY", "CLOSURE", "ITER_INIT", "ITER_NEXT",
	"FOR_RANGE", "INCR", "TEST_TAG", "FIELD_AT", "FAIL", "REQUIRE", "ENSURE", "TEST_EQ", "MARK", "RESET",
	"CHECK_RET", "JMP_RELEASE", "RETURN", "JMP_T",
	"JMP_F_EQ", "JMP_F_NE", "JMP_F_LT", "JMP_F_LE", "JMP_F_GT", "JMP_F_GE", "JMP_NOT_TAG", "CHECK_TAG", "FIELD_STORE",
	"SET_INDEX",
	"ADD_I", "SUB_I", "MUL_I", "DIV_I", "MOD_I", "ADD_LL", "SUB_LL", "MUL_LL", "DIV_LL", "MOD_LL", "ADD_LK", "SUB_LK", "MUL_LK", "DIV_LK", "MOD_LK", "ADD_SL", "SUB_SL", "MUL_SL", "DIV_SL", "MOD_SL", "ADD_SK", "SUB_SK", "MUL_SK", "DIV_SK", "MOD_SK", "JMP_F_LT_I", "JMP_F_LE_I", "JMP_F_GT_I", "JMP_F_GE_I", "JMP_F_EQ_I", "JMP_F_NE_I", "JMP_F_LT_LL", "JMP_F_LE_LL", "JMP_F_GT_LL", "JMP_F_GE_LL", "JMP_F_EQ_LL", "JMP_F_NE_LL", "JMP_F_LT_LK", "JMP_F_LE_LK", "JMP_F_GT_LK", "JMP_F_GE_LK", "JMP_F_EQ_LK", "JMP_F_NE_LK", "JMP_F_LT_SK", "JMP_F_LE_SK", "JMP_F_GT_SK", "JMP_F_GE_SK", "JMP_F_EQ_SK", "JMP_F_NE_SK", "CHECK_INTS",
	"ARITH_F", "CMP_I", "CMP_F", "JMP_F_CMP_F", "EQ_T", "JMP_F_EQ_T", "CONCAT_T", "INDEX_L", "INDEX_LL", "INDEX_SL", "TEXT_PAT", "APPEND", "LIST_CAP", "RET_CHECK", "SWITCH_TAG", "LIST_NEXT", "RANGE_NEXT", "FIELD_LL",
	"ADD_LLS", "SUB_LLS", "MUL_LLS", "DIV_LLS", "MOD_LLS", "ADD_LKS", "SUB_LKS", "MUL_LKS", "DIV_LKS", "MOD_LKS",
	"INDEX_LLS", "MOVE", "CONST_S", "FIELD_STORE2", "JMP_F_EQ_T_LL", "SOME_L", "SET_INDEX_L", "CHARS_NEXT",
	"LIST_NEXT_PAIR", "POS_ARITH", "GRID_AT", "GRID_GET_OR", "GRID_HAS",
	"TO_INT_L", "BIT_I", "BIT_SK", "BIT_NOT", "HEAP_POP", "LOAD_ARG"}

func (o Op) String() string { return opNames[o] }

type Instr struct {
	Op         Op
	A, B, C, D int32
}

// typeCheck is the runtime check v0 applies to annotated parameters and results.
type typeCheck struct {
	kind     Kind
	typeName string // for KData: the declared type name
	skip     bool
	scalar   bool // Int, Float, Bool or Text: the compiler relies on it, so --release checks it too
}

// textPat is a compiled text pattern: lits[0] ++ name1 ++ lits[1] ++ ... ++ name_k ++ lits[k], where
// slots[i] receives name i+1 (-1 for `_`). lits[0] and lits[k] may be empty; the others are not.
type textPat struct {
	lits  []string
	slots []int32
}

// match binds each name of tp in the Text t to its slot of frame and reports whether t fits; it binds
// nothing when t does not fit. A name ends at the first occurrence of the literal after it; the last
// literal must end t.
func (tp *textPat) match(vm *VM, t Value, frame []Value) bool {
	s := t.S()
	k := len(tp.slots)
	if k == 0 {
		return s == tp.lits[0]
	}
	first, last := tp.lits[0], tp.lits[k]
	if len(s) < len(first)+len(last) || !litAt(s, 0, first) || !litAt(s, len(s)-len(last), last) {
		return false
	}
	ascii := t.N == int64(len(s)) // then every capture is ASCII too, and its length is its byte count
	end := len(s) - len(last)
	pos := len(first)
	if k > 1 {
		// Where the captures before the last end, found before anything is bound.
		var buf [8]int32
		ends := buf[:0]
		p := pos
		for i := 1; i < k; i++ {
			j := strings.Index(s[p:end], tp.lits[i])
			if j < 0 {
				return false
			}
			ends = append(ends, int32(p+j))
			p += j + len(tp.lits[i])
		}
		for i, e := range ends {
			if tp.slots[i] >= 0 {
				frame[tp.slots[i]] = vm.subText(s[pos:e], ascii)
			}
			pos = int(e) + len(tp.lits[i+1])
		}
	}
	if sl := tp.slots[k-1]; sl >= 0 {
		frame[sl] = vm.subText(s[pos:end], ascii)
	}
	return true
}

// litAt reports whether s has lit at byte i, which leaves room for it: a loop, since pattern literals are
// short and memequal's call costs more than comparing a few bytes.
func litAt(s string, i int, lit string) bool {
	for j := 0; j < len(lit); j++ {
		if s[i+j] != lit[j] {
			return false
		}
	}
	return true
}

// tagSwitch maps a constructor ID (minus lo) to the code index of its match arm; -1 means def.
type tagSwitch struct {
	lo  int
	pcs []int32
	def int32
}

type Proto struct {
	Name       string
	Def        *Def
	NParams    int
	NLocals    int
	Code       []Instr
	Lines      []int32
	Consts     []Value
	NameLists  [][]string
	TextPats   []textPat
	Switches   []tagSwitch
	ParamCheck []typeCheck
	// ReleaseCheck is ParamCheck with only the scalar checks, for --release; nil when there are none.
	ReleaseCheck []typeCheck
	RetCheck     typeCheck
	ResultSlot   int
	IsLambda     bool
	// ListVars are the slots of `var`s holding Lists. A List still in one when the frame returns, and
	// never shared, is unreachable, so the VM keeps it for `repeat` to reuse (see VM.recycle).
	ListVars []int32
	// Borrowed marks the parameters (of a def) or captures (of a lambda) that are only read, which
	// callers pass without sharing (see borrow.go).
	Borrowed []bool
	// CapSlots are the slots a lambda's captures are copied into on entry; CapNames their names.
	CapSlots []int32
	CapNames []string
	// ProvRet marks a def that returns an Option or Result. ProvPass holds the pcs of the calls whose
	// result such a def returns as its own; ProvSites maps the pc of a failure (unwrap, `let Some(..)`,
	// fail in a None arm) to the pc of the call whose result it reads (provenance.go).
	ProvRet   bool
	ProvPass  map[int32]bool
	ProvSites map[int32]int32
}

func (p *Proto) Disasm(prog *Program) string {
	var sb strings.Builder
	fmt.Fprintf(&sb, "== %s (params %d, locals %d) ==\n", p.Name, p.NParams, p.NLocals)
	for i, in := range p.Code {
		fmt.Fprintf(&sb, "%4d  L%-4d %-12s", i, p.Lines[i], in.Op)
		switch in.Op {
		case OpConst:
			fmt.Fprintf(&sb, " %s", Show(p.Consts[in.A]))
		case OpConstS:
			fmt.Fprintf(&sb, " %s -> %d", Show(p.Consts[in.A]), in.B)
		case OpListNext, OpJmpFEqTLL, OpCharsNext, OpListNextPair, OpRangeNext:
			fmt.Fprintf(&sb, " %d %d %d %d", in.A, in.B, in.C, in.D)
		case OpCallFn, OpFunc, OpClosure:
			fmt.Fprintf(&sb, " %s %d", prog.Protos[in.A].Name, in.B)
		case OpCallBuiltin, OpBuiltin:
			fmt.Fprintf(&sb, " %s %d", builtinList[in.A].Name, in.B)
		case OpMut:
			fmt.Fprintf(&sb, " slot=%d depth=%d %s argc=%d", in.A, in.B, builtinList[in.C].Name, in.D)
		case OpData, OpTestTag:
			fmt.Fprintf(&sb, " %s %d", prog.CtorList[in.A].Name, in.B)
		case OpJmpNotTag:
			fmt.Fprintf(&sb, " %d slot=%d %s", in.A, in.B, prog.CtorList[in.C].Name)
		case OpCheckTag:
			fmt.Fprintf(&sb, " slot=%d %s", in.A, prog.CtorList[in.B].Name)
		case OpGetField:
			fmt.Fprintf(&sb, " .%s", p.Consts[in.A].S())
		default:
			fmt.Fprintf(&sb, " %d %d %d", in.A, in.B, in.C)
		}
		sb.WriteString("\n")
	}
	return sb.String()
}
