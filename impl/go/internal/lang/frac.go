package lang

import (
	"math"
	"math/big"
	"strconv"
	"unsafe"
)

// Frac is an exact rational: a numerator and a positive denominator with no common factor, both Ints.
// Every operation is exact, and one whose reduced result does not fit aborts with E-RT-OVERFLOW. The
// usual case runs on int64 with overflow checks and falls back to math/big only when an intermediate
// overflows, so the abort happens exactly where Rust's i128 version aborts: at the reduced result.
// An Int operand (`f * 2`, `f == 0`) is read as n/1.

type fracObj struct {
	hdr
	n, d int64
}

// mkFrac makes the Frac n/d, which must already be reduced with d > 0. N stays 0 (Option packing).
func mkFrac(n, d int64) Value { return Value{p: unsafe.Pointer(&fracObj{hdr{kind: KFrac}, n, d})} }

func (v Value) fr() *fracObj { return (*fracObj)(v.p) }

// fracParts reads an Int or a Frac as its numerator and denominator.
func fracParts(v Value) (int64, int64) {
	if v.IsInt() {
		return v.N, 1
	}
	f := v.fr()
	return f.n, f.d
}

func absU(x int64) uint64 {
	if x < 0 {
		return uint64(-x) // -MinInt64 wraps to MinInt64, whose uint64 is 2^63
	}
	return uint64(x)
}

func gcdU(a, b uint64) uint64 {
	for b != 0 {
		a, b = b, a%b
	}
	return a
}

// fracText is n/d as `str` writes it: `3/4`, `-3/4`, or `5` for a whole number.
func fracText(n, d int64) string {
	if d == 1 {
		return strconv.FormatInt(n, 10)
	}
	return strconv.FormatInt(n, 10) + "/" + strconv.FormatInt(d, 10)
}

// fracShow is n/d as a Locus literal: `frac(3, 4)`, `frac(5)`.
func fracShow(n, d int64) string {
	if d == 1 {
		return "frac(" + strconv.FormatInt(n, 10) + ")"
	}
	return "frac(" + strconv.FormatInt(n, 10) + ", " + strconv.FormatInt(d, 10) + ")"
}

// operandText is an Int or Frac operand as an error message shows it.
func operandText(v Value) string { return fracText(fracParts(v)) }

// newFrac is `frac(n, d)`: n/d reduced, with the sign on the numerator.
func newFrac(n, d int64) Value {
	if d == 0 {
		panic(rtErr("E-RT-DIV-ZERO", "division by zero: frac(%d, 0)", n))
	}
	g := gcdU(absU(n), absU(d))
	v, ok := fracFromU((n < 0) != (d < 0), absU(n)/g, absU(d)/g)
	if !ok {
		panic(rtErr("E-RT-OVERFLOW", "fraction overflow: frac(%d, %d)", n, d))
	}
	return v
}

// fracFromU is the reduced Frac with magnitudes nu/du and the given sign, if it fits.
func fracFromU(neg bool, nu, du uint64) (Value, bool) {
	if nu == 0 {
		return mkFrac(0, 1), true
	}
	if du > math.MaxInt64 || nu > math.MaxInt64 && !(neg && nu == 1<<63) {
		return Value{}, false
	}
	n := int64(nu)
	if neg {
		n = -n
	}
	return mkFrac(n, int64(du)), true
}

// Checked int64 helpers for the fast path: ok is false on overflow.
func mulOK(a, b int64) (int64, bool) {
	if a == 0 || b == 0 {
		return 0, true
	}
	c := a * b
	if c/b != a || a == -1 && b == math.MinInt64 || b == -1 && a == math.MinInt64 {
		return 0, false
	}
	return c, true
}

func addOK(a, b int64) (int64, bool) {
	c := a + b
	if (c > a) != (b > 0) {
		return 0, false
	}
	return c, true
}

func floorDiv(a, b int64) int64 {
	q := a / b
	if a%b != 0 && (a < 0) != (b < 0) {
		q--
	}
	return q
}

// fracArith is `a op b` for two Fracs, or a Frac and an Int.
func fracArith(op Op, a, b Value) Value {
	an, ad := fracParts(a)
	bn, bd := fracParts(b)
	if bn == 0 && op == OpDiv {
		panic(rtErr("E-RT-DIV-ZERO", "division by zero: %s / 0", operandText(a)))
	}
	if bn == 0 && op == OpMod {
		panic(rtErr("E-RT-DIV-ZERO", "modulo by zero: %s %% 0", operandText(a)))
	}
	if v, ok := fracFast(op, an, ad, bn, bd); ok {
		return v
	}
	if v, ok := fracBig(op, an, ad, bn, bd); ok {
		return v
	}
	sym := map[Op]string{OpAdd: "+", OpSub: "-", OpMul: "*", OpDiv: "/", OpMod: "%"}[op]
	panic(rtErr("E-RT-OVERFLOW", "fraction overflow: %s %s %s", operandText(a), sym, operandText(b)))
}

// fracFast computes on int64, declining (ok false) when any step overflows.
func fracFast(op Op, an, ad, bn, bd int64) (Value, bool) {
	switch op {
	case OpAdd, OpSub:
		if op == OpSub {
			if bn == math.MinInt64 {
				return Value{}, false
			}
			bn = -bn
		}
		// Knuth's addition: with g = gcd(ad, bd), the sum is (an*(bd/g) + bn*(ad/g)) / (ad/g*bd), and
		// only gcd(t, g) can still divide out.
		g := int64(gcdU(uint64(ad), uint64(bd)))
		x, ok1 := mulOK(an, bd/g)
		y, ok2 := mulOK(bn, ad/g)
		if !ok1 || !ok2 {
			return Value{}, false
		}
		t, ok := addOK(x, y)
		if !ok {
			return Value{}, false
		}
		g2 := int64(gcdU(absU(t), uint64(g)))
		d, ok := mulOK(ad/g, bd/g2)
		if !ok {
			return Value{}, false
		}
		return fracFromU(t < 0, absU(t)/uint64(g2), uint64(d))
	case OpMul, OpDiv:
		if op == OpDiv {
			if bn == math.MinInt64 {
				return Value{}, false
			}
			bn, bd = bd, bn
			if bd < 0 {
				bn, bd = -bn, -bd
			}
		}
		if an == 0 || bn == 0 {
			return mkFrac(0, 1), true
		}
		g1 := int64(gcdU(absU(an), uint64(bd)))
		g2 := int64(gcdU(absU(bn), uint64(ad)))
		n, ok1 := mulOK(an/g1, bn/g2)
		d, ok2 := mulOK(ad/g2, bd/g1)
		if !ok1 || !ok2 {
			return Value{}, false
		}
		return mkFrac(n, d), true
	case OpMod:
		// a - b*floor(a/b) = floormod(an*bd, bn*ad) / (ad*bd), then reduced.
		x, ok1 := mulOK(an, bd)
		y, ok2 := mulOK(bn, ad)
		d, ok3 := mulOK(ad, bd)
		if !ok1 || !ok2 || !ok3 {
			return Value{}, false
		}
		m := x % y
		if m != 0 && (m < 0) != (y < 0) {
			m += y
		}
		g := gcdU(absU(m), uint64(d))
		return fracFromU(m < 0, absU(m)/g, uint64(d)/g)
	}
	return Value{}, false
}

// fracBig computes exactly with math/big; ok is false when the reduced result does not fit.
func fracBig(op Op, an, ad, bn, bd int64) (Value, bool) {
	x := new(big.Rat).SetFrac(big.NewInt(an), big.NewInt(ad))
	y := new(big.Rat).SetFrac(big.NewInt(bn), big.NewInt(bd))
	r := new(big.Rat)
	switch op {
	case OpAdd:
		r.Add(x, y)
	case OpSub:
		r.Sub(x, y)
	case OpMul:
		r.Mul(x, y)
	case OpDiv:
		r.Quo(x, y)
	case OpMod:
		q := new(big.Rat).Quo(x, y)
		fl := new(big.Int).Div(q.Num(), q.Denom()) // Euclidean, and the denominator is positive: floor
		r.Sub(x, new(big.Rat).Mul(y, new(big.Rat).SetInt(fl)))
	}
	if !r.Num().IsInt64() || !r.Denom().IsInt64() {
		return Value{}, false
	}
	return mkFrac(r.Num().Int64(), r.Denom().Int64()), true
}

// fracCompare orders two Fracs, or a Frac and an Int: an/ad against bn/bd is an*bd against bn*ad.
func fracCompare(a, b Value) int {
	an, ad := fracParts(a)
	bn, bd := fracParts(b)
	x, ok1 := mulOK(an, bd)
	y, ok2 := mulOK(bn, ad)
	if ok1 && ok2 {
		return cmpInt(x, y)
	}
	xb := new(big.Int).Mul(big.NewInt(an), big.NewInt(bd))
	return xb.Cmp(new(big.Int).Mul(big.NewInt(bn), big.NewInt(ad)))
}

// fracEqual is `==` on two Fracs, or a Frac and an Int; both sides are reduced.
func fracEqual(a, b Value) bool {
	an, ad := fracParts(a)
	bn, bd := fracParts(b)
	return an == bn && ad == bd
}

func isFracOrInt(v Value) bool { return v.IsInt() || v.K() == KFrac }

// mixedFrac reports whether a and b are a Frac and a Frac or Int, the operands fracArith takes.
func mixedFrac(a, b Value) bool {
	return (a.K() == KFrac || b.K() == KFrac) && isFracOrInt(a) && isFracOrInt(b)
}

// fracNeg is `-f`.
func fracNeg(f Value) Value {
	n, d := fracParts(f)
	if n == math.MinInt64 {
		panic(rtErr("E-RT-OVERFLOW", "fraction overflow negating %s", fracText(n, d)))
	}
	return mkFrac(-n, d)
}

// fracFloor is floor(n/d); fracCeil and fracTrunc likewise. None can overflow, as d > 0.
func fracFloor(n, d int64) int64 { return floorDiv(n, d) }

func fracCeil(n, d int64) int64 {
	q := floorDiv(n, d)
	if n%d != 0 {
		q++
	}
	return q
}

// fracRound rounds half away from zero, like round on a Float.
func fracRound(n, d int64) int64 {
	if d == 1 {
		return n
	}
	// On magnitudes: the quotient, plus one when the remainder is at least half of d.
	nu, du := absU(n), uint64(d)
	q, r := nu/du, nu%du
	if r >= du-r { // r/d >= 1/2
		q++
	}
	if n < 0 {
		return -int64(q)
	}
	return int64(q)
}
