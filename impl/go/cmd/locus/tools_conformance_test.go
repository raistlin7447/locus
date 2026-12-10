package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"regexp"
	"strings"
	"testing"
)

// TestToolsConformance mirrors the tools/*.expect part of scripts/conformance.ps1: it builds this
// binary, and runs each script's commands against a scratch copy of its program (and its input).
func TestToolsConformance(t *testing.T) {
	scripts, _ := filepath.Glob("../../../../tests/conformance/tools/*.expect")
	if len(scripts) == 0 {
		t.Fatal("no tools/*.expect scripts found")
	}
	exe := filepath.Join(t.TempDir(), "locus.exe")
	if out, err := exec.Command("go", "build", "-o", exe, ".").CombinedOutput(); err != nil {
		t.Fatalf("go build: %v\n%s", err, out)
	}
	for _, script := range scripts {
		t.Run(filepath.Base(script), func(t *testing.T) {
			runScript(t, exe, script)
		})
	}
}

type step struct {
	args []string
	exit int
	want []string
}

var (
	cmdRe  = regexp.MustCompile(`^\$ locus (.*)$`)
	exitRe = regexp.MustCompile(`^# exit (\d+)$`)
)

func parseScript(text string) []*step {
	var steps []*step
	var cur *step
	for _, line := range strings.Split(strings.ReplaceAll(text, "\r\n", "\n"), "\n") {
		if m := cmdRe.FindStringSubmatch(line); m != nil {
			cur = &step{args: strings.Fields(m[1])}
			steps = append(steps, cur)
		} else if m := exitRe.FindStringSubmatch(line); m != nil && cur != nil && len(cur.want) == 0 {
			fmt.Sscan(m[1], &cur.exit)
		} else if cur != nil && strings.TrimSpace(line) != "" && !strings.HasPrefix(line, "#") {
			cur.want = append(cur.want, line)
		}
	}
	return steps
}

func runScript(t *testing.T, exe, script string) {
	text, err := os.ReadFile(script)
	if err != nil {
		t.Fatal(err)
	}
	loc := strings.TrimSuffix(script, ".expect") + ".loc"
	src, err := os.ReadFile(loc)
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	name := filepath.Base(loc)
	os.WriteFile(filepath.Join(dir, name), src, 0o644)
	input := strings.TrimSuffix(loc, ".loc") + "_input.txt"
	if b, err := os.ReadFile(input); err == nil {
		os.WriteFile(filepath.Join(dir, filepath.Base(input)), b, 0o644)
	}
	for _, s := range parseScript(string(text)) {
		cmd := exec.Command(exe, append(s.args, name)...)
		cmd.Dir = dir
		var stdout bytes.Buffer
		cmd.Stdout = &stdout
		err := cmd.Run()
		code := 0
		var ee *exec.ExitError
		if errors.As(err, &ee) {
			code = ee.ExitCode()
		} else if err != nil {
			t.Fatal(err)
		}
		var out []string
		for _, l := range strings.Split(stdout.String(), "\n") {
			if strings.TrimSpace(l) != "" {
				out = append(out, strings.TrimRight(l, "\r"))
			}
		}
		if why := compareStep(s, out, code); why != "" {
			t.Fatalf("locus %s: %s", strings.Join(s.args, " "), why)
		}
	}
}

func compareStep(s *step, out []string, code int) string {
	if code != s.exit {
		return fmt.Sprintf("exit %d, want %d", code, s.exit)
	}
	if len(out) != len(s.want) {
		return fmt.Sprintf("%d output lines, want %d:\n%s", len(out), len(s.want), strings.Join(out, "\n"))
	}
	for i, w := range s.want {
		g := out[i]
		if !strings.HasPrefix(w, "{") {
			if strings.TrimRight(g, " \t") != strings.TrimRight(w, " \t") {
				return fmt.Sprintf("line %d: got %q, want %q", i+1, g, w)
			}
			continue
		}
		var wv, gv any
		if err := json.Unmarshal([]byte(w), &wv); err != nil {
			return fmt.Sprintf("expected line %d is not JSON: %v", i+1, err)
		}
		if err := json.Unmarshal([]byte(g), &gv); err != nil {
			return fmt.Sprintf("line %d is not JSON: %s", i+1, g)
		}
		if !subset(wv, gv) {
			return fmt.Sprintf("line %d: got %s, want %s", i+1, g, w)
		}
	}
	return ""
}

// subset reports whether got has every field of want with an equal value, recursively; arrays must
// have the same length.
func subset(want, got any) bool {
	switch w := want.(type) {
	case map[string]any:
		g, ok := got.(map[string]any)
		if !ok {
			return false
		}
		for k, v := range w {
			gv, ok := g[k]
			if !ok || !subset(v, gv) {
				return false
			}
		}
		return true
	case []any:
		g, ok := got.([]any)
		if !ok || len(g) != len(w) {
			return false
		}
		for i := range w {
			if !subset(w[i], g[i]) {
				return false
			}
		}
		return true
	}
	return reflect.DeepEqual(want, got)
}
