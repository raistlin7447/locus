package lang

import (
	"fmt"
	"unsafe"
)

// Read-only parameters. Passing a local to a def used to share it, so the caller's next mutation
// through its var copied the whole collection, even after the callee had returned (day 7: a growing
// map passed to a helper on every step was copied on every write). A parameter whose callee never lets
// the argument escape unshared and never mutates it in place is borrowed instead: callers load the
// argument without sharing it (LOAD_B), and the callee's own reads still share whatever escapes.
//
// The analysis runs on the final bytecode of every def. A parameter is borrowed unless an instruction
// of its def lets its slot's value escape without `share` (LOAD_MOVE, the frame's result), mutates it
// in place, passes it on to a parameter that is not borrowed, or is one this file does not know. A
// sharing read (LOAD, MOVE, a field or element read) is fine: `share` marks the caller's object
// itself, so its next mutation still copies. It is a fixed point because a def that passes a parameter
// on to another def (or to itself) borrows it only if that def does: every parameter starts borrowed,
// and the loop clears the ones that cannot be until nothing changes.
//
// A lambda's captures are borrowed the same way, when its closure only lives for one builtin call
// (`dirs.all(fn(d) => ...)`, see callsOnly in compiler.go): each capture is a slot of the lambda's
// frame, filled from the closure on entry, and the closure is built from the caller's slots with
// LOAD_ARG. A closure that can outlive the call (stored, returned, passed to a def) is built with LOAD
// as before, so its captures are shared and its borrowed slots hold frozen values.

// borrowClass says how an instruction uses its slot operands.
type borrowClass uint8

const (
	slotsUnknown borrowClass = iota // treat every operand as a slot that may escape
	slotsNone                       // names no slot
	slotsSafe                       // reads slots only in place or through share; writes replace them
	slotsEscapeA                    // lets the value in slot A escape unshared, or mutates it in place
)

var borrowClasses = func() [len(opNames)]borrowClass {
	var t [len(opNames)]borrowClass
	set := func(c borrowClass, ops ...Op) {
		for _, op := range ops {
			t[op] = c
		}
	}
	set(slotsNone, OpConst, OpUnit, OpTrue, OpFalse, OpLoadCap, OpGlobal, OpFunc, OpBuiltin, OpPop,
		OpAdd, OpSub, OpMul, OpDiv, OpMod, OpNeg, OpConcat, OpNot, OpEq, OpNe, OpLt, OpLe, OpGt, OpGe,
		OpJmp, OpJmpF, OpJmpFKeep, OpJmpTKeep, OpCall, OpCallFn, OpCallBuiltin, OpRet, OpList, OpData,
		OpRange, OpGetField, OpWith, OpIndex, OpTry, OpClosure, OpTestTag, OpFieldAt, OpFail, OpRequire,
		OpEnsure, OpTestEq, OpCheckRet, OpJmpRelease, OpReturn, OpJmpT, OpJmpFEq, OpJmpFNe, OpJmpFLt,
		OpJmpFLe, OpJmpFGt, OpJmpFGe, OpCheckInts, OpArithF, OpCmpI, OpCmpF, OpJmpFCmpF, OpEqT, OpJmpFEqT,
		OpConcatT, OpIndexL, OpRetCheck, OpPosArith, OpBitI, OpBitSK, OpBitNot)
	for op := OpAddI; op <= OpModI; op++ {
		t[op] = slotsNone
	}
	for op := OpAddSK; op <= OpModSK; op++ {
		t[op] = slotsNone
	}
	for op := OpJmpFLtI; op <= OpJmpFNeI; op++ {
		t[op] = slotsNone
	}
	for op := OpJmpFLtSK; op <= OpJmpFNeSK; op++ {
		t[op] = slotsNone
	}
	set(slotsSafe, OpLoad, OpLoadB, OpStore, OpIterInit, OpIterNext, OpForRange, OpIncr, OpMark, OpReset,
		OpJmpNotTag, OpCheckTag, OpFieldStore, OpIndexLL, OpIndexSL, OpTextPat, OpListCap, OpSwitchTag,
		OpListNext, OpRangeNext, OpFieldLL, OpIndexLLS, OpMove, OpConstS, OpFieldStore2, OpJmpFEqTLL, OpSomeL,
		OpCharsNext, OpListNextPair, OpGridAt, OpGridGetOr, OpGridHas, OpToIntL)
	for _, r := range [][2]Op{{OpAddLL, OpModSL}, {OpJmpFLtLL, OpJmpFNeLK}, {OpAddLLS, OpModLKS}} {
		for op := r[0]; op <= r[1]; op++ {
			t[op] = slotsSafe
		}
	}
	set(slotsEscapeA, OpLoadMove, OpMut, OpSetIndex, OpSetIndexL, OpAppend, OpHeapPop)
	return t
}()

// borrowParams decides every def's Borrowed parameters and every lambda's Borrowed captures, and
// rewrites each LOAD_ARG to LOAD_B or LOAD.
func borrowParams(prog *Program) {
	var defs []*Proto
	for _, p := range prog.Protos {
		n := 0
		if p.IsLambda {
			n = len(p.CapSlots)
		} else if p.Def != nil {
			n = p.NParams
		}
		if n > 0 {
			p.Borrowed = make([]bool, n)
			for i := range p.Borrowed {
				p.Borrowed[i] = true
			}
			defs = append(defs, p)
		}
	}
	for changed := true; changed; {
		changed = false
		for _, p := range defs {
			for _, in := range p.Code {
				for _, s := range escapingSlots(prog, in) {
					if k := borrowIndex(p, s); k >= 0 && p.Borrowed[k] {
						p.Borrowed[k] = false
						changed = true
					}
				}
			}
		}
	}
	for _, p := range prog.Protos {
		for i := range p.Code {
			if in := &p.Code[i]; in.Op == OpLoadArg {
				in.Op = OpLoad
				if argBorrowed(prog, *in) {
					in.Op = OpLoadB
				}
				in.B, in.C = 0, 0
			}
		}
	}
}

// borrowIndex is the parameter (def) or capture (lambda) that slot s holds, or -1.
func borrowIndex(p *Proto, s int32) int {
	if p.IsLambda {
		for k, c := range p.CapSlots {
			if c == s {
				return k
			}
		}
		return -1
	}
	if s >= 0 && int(s) < p.NParams {
		return int(s)
	}
	return -1
}

// argBorrowed reports whether a LOAD_ARG passes its local to a borrowed parameter or capture.
func argBorrowed(prog *Program, in Instr) bool {
	b := prog.Protos[in.B].Borrowed
	return int(in.C) < len(b) && b[in.C]
}

// escapingSlots lists the slots whose value in may let escape unshared or change in place.
func escapingSlots(prog *Program, in Instr) []int32 {
	if in.Op == OpLoadArg {
		if argBorrowed(prog, in) || prog.Protos[in.B].IsLambda { // a closure's LOAD shares what it captures
			return nil
		}
		return []int32{in.A}
	}
	if int(in.Op) >= len(borrowClasses) {
		return []int32{in.A, in.B, in.C, in.D}
	}
	switch borrowClasses[in.Op] {
	case slotsNone, slotsSafe:
		return nil
	case slotsEscapeA:
		return []int32{in.A}
	}
	return []int32{in.A, in.B, in.C, in.D}
}

// verifyBorrowed checks, in a `-tags locusverify` build, what borrowing relies on: a def or lambda
// returning r leaves no borrowed argument or capture reachable from r unless it was shared on the way.
// A failure is a bug in borrowParams, never in the program.
func (vm *VM) verifyBorrowed(fr *frame, r Value) {
	p := fr.proto
	for i, b := range p.Borrowed {
		slot, name := i, ""
		if p.IsLambda {
			slot, name = int(p.CapSlots[i]), "capture "+p.CapNames[i]
		} else {
			name = "parameter " + p.Def.Params[i].Name
		}
		v := vm.stack[fr.base+slot]
		if !b || v.p == nil || v.K() < KList || v.K() > KGrid || isFrozen(v) {
			continue
		}
		budget := 100000
		if reaches(r, v.p, &budget) {
			panic(fmt.Sprintf("locusverify: %s returned its borrowed %s unshared", p.Name, name))
		}
	}
}

// reaches reports whether x is, or holds, the object at p, visiting at most *budget values.
func reaches(x Value, p unsafe.Pointer, budget *int) bool {
	if x.p == nil || *budget <= 0 {
		return false
	}
	*budget--
	if x.p == p {
		return true
	}
	any := func(xs []Value) bool {
		for _, y := range xs {
			if reaches(y, p, budget) {
				return true
			}
		}
		return false
	}
	switch x.K() {
	case KList:
		return any(x.L().items)
	case KMap:
		return any(x.M().keys) || any(x.M().vals)
	case KSet:
		return any(x.St().items)
	case KHeap:
		for _, e := range x.H().items {
			if reaches(e.p, p, budget) || reaches(e.v, p, budget) {
				return true
			}
		}
		return false
	case KGrid:
		return any(x.G().cells)
	case KData:
		for j := 0; j < x.nfields(); j++ {
			if reaches(x.field(j), p, budget) {
				return true
			}
		}
	case KFunc:
		if !x.isBuiltin() {
			return any(x.clo().caps)
		}
	}
	return false
}
