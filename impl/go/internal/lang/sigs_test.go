package lang

import "testing"

// Signatures are parsed on first use, so check here that every one parses.
func TestBuiltinSigsParse(t *testing.T) {
	for name := range builtinSigSrc {
		if len(builtinSigs(name)) == 0 {
			t.Errorf("builtin %s: no signatures", name)
		}
	}
}
