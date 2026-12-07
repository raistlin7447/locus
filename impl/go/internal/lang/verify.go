package lang

import "fmt"

// verifyTyped checks, in a `-tags locusverify` build, that a typed instruction's operands have the
// kinds the checker proved. A failure is a bug in the checker or in codegen, never in the program.
func (vm *VM) verifyTyped(in Instr, fr *frame) {
	slot := func(i int32) Value { return vm.stack[fr.base+int(i)] }
	top := func(n int) Value { return vm.stack[vm.sp-n] }
	ints := func(vs ...Value) {
		for _, v := range vs {
			if !v.IsInt() {
				panic(fmt.Sprintf("locusverify: %s in %s expects Ints, got %s", in.Op, fr.proto.Name, Show(v)))
			}
		}
	}
	switch op := in.Op; {
	case op >= OpAddI && op <= OpModI, op >= OpJmpFLtI && op <= OpJmpFNeI:
		ints(top(2), top(1))
	case op >= OpAddLL && op <= OpModLL:
		ints(slot(in.A), slot(in.B))
	case op >= OpAddLK && op <= OpModLK:
		ints(slot(in.A))
	case op >= OpAddSL && op <= OpModSL:
		ints(top(1), slot(in.A))
	case op >= OpAddSK && op <= OpModSK, op >= OpJmpFLtSK && op <= OpJmpFNeSK:
		ints(top(1))
	case op >= OpJmpFLtLL && op <= OpJmpFNeLL:
		ints(slot(in.B), slot(in.C))
	case op >= OpJmpFLtLK && op <= OpJmpFNeLK:
		ints(slot(in.B))
	case op == OpForRange:
		ints(slot(in.A), slot(in.B))
	case op == OpIncr:
		ints(slot(in.A))
	}
}
