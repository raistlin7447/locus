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
	kinds := func(k Kind, vs ...Value) {
		for _, v := range vs {
			if v.K() != k {
				panic(fmt.Sprintf("locusverify: %s in %s expects %s, got %s", in.Op, fr.proto.Name, k, Show(v)))
			}
		}
	}
	switch op := in.Op; {
	case op >= OpAddI && op <= OpModI, op >= OpJmpFLtI && op <= OpJmpFNeI:
		ints(top(2), top(1))
	case op >= OpAddLL && op <= OpModLL:
		ints(slot(in.A), slot(in.B))
	case op >= OpAddLK && op <= OpModLK, op >= OpAddLKS && op <= OpModLKS:
		ints(slot(in.A))
	case op >= OpAddLLS && op <= OpModLLS:
		ints(slot(in.A), slot(in.B))
	case op == OpIndexLLS:
		kinds(KList, slot(in.A))
		ints(slot(in.B))
	case op == OpCharsNext:
		kinds(KText, slot(in.A))
		ints(slot(in.B), slot(in.B+1))
	case op == OpJmpFEqTLL:
		kinds(KText, slot(in.C), slot(in.D))
	case op >= OpAddSL && op <= OpModSL:
		ints(top(1), slot(in.A))
	case op >= OpAddSK && op <= OpModSK, op >= OpJmpFLtSK && op <= OpJmpFNeSK:
		ints(top(1))
	case op >= OpJmpFLtLL && op <= OpJmpFNeLL:
		ints(slot(in.B), slot(in.C))
	case op >= OpJmpFLtLK && op <= OpJmpFNeLK:
		ints(slot(in.B))
	case op == OpArithF || op == OpCmpF || op == OpJmpFCmpF:
		kinds(KFloat, top(2), top(1))
	case op == OpCmpI || op == OpBitI:
		ints(top(2), top(1))
	case op == OpBitSK || op == OpBitNot:
		ints(top(1))
	case op == OpEqT || op == OpJmpFEqT || op == OpConcatT:
		kinds(KText, top(2), top(1))
	case op == OpIndexL:
		kinds(KList, top(2))
		ints(top(1))
	case op == OpIndexLL:
		kinds(KList, slot(in.A))
		ints(slot(in.B))
	case op == OpIndexSL:
		kinds(KList, top(1))
		ints(slot(in.A))
	case op == OpForRange:
		ints(slot(in.A), slot(in.B))
	case op == OpIncr:
		ints(slot(in.A))
	case op == OpPosArith:
		kinds(KData, top(2), top(1))
	case op == OpGridAt || op == OpGridHas || op == OpGridGetOr:
		n := 1 // values above the position: the default of get_or
		if op != OpGridGetOr {
			n = 0
		}
		if in.A == 1 {
			ints(top(n+2), top(n+1))
		} else {
			kinds(KData, top(n+1))
		}
		if in.B == 0 {
			kinds(KGrid, top(n+2+int(in.A)))
		} else {
			kinds(KGrid, slot(in.B-1))
		}
	}
}
