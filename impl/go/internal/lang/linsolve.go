package lang

import (
	"math"
	"math/big"
	"slices"
)

// solve(a, b): exact linear equations by fraction-free Gauss-Jordan elimination (DESIGN.md, "solve").
// Every equation is kept as Ints: its terms over a common denominator, divided by their gcd, so a row
// of the reduced form holds minors of the input and grows no larger than the answer needs. Each step is
// computed exactly (int64, falling back to math/big when a product overflows) and aborts only when the
// reduced row does not fit, the boundary linsolve.rs has with i128. Rows are sparse: (column, value)
// pairs sorted by column, with no zeros. The elimination order is the spec's, step for step the same
// as linsolve.rs.

type ient struct {
	c int
	v int64
}

type irow struct {
	ents []ient
	rhs  int64
}

func solveOverflow() *RuntimeError {
	return rtErr("E-RT-OVERFLOW", "solve: an equation's coefficients passed Int during elimination")
}

// reduceBig divides the exact row (cols, vals, rhs) by its gcd and checks that it fits.
func reduceBig(cols []int, vals []*big.Int, rhs *big.Int) irow {
	g := new(big.Int).Abs(rhs)
	for _, v := range vals {
		g.GCD(nil, nil, g, new(big.Int).Abs(v))
	}
	fit := func(x *big.Int) int64 {
		if g.Sign() != 0 {
			x = new(big.Int).Quo(x, g)
		}
		if !x.IsInt64() {
			panic(solveOverflow())
		}
		return x.Int64()
	}
	out := irow{ents: make([]ient, 0, len(vals))}
	for i, v := range vals {
		out.ents = append(out.ents, ient{cols[i], fit(v)})
	}
	out.rhs = fit(rhs)
	return out
}

// reduceInt divides a row by the gcd of its terms.
func reduceInt(r irow) irow {
	g := absU(r.rhs)
	for _, e := range r.ents {
		g = gcdU(g, absU(e.v))
	}
	if g <= 1 {
		return r
	}
	div := func(x int64) int64 {
		if g > math.MaxInt64 { // every term is 0 or MinInt64
			return x / math.MinInt64 * -1
		}
		return x / int64(g)
	}
	for i := range r.ents {
		r.ents[i].v = div(r.ents[i].v)
	}
	r.rhs = div(r.rhs)
	return r
}

// combine is a*r - b*p, divided by its gcd, without the terms that cancel.
func combine(a int64, r irow, b int64, p irow) irow {
	walk := func(f func(c int, x, y int64)) {
		i, j := 0, 0
		for i < len(r.ents) || j < len(p.ents) {
			switch {
			case j == len(p.ents) || i < len(r.ents) && r.ents[i].c < p.ents[j].c:
				f(r.ents[i].c, r.ents[i].v, 0)
				i++
			case i == len(r.ents) || p.ents[j].c < r.ents[i].c:
				f(p.ents[j].c, 0, p.ents[j].v)
				j++
			default:
				f(r.ents[i].c, r.ents[i].v, p.ents[j].v)
				i++
				j++
			}
		}
	}
	ok := true
	lin := func(x, y int64) int64 {
		s, ok1 := mulOK(a, x)
		t, ok2 := mulOK(b, y)
		if ok1 && ok2 && t != math.MinInt64 {
			if d, ok3 := addOK(s, -t); ok3 {
				return d
			}
		}
		ok = false
		return 0
	}
	out := irow{ents: make([]ient, 0, len(r.ents)+len(p.ents))}
	walk(func(c int, x, y int64) {
		if v := lin(x, y); v != 0 {
			out.ents = append(out.ents, ient{c, v})
		}
	})
	out.rhs = lin(r.rhs, p.rhs)
	if ok {
		return reduceInt(out)
	}
	ab, bb := big.NewInt(a), big.NewInt(b)
	linB := func(x, y int64) *big.Int {
		s := new(big.Int).Mul(ab, big.NewInt(x))
		return s.Sub(s, new(big.Int).Mul(bb, big.NewInt(y)))
	}
	var cols []int
	var vals []*big.Int
	walk(func(c int, x, y int64) {
		if v := linB(x, y); v.Sign() != 0 {
			cols = append(cols, c)
			vals = append(vals, v)
		}
	})
	return reduceBig(cols, vals, linB(r.rhs, p.rhs))
}

// eliminate is r with column c cleared by p, whose coefficient there is positive.
func eliminate(r, p irow, c int) irow {
	rc := coefAt(r, c)
	pc := coefAt(p, c)
	g := int64(gcdU(absU(rc), uint64(pc)))
	return combine(pc/g, r, rc/g, p)
}

// coefAt is r's coefficient at column c (0 when absent).
func coefAt(r irow, c int) int64 {
	i, found := slices.BinarySearchFunc(r.ents, c, func(e ient, c int) int { return e.c - c })
	if !found {
		return 0
	}
	return r.ents[i].v
}

// gaussJordan reduces rows over ncols unknowns. ok is false when the rows contradict each other;
// otherwise val[c] is unknown c's value when the rows pin it down, else nil.
func gaussJordan(rows []irow, ncols int) (val []*Value, ok bool) {
	pivotOf := make([]int, ncols)
	for i := range pivotOf {
		pivotOf[i] = -1
	}
	var piv []irow
	var pivCol []int
	occ := make([][]int, ncols) // occ[c]: pivot rows that hold column c (or did; checked before use)
	note := func(i int, r irow) {
		for _, e := range r.ents {
			if e.c != pivCol[i] {
				occ[e.c] = append(occ[e.c], i)
			}
		}
	}
	for _, r := range rows {
		var cs []int
		for _, e := range r.ents {
			if pivotOf[e.c] >= 0 {
				cs = append(cs, e.c)
			}
		}
		for _, c := range cs {
			r = eliminate(r, piv[pivotOf[c]], c)
		}
		if len(r.ents) == 0 {
			if r.rhs != 0 {
				return nil, false
			}
			continue
		}
		if r.ents[0].v < 0 {
			if r.rhs == math.MinInt64 || slices.ContainsFunc(r.ents, func(e ient) bool { return e.v == math.MinInt64 }) {
				panic(solveOverflow())
			}
			for i := range r.ents {
				r.ents[i].v = -r.ents[i].v
			}
			r.rhs = -r.rhs
		}
		p := r.ents[0].c
		for _, i := range occ[p] {
			if coefAt(piv[i], p) != 0 {
				piv[i] = eliminate(piv[i], r, p)
				note(i, r)
			}
		}
		occ[p] = nil
		pivotOf[p] = len(piv)
		piv = append(piv, r)
		pivCol = append(pivCol, p)
		note(len(piv)-1, r)
	}
	val = make([]*Value, ncols)
	for i, r := range piv {
		if len(r.ents) == 1 {
			v := newFrac(r.rhs, r.ents[0].v)
			val[pivCol[i]] = &v
		}
	}
	return val, true
}

// intRow is an equation of Int or Frac terms as Ints: over their least common denominator, divided by
// their gcd. Zero terms are dropped.
func intRow(cols []int, xs []Value, rhs Value) irow {
	whole := true
	for _, x := range append(xs[:len(xs):len(xs)], rhs) {
		if !isFracOrInt(x) {
			panic(typeErr("solve", "an Int or a Frac", x))
		}
		whole = whole && x.IsInt()
	}
	if whole {
		r := irow{ents: make([]ient, 0, len(xs)), rhs: rhs.N}
		for i, x := range xs {
			if x.N != 0 {
				r.ents = append(r.ents, ient{cols[i], x.N})
			}
		}
		return reduceInt(r)
	}
	l := big.NewInt(1)
	for _, x := range append(xs[:len(xs):len(xs)], rhs) {
		_, d := fracParts(x)
		db := big.NewInt(d)
		g := new(big.Int).GCD(nil, nil, l, db)
		l.Mul(l, db.Quo(db, g))
	}
	scale := func(x Value) *big.Int {
		n, d := fracParts(x)
		s := new(big.Int).Quo(l, big.NewInt(d))
		return s.Mul(s, big.NewInt(n))
	}
	var cs []int
	var vals []*big.Int
	for i, x := range xs {
		if v := scale(x); v.Sign() != 0 {
			cs = append(cs, cols[i])
			vals = append(vals, v)
		}
	}
	return reduceBig(cs, vals, scale(rhs))
}

// The compiler calls __solve_map when the rows are Maps (the result is then a Map even with no rows);
// solve tells the forms apart by the first row.
func registerSolve() {
	def("solve", 2, 2, func(vm *VM, a []Value) Value { return solve(a, false) }).borrow()
	def("__solve_map", 2, 2, func(vm *VM, a []Value) Value { return solve(a, true) }).borrow()
}

func solve(a []Value, maps bool) Value {
	rows, rhs := argList("solve", a[0]).items, argList("solve", a[1]).items
	if len(rows) != len(rhs) {
		panic(rtErr("E-RT-ARG", "solve: %d rows of coefficients but %d right-hand sides", len(rows), len(rhs)))
	}
	qs := make([]irow, len(rows))
	if maps || len(rows) > 0 && rows[0].K() == KMap {
		col := NewMap() // unknown -> column, in order of first use
		var names []Value
		for i, rv := range rows {
			if rv.K() != KMap {
				panic(typeErr("solve", "a Map row", rv))
			}
			m := rv.M()
			var cs []int
			var xs []Value
			for j, k := range m.keys {
				if !m.isLive(j) {
					continue
				}
				c, seen := col.get(k)
				if !seen {
					c = Int(int64(len(names)))
					col.set(k, c)
					names = append(names, k)
				}
				cs = append(cs, int(c.N))
				xs = append(xs, m.vals[j])
			}
			r := intRow(cs, xs, rhs[i])
			slices.SortFunc(r.ents, func(x, y ient) int { return x.c - y.c })
			qs[i] = r
		}
		val, ok := gaussJordan(qs, len(names))
		if !ok {
			return none()
		}
		out := NewMap()
		for c, k := range names {
			if val[c] != nil {
				out.set(share(k), *val[c])
			}
		}
		return some(mapVal(out))
	}
	ncols := 0
	var cols []int
	for i, rv := range rows {
		row := argList("solve", rv).items
		if i == 0 {
			ncols = len(row)
			cols = make([]int, ncols)
			for c := range cols {
				cols[c] = c
			}
		} else if len(row) != ncols {
			panic(rtErr("E-RT-ARG", "solve: row %d has length %d, row 0 has length %d", i, len(row), ncols))
		}
		qs[i] = intRow(cols, row, rhs[i])
	}
	val, ok := gaussJordan(qs, ncols)
	if !ok {
		return none()
	}
	res, items := newListLen(ncols)
	for c := range items {
		if val[c] == nil {
			return none()
		}
		items[c] = *val[c]
	}
	return some(res)
}
