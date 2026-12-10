package lang

import (
	"io"
	"os"
	"path/filepath"
	"regexp"
	"slices"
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

// fixRe matches a fail file's `// fix: text` header lines: text that some diagnostic's fix must contain.
var fixRe = regexp.MustCompile(`(?m)^// fix: (.*?)\r?$`)

// messageRe matches a fail file's `// message: text` header lines: some diagnostic's or runtime error's
// whole message.
var messageRe = regexp.MustCompile(`(?m)^// message: (.*?)\r?$`)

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
			var got, fixes, msgs []string
			found := false
			for _, d := range diags {
				got = append(got, d.Code)
				fixes = append(fixes, d.Fix)
				msgs = append(msgs, d.Msg)
				found = found || d.Code == want
			}
			if found {
				for _, fm := range fixRe.FindAllStringSubmatch(string(src), -1) {
					if !strings.Contains(strings.Join(fixes, "\n"), fm[1]) {
						t.Errorf("no fix contains %q; fixes: %q", fm[1], fixes)
					}
				}
			} else if prog != nil && len(diags) == 0 {
				vm := quietVM(prog)
				if m := failFlagsRe.FindStringSubmatch(string(src)); m != nil {
					vm.Release = strings.Contains(m[1], "--release")
				}
				for _, tc := range prog.Tests {
					_, _, err := vm.RunTest(tc)
					if re, ok := err.(*RuntimeError); ok {
						got = append(got, re.Code)
						msgs = append(msgs, re.Msg)
						if re.Code == want {
							found = true
							if len(re.Stack) == 0 {
								t.Errorf("runtime error %s has no call stack", re.Code)
							}
						}
					}
				}
			}
			if !found {
				t.Errorf("want %s, got [%s]", want, strings.Join(got, ", "))
				return
			}
			for _, mm := range messageRe.FindAllStringSubmatch(string(src), -1) {
				if !slices.Contains(msgs, mm[1]) {
					t.Errorf("no message is %q; messages: %q", mm[1], msgs)
				}
			}
		})
	}
}
