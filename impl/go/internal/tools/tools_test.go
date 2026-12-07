package tools

import (
	"bytes"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"locus/internal/lang"
)

// TestRenameRoundTrip renames every symbol each conformance program declares (and, with LOCUS_EXTRA
// naming directories, every program there), checks that the result compiles and passes its tests,
// then renames it back and requires the original source byte for byte.
func TestRenameRoundTrip(t *testing.T) {
	files, _ := filepath.Glob("../../../../tests/conformance/pass/*.loc")
	tools, _ := filepath.Glob("../../../../tests/conformance/tools/*.loc")
	files = append(files, tools...)
	for _, dir := range filepath.SplitList(os.Getenv("LOCUS_EXTRA")) {
		filepath.Walk(dir, func(p string, info os.FileInfo, err error) error {
			if err == nil && strings.HasSuffix(p, ".loc") {
				files = append(files, p)
			}
			return nil
		})
	}
	if len(files) == 0 {
		t.Fatal("no programs found")
	}
	for _, f := range files {
		src, err := os.ReadFile(f)
		if err != nil {
			t.Fatal(err)
		}
		ix, ds := lang.Analyze(f, string(src))
		if len(ds) > 0 {
			t.Fatalf("%s: %v", f, ds[0])
		}
		for _, s := range ix.Order {
			old, spelled := s.Name, s.Name
			if s.Kind == lang.SymField {
				_, spelled, _ = strings.Cut(s.Name, ".")
			}
			if s.Kind == lang.SymCtor && ix.Decls[lang.Sym{Kind: lang.SymType, Name: s.Name}] != nil {
				continue // a record's constructor is renamed with its type
			}
			newName := spelled + "_rn"
			if lang.IsPascal(spelled) {
				newName = spelled + "Rn"
			}
			t.Run(filepath.Base(f)+"/"+s.Kind+"_"+old, func(t *testing.T) {
				path := filepath.Join(t.TempDir(), filepath.Base(f))
				os.WriteFile(path, src, 0o644)
				out, errs := run(old, newName, path)
				if errs != "" {
					t.Fatalf("rename %s -> %s: %s", old, newName, errs)
				}
				renamed, _ := os.ReadFile(path)
				if bytes.Equal(renamed, src) {
					t.Fatalf("rename %s -> %s changed nothing", old, newName)
				}
				// A text literal that spells the name may be compared with show() output, which changes.
				if !strings.Contains(out, `"in":"text"`) {
					passTests(t, path, string(renamed), bytes.Contains(src, []byte("// flags: --release")))
				}
				back := newName
				if s.Kind == lang.SymField {
					typ, _, _ := strings.Cut(s.Name, ".")
					back = typ + "." + newName
				}
				if _, errs := run(back, spelled, path); errs != "" {
					if lang.IsBuiltin(spelled) && strings.Contains(errs, "E-RENAME-COLLISION") {
						return // a def that hides a builtin cannot be given that name again
					}
					t.Fatalf("rename back %s -> %s: %s", back, spelled, errs)
				}
				if again, _ := os.ReadFile(path); !bytes.Equal(again, src) {
					t.Fatalf("renaming %s and back did not restore the source:\n%s", old, again)
				}
			})
		}
	}
}

// run renames in path and returns the JSON output, and the diagnostics or "" on success.
func run(old, newName, path string) (string, string) {
	var out bytes.Buffer
	env := &Env{Out: &out, Err: io.Discard, Opts: Opts{JSON: true}}
	if code := Rename(env, old, newName, []string{path}); code != 0 {
		return "", out.String()
	}
	return out.String(), ""
}

func passTests(t *testing.T, path, src string, release bool) {
	mod, d := lang.Parse(path, src)
	if d != nil {
		t.Fatal(d)
	}
	prog, ds := lang.Compile(mod)
	if len(ds) > 0 {
		t.Fatal(ds[0])
	}
	vm := lang.NewVM(prog)
	vm.Out, vm.Err = io.Discard, io.Discard
	vm.Release = release
	for _, tc := range prog.Tests {
		if ok, note, err := vm.RunTest(tc); !ok || err != nil {
			t.Errorf("after renaming, test %s: %v %s", tc.Name, err, note)
		}
	}
}
