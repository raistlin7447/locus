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
