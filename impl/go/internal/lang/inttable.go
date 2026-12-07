package lang

// intTable maps Int keys to positions in a Map's or Set's slices: open addressing with linear probing,
// so a lookup is one multiply and usually one cache line, and "find or insert" is one probe sequence.
// A slot's pos is 0 when empty, -1 when deleted, and position+1 when it holds keys[i].
type intTable struct {
	keys []int64
	pos  []int32
	live int // keys present
	used int // keys present plus deleted slots
}

func (t *intTable) slot(k int64) int {
	return int((uint64(k) * 0x9E3779B97F4A7C15) >> 32 & uint64(len(t.keys)-1))
}

func (t *intTable) get(k int64) (int, bool) {
	if t.live == 0 {
		return 0, false
	}
	mask := len(t.keys) - 1
	for i := t.slot(k); ; i = (i + 1) & mask {
		switch p := t.pos[i]; {
		case p == 0:
			return 0, false
		case p > 0 && t.keys[i] == k:
			return int(p - 1), true
		}
	}
}

// getOrPut returns k's position if present; otherwise it records k at position at and reports false.
func (t *intTable) getOrPut(k int64, at int) (int, bool) {
	if (t.used+1)*2 > len(t.keys) {
		t.grow()
	}
	mask := len(t.keys) - 1
	free := -1
	for i := t.slot(k); ; i = (i + 1) & mask {
		switch p := t.pos[i]; {
		case p == 0:
			if free < 0 {
				free = i
				t.used++
			}
			t.keys[free], t.pos[free] = k, int32(at+1)
			t.live++
			return 0, false
		case p < 0:
			if free < 0 {
				free = i
			}
		case t.keys[i] == k:
			return int(p - 1), true
		}
	}
}

// put sets k's position, adding k if it is absent.
func (t *intTable) put(k int64, at int) {
	if _, ok := t.getOrPut(k, at); ok {
		mask := len(t.keys) - 1
		for i := t.slot(k); ; i = (i + 1) & mask {
			if t.pos[i] > 0 && t.keys[i] == k {
				t.pos[i] = int32(at + 1)
				return
			}
		}
	}
}

func (t *intTable) del(k int64) {
	if t.live == 0 {
		return
	}
	mask := len(t.keys) - 1
	for i := t.slot(k); ; i = (i + 1) & mask {
		switch p := t.pos[i]; {
		case p == 0:
			return
		case p > 0 && t.keys[i] == k:
			t.pos[i] = -1
			t.live--
			return
		}
	}
}

func (t *intTable) grow() {
	n := 8
	for n < (t.live+1)*4 {
		n *= 2
	}
	old := *t
	*t = intTable{keys: make([]int64, n), pos: make([]int32, n)}
	mask := n - 1
	for i, p := range old.pos {
		if p <= 0 {
			continue
		}
		j := t.slot(old.keys[i])
		for t.pos[j] != 0 {
			j = (j + 1) & mask
		}
		t.keys[j], t.pos[j] = old.keys[i], p
		t.live++
		t.used++
	}
}

func (t *intTable) clone() intTable {
	return intTable{keys: append([]int64(nil), t.keys...), pos: append([]int32(nil), t.pos...), live: t.live,
		used: t.used}
}
