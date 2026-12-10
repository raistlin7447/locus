// Command locus compiles and runs Locus programs. Its interface is specified in spec/CLI.md.
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"runtime/debug"
	"runtime/pprof"
	"sort"
	"strconv"
	"strings"
	"time"

	"locus/internal/lang"
	"locus/internal/tools"
)

const version = "0.1.0"

const usage = `locus - compiler and VM for the Locus language (Go implementation)

usage:
  locus run <file.loc> [input-file]   run main(), or part1(input) and part2(input)
  locus test <file.loc>...            run the files' test blocks
  locus check <file.loc>...           compile only and report diagnostics
  locus query <kind> <name> <file.loc>...
                                      callers | deps | dependents | effects-of of a def, const, type,
                                      constructor, test, field (Type.field) or builtin
  locus view <name> <file.loc>...     a definition with the signatures of everything it uses
  locus rename <old> <new> <file.loc>...
                                      rename a def, const, type, constructor, test or field (Type.field)
                                      everywhere it is referenced, if the result still compiles
  locus disasm <file.loc>             print the compiled bytecode
  locus new <day> [dir]               create dir/dayNN/dayNN.loc from the template (dir defaults to .)
  locus builtins                      list standard library functions
  locus version                       print the version and implementation

flags (anywhere after the command):
  --json      machine-readable output, one JSON object per line
  --release   skip contracts, runtime type checks and trace output
  --part N    run only part N
  --dry-run   rename: print the edits as JSON and write nothing
  --repeat N  run: call each part N times and report the median time (for profiling and timing)
  --cpuprofile FILE
              run/test: write a Go CPU profile of the command (go tool pprof locus.exe FILE)
  --memprofile FILE
              run/test: write a Go allocation profile of the command (go tool pprof -sample_index=alloc_space
              locus.exe FILE), and print the bytes and objects allocated to stderr

For run, the input defaults to <name>_input.txt next to the source file.`

type opts struct {
	json       bool
	release    bool
	part       int
	dryRun     bool
	cpuprofile string
	memprofile string
	repeat     int
}

func main() {
	// AoC runs are short and allocate heavily; collecting half as often saves ~15% on day 4 for
	// about twice the peak heap. An explicit GOGC still wins.
	if os.Getenv("GOGC") == "" {
		debug.SetGCPercent(200)
	}
	if len(os.Args) < 2 {
		fmt.Fprintln(os.Stderr, usage)
		os.Exit(2)
	}
	cmd := os.Args[1]
	o, args, err := parseArgs(os.Args[2:])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	if cmd == "run" || cmd == "test" || cmd == "check" {
		openLog(cmd)
	}
	if o.cpuprofile != "" {
		f, err := os.Create(o.cpuprofile)
		if err == nil {
			err = pprof.StartCPUProfile(f)
		}
		if err != nil {
			fmt.Fprintln(os.Stderr, "cpuprofile:", err)
			os.Exit(2)
		}
		defer f.Close()
	}
	if o.memprofile != "" {
		runtime.MemProfileRate = 512
	}
	var code int
	switch cmd {
	case "run":
		if len(args) < 1 || len(args) > 2 {
			fmt.Fprintln(os.Stderr, "usage: locus run <file.loc> [input-file]")
			os.Exit(2)
		}
		input := ""
		if len(args) > 1 {
			input = args[1]
		}
		code = runFile(args[0], input, o)
	case "test":
		for _, f := range args {
			code = max(code, testFile(f, o))
		}
	case "check":
		for _, f := range args {
			if _, ok := load(f, o); !ok {
				code = 1
			} else if !o.json {
				fmt.Printf("%s: ok\n", f)
			}
		}
	case "disasm":
		if len(args) != 1 {
			fmt.Fprintln(os.Stderr, "usage: locus disasm <file.loc>")
			os.Exit(2)
		}
		prog, ok := load(args[0], o)
		if !ok {
			os.Exit(1)
		}
		for _, p := range prog.Protos {
			fmt.Println(p.Disasm(prog))
		}
	case "query", "view", "rename":
		code = toolCommand(cmd, args, o)
	case "new":
		code = newDay(args)
	case "builtins":
		fmt.Println(strings.Join(lang.BuiltinNames(), "\n"))
	case "version":
		fmt.Printf("locus %s (go)\n", version)
	case "help", "-h", "--help":
		fmt.Println(usage)
	default:
		fmt.Fprintln(os.Stderr, usage)
		code = 2
	}
	logEvent(map[string]any{"kind": "invocation", "files": args, "release": o.release, "exit": code})
	if o.cpuprofile != "" {
		pprof.StopCPUProfile()
	}
	if o.memprofile != "" {
		writeMemProfile(o.memprofile)
	}
	os.Exit(code)
}

// eventLog is the file named by LOCUS_LOG (spec/CLI.md). Each run, test or check appends its
// diagnostics, failing tests and runtime errors, then one "invocation" line with the exit code, so the
// mistakes made while writing a program can be counted afterwards.
var (
	eventLog *os.File
	logCmd   string
)

func openLog(cmd string) {
	path := os.Getenv("LOCUS_LOG")
	if path == "" {
		return
	}
	f, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {
		fmt.Fprintf(os.Stderr, "LOCUS_LOG: %v\n", err)
		return
	}
	eventLog, logCmd = f, cmd
}

func logEvent(m map[string]any) {
	if eventLog == nil {
		return
	}
	line := map[string]any{"ts": time.Now().UTC().Format(time.RFC3339), "cmd": logCmd}
	for k, v := range m {
		line[k] = v
	}
	b, _ := json.Marshal(line)
	eventLog.Write(append(b, '\n'))
}

func parseArgs(raw []string) (opts, []string, error) {
	var o opts
	var args []string
	for i := 0; i < len(raw); i++ {
		a := raw[i]
		switch {
		case a == "--json" || a == "-json":
			o.json = true
		case a == "--release" || a == "-release":
			o.release = true
		case a == "--dry-run" || a == "-dry-run":
			o.dryRun = true
		case a == "--cpuprofile" || a == "-cpuprofile":
			if i+1 >= len(raw) {
				return o, nil, fmt.Errorf("--cpuprofile needs a file name")
			}
			i++
			o.cpuprofile = raw[i]
		case a == "--memprofile" || a == "-memprofile":
			if i+1 >= len(raw) {
				return o, nil, fmt.Errorf("--memprofile needs a file name")
			}
			i++
			o.memprofile = raw[i]
		case a == "--repeat" || a == "-repeat":
			if i+1 >= len(raw) {
				return o, nil, fmt.Errorf("--repeat needs a count")
			}
			i++
			n, err := strconv.Atoi(raw[i])
			if err != nil || n < 1 {
				return o, nil, fmt.Errorf("--repeat needs a positive count, got %q", raw[i])
			}
			o.repeat = n
		case a == "--part" || a == "-part":
			if i+1 >= len(raw) {
				return o, nil, fmt.Errorf("--part needs 1 or 2")
			}
			i++
			n, err := strconv.Atoi(raw[i])
			if err != nil || n < 1 || n > 2 {
				return o, nil, fmt.Errorf("--part needs 1 or 2, got %q", raw[i])
			}
			o.part = n
		case strings.HasPrefix(a, "--"):
			return o, nil, fmt.Errorf("unknown flag %s", a)
		default:
			args = append(args, a)
		}
	}
	return o, args, nil
}

func emit(m map[string]any) {
	b, _ := json.Marshal(m)
	fmt.Println(string(b))
}

func load(file string, o opts) (*lang.Program, bool) {
	src, err := os.ReadFile(file)
	if err != nil {
		m := map[string]any{"kind": "diagnostic", "code": "E-IO", "file": file, "message": err.Error()}
		logEvent(m)
		if o.json {
			emit(m)
		} else {
			fmt.Fprintln(os.Stderr, err)
		}
		return nil, false
	}
	mod, d := lang.Parse(file, string(src))
	if d != nil {
		report([]*lang.Diag{d}, o)
		return nil, false
	}
	prog, diags := lang.Compile(mod)
	if len(diags) > 0 {
		report(diags, o)
		return nil, false
	}
	return prog, true
}

func report(diags []*lang.Diag, o opts) {
	for _, d := range diags {
		if eventLog != nil {
			var m map[string]any
			json.Unmarshal([]byte(d.JSON()), &m)
			logEvent(m)
		}
		if o.json {
			fmt.Println(d.JSON())
		} else {
			fmt.Fprintln(os.Stderr, d.Error())
		}
	}
}

func runtimeJSON(m map[string]any, err error) map[string]any {
	if re, ok := err.(*lang.RuntimeError); ok {
		m["code"], m["message"], m["stack"] = re.Code, re.Msg, re.Stack
		if re.Extra != "" {
			m["detail"] = re.Extra
		}
	} else {
		m["code"], m["message"] = "E-RT", err.Error()
	}
	return m
}

func newVM(prog *lang.Program, o opts) *lang.VM {
	vm := lang.NewVM(prog)
	vm.Release = o.release
	return vm
}

func runFile(file, input string, o opts) int {
	prog, ok := load(file, o)
	if !ok {
		return 1
	}
	vm := newVM(prog, o)
	if _, ok := prog.Defs["main"]; ok {
		if _, err := vm.CallName("main"); err != nil {
			m := runtimeJSON(map[string]any{"kind": "error", "file": file, "def": "main"}, err)
			logEvent(m)
			if o.json {
				emit(m)
			} else {
				fmt.Fprintln(os.Stderr, err)
			}
			return 1
		}
		return 0
	}
	if input == "" {
		base := strings.TrimSuffix(filepath.Base(file), filepath.Ext(file))
		input = filepath.Join(filepath.Dir(file), base+"_input.txt")
	}
	data, err := os.ReadFile(input)
	if err != nil {
		fmt.Fprintf(os.Stderr, "cannot read input: %v\n", err)
		return 1
	}
	text := lang.FileText(data)
	ran := false
	for i, name := range []string{"part1", "part2"} {
		if o.part != 0 && o.part != i+1 {
			continue
		}
		if _, ok := prog.Defs[name]; !ok {
			continue
		}
		ran = true
		var v lang.Value
		var err error
		times := make([]float64, 0, max(o.repeat, 1))
		for r := 0; r < max(o.repeat, 1) && err == nil; r++ {
			start := nowTicks()
			v, err = vm.CallName(name, lang.Text(text))
			times = append(times, elapsedMs(start))
		}
		sort.Float64s(times)
		ms := times[len(times)/2]
		if err != nil {
			m := runtimeJSON(map[string]any{"kind": "error", "file": file, "def": name}, err)
			logEvent(m)
			if o.json {
				emit(m)
			} else {
				fmt.Fprintf(os.Stderr, "%s: %v\n", name, err)
			}
			return 1
		}
		if o.json {
			emit(map[string]any{"kind": "answer", "part": i + 1, "value": lang.Display(v), "ms": ms})
			continue
		}
		fmt.Printf("%s: %s", name, lang.Display(v))
		fmt.Fprintf(os.Stderr, "   (%.3f ms)", ms)
		fmt.Println()
	}
	if !ran {
		fmt.Fprintln(os.Stderr, "nothing to run: define main(), part1(input: Text) or part2(input: Text)")
		return 1
	}
	return 0
}

func testFile(file string, o opts) int {
	prog, ok := load(file, o)
	if !ok {
		return 1
	}
	vm := newVM(prog, o)
	failed := 0
	for _, t := range prog.Tests {
		start := nowTicks()
		pass, note, err := vm.RunTest(t)
		ms := elapsedMs(start)
		if !pass || err != nil {
			failed++
		}
		m := map[string]any{"kind": "test", "file": file, "test": t.Name, "ms": ms}
		switch {
		case err != nil:
			m["status"] = "error"
			runtimeJSON(m, err)
		case !pass:
			m["status"] = "fail"
			if note != "" {
				m["detail"] = note
			}
		default:
			m["status"] = "pass"
		}
		if m["status"] != "pass" {
			logEvent(m)
		}
		if o.json {
			emit(m)
			continue
		}
		switch {
		case err != nil:
			fmt.Printf("FAIL %s (%.3f ms)\n  %s\n", t.Name, ms, strings.ReplaceAll(err.Error(), "\n", "\n  "))
		case !pass:
			fmt.Printf("FAIL %s (%.3f ms)\n", t.Name, ms)
			if note != "" {
				fmt.Printf("  %s\n", strings.ReplaceAll(note, "\n", "\n  "))
			}
		default:
			fmt.Printf("ok   %s (%.3f ms)\n", t.Name, ms)
		}
	}
	summary := map[string]any{"kind": "summary", "file": file, "passed": len(prog.Tests) - failed, "failed": failed}
	logEvent(summary)
	if o.json {
		emit(summary)
	} else {
		fmt.Printf("%s: %d passed, %d failed\n", file, len(prog.Tests)-failed, failed)
	}
	if failed > 0 {
		return 1
	}
	return 0
}

// toolCommand runs query, view and rename (internal/tools).
func toolCommand(cmd string, args []string, o opts) int {
	env := &tools.Env{Out: os.Stdout, Err: os.Stderr, Opts: tools.Opts{JSON: o.json, DryRun: o.dryRun}}
	switch cmd {
	case "query":
		kinds := strings.Join(tools.QueryKinds, "|")
		if len(args) < 3 {
			fmt.Fprintf(os.Stderr, "usage: locus query <%s> <name> <file.loc>...\n", kinds)
			return 2
		}
		if !strings.Contains("|"+kinds+"|", "|"+args[0]+"|") {
			fmt.Fprintf(os.Stderr, "unknown query %q; the kinds are %s\n", args[0], kinds)
			return 2
		}
		return tools.Query(env, args[0], args[1], args[2:])
	case "view":
		if len(args) < 2 {
			fmt.Fprintln(os.Stderr, "usage: locus view <name> <file.loc>...")
			return 2
		}
		return tools.View(env, args[0], args[1:])
	default:
		if len(args) < 3 {
			fmt.Fprintln(os.Stderr, "usage: locus rename <old> <new> <file.loc>... [--dry-run]")
			return 2
		}
		return tools.Rename(env, args[0], args[1], args[2:])
	}
}

const dayTemplate = `namespace day%[1]s

// Paste the puzzle's example input here.
const example = """
"""

def part1(input: Text) -> Int
  why "Advent of Code%[3]s day %[2]d, part 1."
  test part1_example
body
  let rows = lines(input)
  length(rows)
end part1

def part2(input: Text) -> Int
body
  0
end part2

test part1_example
  part1(example) == 0
end part1_example
`

// yearIn returns the AoC year a folder path names (the "2025" of `AoC2025\locus`): the first run of
// exactly four digits starting "20" in the deepest path component that has one, else "".
func yearIn(path string) string {
	parts := strings.FieldsFunc(path, func(r rune) bool { return r == '/' || r == '\\' })
	for i := len(parts) - 1; i >= 0; i-- {
		p := parts[i]
		for j := 0; j < len(p); {
			if p[j] < '0' || p[j] > '9' {
				j++
				continue
			}
			k := j
			for k < len(p) && p[k] >= '0' && p[k] <= '9' {
				k++
			}
			if k-j == 4 && strings.HasPrefix(p[j:k], "20") {
				return p[j:k]
			}
			j = k
		}
	}
	return ""
}

func newDay(args []string) int {
	if len(args) < 1 || len(args) > 2 {
		fmt.Fprintln(os.Stderr, "usage: locus new <day> [dir]")
		return 2
	}
	n, err := strconv.Atoi(args[0])
	if err != nil || n < 1 || n > 25 {
		fmt.Fprintln(os.Stderr, "day must be a number from 1 to 25")
		return 2
	}
	root := "."
	if len(args) > 1 {
		root = args[1]
	}
	dd := fmt.Sprintf("%02d", n)
	dir := filepath.Join(root, "day"+dd)
	path := filepath.Join(dir, "day"+dd+".loc")
	if _, err := os.Stat(path); err == nil {
		fmt.Fprintf(os.Stderr, "%s already exists\n", path)
		return 1
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1
	}
	year := ""
	if abs, err := filepath.Abs(dir); err == nil {
		if y := yearIn(abs); y != "" {
			year = " " + y
		}
	}
	if err := os.WriteFile(path, []byte(fmt.Sprintf(dayTemplate, dd, n, year)), 0o644); err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1
	}
	fmt.Println("created", path)
	fmt.Println("put your puzzle input in", filepath.Join(dir, "day"+dd+"_input.txt"))
	return 0
}

// writeMemProfile writes the allocations made so far as a pprof profile to path, and their totals to
// stderr (compiling included).
func writeMemProfile(path string) {
	var ms runtime.MemStats
	runtime.ReadMemStats(&ms)
	fmt.Fprintf(os.Stderr, "allocated %.2f MB in %d objects; %d GC cycles\n", float64(ms.TotalAlloc)/1e6,
		ms.Mallocs, ms.NumGC)
	f, err := os.Create(path)
	if err == nil {
		err = pprof.Lookup("allocs").WriteTo(f, 0)
		f.Close()
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "memprofile:", err)
	}
}
