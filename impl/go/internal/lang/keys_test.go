package lang

import "testing"

// shortKey must be the text's bytes, first byte lowest, under its length: two texts share a key only
// when they are equal.
func TestShortKey(t *testing.T) {
	src := "\x00\xffabc\x00日é"
	for a := 0; a < len(src); a++ {
		for b := a; b <= len(src) && b-a <= 7; b++ {
			s := src[a:b]
			var want uint64
			for i := len(s) - 1; i >= 0; i-- {
				want = want<<8 | uint64(s[i])
			}
			want |= uint64(len(s)) << 56
			if got := uint64(shortKey(s)); got != want {
				t.Errorf("shortKey(%q) = %#x, want %#x", s, got, want)
			}
		}
	}
}

// Keys whose hashes collide must still be told apart, found, removed and cloned. No two real keys are
// known to collide, so the test gives every key the same hash.
func TestHashClash(t *testing.T) {
	const h = 12345
	var keys []Value
	var x hashTable
	for i := 0; i < 5; i++ {
		v := NewList([]Value{Int(int64(i)), Text("k")})
		if _, ok := x.getOrPut(h, v, len(keys), keys); ok {
			t.Fatalf("key %d found before it was added", i)
		}
		keys = append(keys, v)
	}
	same := func(i int) Value { return NewList([]Value{Int(int64(i)), Text("k")}) }
	check := func(x *hashTable, live []int, dead []int) {
		t.Helper()
		for _, i := range live {
			if j, ok := x.get(h, same(i), keys); !ok || j != i {
				t.Errorf("key %d: got %d, %v", i, j, ok)
			}
		}
		for _, i := range dead {
			if j, ok := x.get(h, same(i), keys); ok {
				t.Errorf("removed key %d found at %d", i, j)
			}
		}
	}
	check(&x, []int{0, 1, 2, 3, 4}, nil)
	if j, ok := x.getOrPut(h, same(3), 99, keys); !ok || j != 3 {
		t.Errorf("getOrPut of a present key: got %d, %v", j, ok)
	}
	c := x.clone()
	x.del(h, 0) // the first key, which a clashing one replaces
	x.del(h, 3) // one in the middle of the clashes
	check(&x, []int{1, 2, 4}, []int{0, 3})
	c.put(h, len(keys))
	keys = append(keys, same(5))
	check(c, []int{0, 1, 2, 3, 4, 5}, nil)
	check(&x, []int{1, 2, 4}, []int{0, 3, 5})
	for _, i := range []int{1, 2, 4} {
		x.del(h, i)
	}
	if x.first.live != 0 || len(x.clash) != 0 {
		t.Errorf("index not empty after removing every key: %d live, %d clashes", x.first.live, len(x.clash))
	}
}
