package lang

// fuse rewrites common instruction sequences into one fused instruction each (see the fused ops in
// bytecode.go), and drops the `MARK` of a loop that has no `break` or `continue` to `RESET` it. Every
// dispatch costs a few nanoseconds whatever the instruction does, so a hot loop body of 13
// instructions that becomes 8 runs about a third faster. A sequence is fused only when no jump lands
// inside it. Runs after threadJumps; jump targets are renumbered when instructions go.
func fuse(p *Proto) {
	code := p.Code
	if len(code) == 0 {
		return
	}
	// A jump to a loop step is that step: it jumps back to the top or on to the exit itself.
	for i, in := range code {
		if in.Op == OpJmp && int(in.A) < len(code) {
			if t := code[in.A]; t.Op == OpListNext || t.Op == OpListNextPair || t.Op == OpRangeNext {
				code[i] = t
			}
		}
	}
	isTarget := make([]bool, len(code)+1)
	for i := range code {
		for _, t := range targetsOf(&code[i]) {
			if int(*t) <= len(code) && *t >= 0 {
				isTarget[*t] = true
			}
		}
	}
	for _, sw := range p.Switches {
		for _, pc := range sw.pcs {
			if pc >= 0 {
				isTarget[pc] = true
			}
		}
		isTarget[sw.def] = true
	}
	reset := map[int32]bool{}
	for _, in := range code {
		if in.Op == OpReset {
			reset[in.A] = true
		}
	}
	dead := make([]bool, len(code))
	// free reports whether instructions i+1 .. i+n-1 exist and no jump lands on them.
	free := func(i, n int) bool {
		if i+n > len(code) {
			return false
		}
		for k := i + 1; k < i+n; k++ {
			if isTarget[k] {
				return false
			}
		}
		return true
	}
	for i := 0; i < len(code); i++ {
		in := code[i]
		if in.Op == OpMark && !reset[in.A] {
			dead[i] = true
			continue
		}
		// Three-instruction sequences.
		if free(i, 3) {
			b, c := code[i+1], code[i+2]
			if in.Op == OpLoad && b.Op == OpLoad && c.Op == OpJmpFEqT {
				code[i] = Instr{Op: OpJmpFEqTLL, A: c.A, B: c.B, C: in.A, D: b.A}
				dead[i+1], dead[i+2] = true, true
				i += 2
				continue
			}
		}
		if !free(i, 2) {
			continue
		}
		b := code[i+1]
		var out Instr
		switch {
		case b.Op == OpStore && in.Op >= OpAddLL && in.Op <= OpModLL:
			out = Instr{Op: in.Op - OpAddLL + OpAddLLS, A: in.A, B: in.B, C: b.A}
		case b.Op == OpStore && in.Op >= OpAddLK && in.Op <= OpModLK:
			out = Instr{Op: in.Op - OpAddLK + OpAddLKS, A: in.A, B: in.B, C: b.A}
		case b.Op == OpStore && in.Op == OpIndexLL:
			out = Instr{Op: OpIndexLLS, A: in.A, B: in.B, C: b.A}
		case b.Op == OpStore && in.Op == OpLoad:
			out = Instr{Op: OpMove, A: in.A, B: b.A}
		case b.Op == OpStore && in.Op == OpConst:
			out = Instr{Op: OpConstS, A: in.A, B: b.A}
		case in.Op == OpFieldStore && b.Op == OpFieldStore && in.A == b.A && in.B == 0 && b.B == 1 &&
			in.C != in.A:
			out = Instr{Op: OpFieldStore2, A: in.A, B: in.C, C: b.C}
		case in.Op == OpLoad && b.Op == OpData && b.A == someID:
			out = Instr{Op: OpSomeL, A: in.A}
		case (in.Op == OpLoad || in.Op == OpLoadB) && b.Op == OpCallBuiltin && int(b.A) == builtinIndex["to_int"] &&
			b.B == 1:
			out = Instr{Op: OpToIntL, A: in.A}
		default:
			continue
		}
		code[i] = out
		dead[i+1] = true
		i++
	}
	compact(p, dead)
}

// targetsOf lists the operands of in that hold a code index in its own proto.
func targetsOf(in *Instr) []*int32 {
	switch {
	case jumpsViaA[in.Op]:
		return []*int32{&in.A}
	case in.Op == OpListNext || in.Op == OpRangeNext || in.Op == OpListNextPair:
		return []*int32{&in.C, &in.D}
	case in.Op == OpIterNext || in.Op == OpForRange || in.Op == OpCharsNext:
		return []*int32{&in.C}
	}
	return nil
}

// compact removes the dead instructions of p and renumbers every jump target.
func compact(p *Proto, dead []bool) {
	newIdx := make([]int32, len(p.Code)+1)
	n := int32(0)
	for i := range p.Code {
		newIdx[i] = n
		if !dead[i] {
			n++
		}
	}
	newIdx[len(p.Code)] = n
	if int(n) == len(p.Code) {
		return
	}
	code, lines := p.Code[:0], p.Lines[:0]
	for i, in := range p.Code {
		if dead[i] {
			continue
		}
		code = append(code, in)
		lines = append(lines, p.Lines[i])
	}
	for i := range code {
		for _, t := range targetsOf(&code[i]) {
			if *t >= 0 && int(*t) < len(newIdx) {
				*t = newIdx[*t]
			}
		}
	}
	for s := range p.Switches {
		sw := &p.Switches[s]
		for k, pc := range sw.pcs {
			if pc >= 0 {
				sw.pcs[k] = newIdx[pc]
			}
		}
		sw.def = newIdx[sw.def]
	}
	p.Code, p.Lines = code, lines
	if len(p.ProvPass) > 0 {
		pass := map[int32]bool{}
		for pc := range p.ProvPass {
			pass[newIdx[pc]] = true
		}
		p.ProvPass = pass
	}
	if len(p.ProvSites) > 0 {
		sites := map[int32]int32{}
		for pc, at := range p.ProvSites {
			sites[newIdx[pc]] = newIdx[at]
		}
		p.ProvSites = sites
	}
}
