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
)

var opNames = [...]string{"CONST", "UNIT", "TRUE", "FALSE", "LOAD", "LOAD_B", "LOAD_MOVE", "STORE", "LOAD_CAP",
	"GLOBAL", "FUNC", "BUILTIN", "POP", "ADD", "SUB", "MUL", "DIV", "MOD", "NEG", "CONCAT", "NOT", "EQ", "NE",
	"LT", "LE", "GT", "GE", "JMP", "JMP_F", "JMP_F_KEEP", "JMP_T_KEEP", "CALL", "CALL_FN", "CALL_BUILTIN", "MUT",
	"RET", "LIST", "DATA", "RANGE", "GET_FIELD", "WITH", "INDEX", "TRY", "CLOSURE", "ITER_INIT", "ITER_NEXT",
	"FOR_RANGE", "INCR", "TEST_TAG", "FIELD_AT", "FAIL", "REQUIRE", "ENSURE", "TEST_EQ", "MARK", "RESET",
	"CHECK_RET", "JMP_RELEASE", "RETURN", "JMP_T",
	"JMP_F_EQ", "JMP_F_NE", "JMP_F_LT", "JMP_F_LE", "JMP_F_GT", "JMP_F_GE", "JMP_NOT_TAG", "CHECK_TAG", "FIELD_STORE",
	"SET_INDEX"}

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
	ParamCheck []typeCheck
	RetCheck   typeCheck
	ResultSlot int
	IsLambda   bool
}

func (p *Proto) Disasm(prog *Program) string {
	var sb strings.Builder
	fmt.Fprintf(&sb, "== %s (params %d, locals %d) ==\n", p.Name, p.NParams, p.NLocals)
	for i, in := range p.Code {
		fmt.Fprintf(&sb, "%4d  L%-4d %-12s", i, p.Lines[i], in.Op)
		switch in.Op {
		case OpConst:
			fmt.Fprintf(&sb, " %s", Show(p.Consts[in.A]))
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
