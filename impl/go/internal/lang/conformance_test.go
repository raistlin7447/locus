package lang

import (
	"io"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
)

// This in-process check mirrors scripts/conformance.ps1, which drives any implementation's binary.
// The conformance suite is implementation-independent: tests/conformance/pass/*.loc must compile and
// pass every test block; tests/conformance/fail/*.loc start with `// expect: CODE` and must produce
// that diagnostic at compile time or that runtime error from some test block.

const suite = "../../../../tests/conformance"

var expectRe = regexp.MustCompile(`^// expect: (\S+)`)

// flagsRe matches a pass file's optional `// flags: ...` first line, the CLI flags to run it with.
var flagsRe = regexp.MustCompile(`^// flags: (.*)`)

// failFlagsRe matches a fail file's optional `// flags: ...` second line.
var failFlagsRe = regexp.MustCompile(`^// expect: \S+\r?\n// flags: (.*)`)

func compileFile(t *testing.T, path string) (*Program, []*Diag) {
	t.Helper()
	src, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	mod, d := Parse(path, string(src))
	if d != nil {
		return nil, []*Diag{d}
	}
	return Compile(mod)
}

func quietVM(p *Program) *VM {
	vm := NewVM(p)
	vm.Out, vm.Err = io.Discard, io.Discard
	vm.MaxDepth = 100_000
	return vm
}

func TestConformancePass(t *testing.T) {
	files, _ := filepath.Glob(filepath.Join(suite, "pass", "*.loc"))
	if len(files) == 0 {
		t.Fatal("no conformance files found")
	}
	for _, f := range files {
		t.Run(filepath.Base(f), func(t *testing.T) {
			prog, diags := compileFile(t, f)
			for _, d := range diags {
				t.Errorf("unexpected diagnostic: %v", d)
			}
			if prog == nil || len(diags) > 0 {
				return
			}
			vm := quietVM(prog)
			src, _ := os.ReadFile(f)
			if m := flagsRe.FindStringSubmatch(string(src)); m != nil {
				vm.Release = strings.Contains(m[1], "--release")
			}
			for _, tc := range prog.Tests {
				ok, note, err := vm.RunTest(tc)
				if err != nil {
					t.Errorf("test %s: %v", tc.Name, err)
				} else if !ok {
					t.Errorf("test %s failed %s", tc.Name, note)
				}
			}
		})
	}
}

func TestConformanceFail(t *testing.T) {
	files, _ := filepath.Glob(filepath.Join(suite, "fail", "*.loc"))
	if len(files) == 0 {
		t.Fatal("no conformance files found")
	}
	for _, f := range files {
		t.Run(filepath.Base(f), func(t *testing.T) {
			src, _ := os.ReadFile(f)
			m := expectRe.FindStringSubmatch(string(src))
			if m == nil {
				t.Fatalf("%s lacks a `// expect: CODE` first line", f)
			}
			want := m[1]
			prog, diags := compileFile(t, f)
			var got []string
			for _, d := range diags {
				got = append(got, d.Code)
				if d.Code == want {
					return
				}
			}
			if prog != nil && len(diags) == 0 {
				vm := quietVM(prog)
				if m := failFlagsRe.FindStringSubmatch(string(src)); m != nil {
					vm.Release = strings.Contains(m[1], "--release")
				}
				for _, tc := range prog.Tests {
					_, _, err := vm.RunTest(tc)
					if re, ok := err.(*RuntimeError); ok {
						got = append(got, re.Code)
						if re.Code == want {
							if len(re.Stack) == 0 {
								t.Errorf("runtime error %s has no call stack", re.Code)
							}
							return
						}
					}
				}
			}
			t.Errorf("want %s, got [%s]", want, strings.Join(got, ", "))
		})
	}
}
