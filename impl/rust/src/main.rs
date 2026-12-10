//! `locus`: compiler and VM for the Locus language (Rust implementation). The interface is specified
//! in spec/CLI.md.

#![allow(clippy::result_large_err)]

mod alloc;
mod ast;
mod builtins;
mod bytecode;
mod check;
mod codegen;
mod compiler;
mod diag;
mod frac;
mod hints;
mod lexer;
mod linsolve;
#[cfg(all(feature = "native", target_arch = "x86_64"))]
mod native;
#[cfg(not(all(feature = "native", target_arch = "x86_64")))]
#[path = "native_off.rs"]
mod native;
mod parser;
mod prov;
mod sigs;
#[cfg(test)]
mod tests;
mod tools;
mod types;
mod value;
mod vm;

use std::cell::RefCell;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use bytecode::Program;
use diag::{Diag, Json};
use value::{Value, display};
use vm::{RtErr, Vm};

#[global_allocator]
static ALLOC: alloc::Small = alloc::Small;

const VERSION: &str = "0.1.0";

const USAGE: &str = "locus - compiler and VM for the Locus language (Rust implementation)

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
  --no-native run: keep every function in the VM (native code is the default with --release)

Environment: LOCUS_NATIVE=off keeps run in the VM; LOCUS_NATIVE=all compiles every function at its
first call, in run and test, with or without --release (for testing the native tier);
LOCUS_NATIVE_STATS=1 prints what was compiled to stderr.

For run, the input defaults to <name>_input.txt next to the source file.";

#[derive(Default, Clone)]
pub struct Opts {
    pub json: bool,
    pub release: bool,
    pub part: u32,
    pub dry_run: bool,
    pub repeat: usize,
    pub no_native: bool,
}

thread_local! {
    static LOG: RefCell<Option<(std::fs::File, String)>> = const { RefCell::new(None) };
}

fn open_log(cmd: &str) {
    let Ok(path) = std::env::var("LOCUS_LOG") else { return };
    if path.is_empty() {
        return;
    }
    match std::fs::OpenOptions::new().append(true).create(true).open(&path) {
        Ok(f) => LOG.with(|l| *l.borrow_mut() = Some((f, cmd.to_string()))),
        Err(e) => eprintln!("LOCUS_LOG: {e}"),
    }
}

/// Appends an event to the LOCUS_LOG file, if one is open.
pub fn log_event(m: &Json) {
    LOG.with(|l| {
        if let Some((f, cmd)) = l.borrow_mut().as_mut() {
            let mut line = m.clone();
            line.set("ts", utc_now());
            line.set("cmd", cmd.as_str());
            let _ = writeln!(f, "{line}");
        }
    });
}

/// The current UTC time in RFC 3339, to the second.
fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn parse_args(raw: &[String]) -> Result<(Opts, Vec<String>), String> {
    let mut o = Opts::default();
    let mut args = vec![];
    let mut i = 0;
    while i < raw.len() {
        let a = raw[i].as_str();
        match a {
            "--json" | "-json" => o.json = true,
            "--release" | "-release" => o.release = true,
            "--dry-run" | "-dry-run" => o.dry_run = true,
            "--no-native" | "-no-native" => o.no_native = true,
            "--repeat" | "-repeat" => {
                i += 1;
                let n = raw.get(i).ok_or("--repeat needs a count")?;
                match n.parse::<usize>() {
                    Ok(n) if n >= 1 => o.repeat = n,
                    _ => return Err(format!("--repeat needs a positive count, got \"{n}\"")),
                }
            }
            "--part" | "-part" => {
                i += 1;
                let n = raw.get(i).ok_or("--part needs 1 or 2")?;
                match n.parse::<u32>() {
                    Ok(n @ 1..=2) => o.part = n,
                    _ => return Err(format!("--part needs 1 or 2, got \"{n}\"")),
                }
            }
            _ if a.starts_with("--") => return Err(format!("unknown flag {a}")),
            _ => args.push(a.to_string()),
        }
        i += 1;
    }
    Ok((o, args))
}

pub fn emit(m: &Json) {
    println!("{m}");
}

fn main() {
    // Deep recursion through builtins (a lambda passed to map that recurses) runs on the native stack:
    // give it room. The size is a reservation, committed only as it is used.
    let child = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(real_main)
        .expect("spawn main thread");
    let code = child.join().unwrap_or(1);
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

fn real_main() -> i32 {
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() < 2 {
        eprintln!("{USAGE}");
        return 2;
    }
    let cmd = argv[1].as_str();
    let (o, args) = match parse_args(&argv[2..]) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    if matches!(cmd, "run" | "test" | "check") {
        open_log(cmd);
    }
    let code = match cmd {
        "run" => {
            if args.is_empty() || args.len() > 2 {
                eprintln!("usage: locus run <file.loc> [input-file]");
                return 2;
            }
            run_file(&args[0], args.get(1).map(|s| s.as_str()), &o)
        }
        "test" => args.iter().map(|f| test_file(f, &o)).max().unwrap_or(0),
        "check" => {
            let mut code = 0;
            for f in &args {
                if load(f, &o).is_none() {
                    code = 1;
                } else if !o.json {
                    println!("{f}: ok");
                }
            }
            code
        }
        "disasm" => {
            if args.len() != 1 {
                eprintln!("usage: locus disasm <file.loc>");
                return 2;
            }
            let Some(prog) = load(&args[0], &o) else { return 1 };
            for p in &prog.protos {
                println!("{} (regs {}, params {})", p.name, p.nregs, p.nparams);
                for (i, op) in p.code.iter().enumerate() {
                    println!("  {i:4} {:4}  {op:?}", p.lines[i]);
                }
            }
            0
        }
        "query" | "view" | "rename" => tools::command(cmd, &args, &o),
        "new" => new_day(&args),
        "builtins" => {
            let mut ns: Vec<&str> = builtins::public_names().collect();
            ns.sort();
            println!("{}", ns.join("\n"));
            0
        }
        "version" => {
            println!("locus {VERSION} (rust)");
            0
        }
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            0
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    };
    let mut inv = Json::obj();
    inv.set("kind", "invocation");
    inv.set("files", args.clone());
    inv.set("release", o.release);
    inv.set("exit", code as i64);
    log_event(&inv);
    code
}

/// Reads, parses and compiles a file, reporting any diagnostics.
fn load(file: &str, o: &Opts) -> Option<Program> {
    let src = match std::fs::read(file) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            let mut m = Json::obj();
            m.set("kind", "diagnostic");
            m.set("code", "E-IO");
            m.set("file", file);
            m.set("message", e.to_string());
            log_event(&m);
            if o.json {
                emit(&m);
            } else {
                eprintln!("{e}");
            }
            return None;
        }
    };
    let module = match parser::parse(file, &src) {
        Ok(m) => m,
        Err(d) => {
            report(&[d], o);
            return None;
        }
    };
    match compiler::compile(&module) {
        Ok(p) => Some(p),
        Err(ds) => {
            report(&ds, o);
            None
        }
    }
}

pub fn report(diags: &[Diag], o: &Opts) {
    for d in diags {
        let j = d.json();
        log_event(&j);
        if o.json {
            emit(&j);
        } else {
            eprintln!("{d}");
        }
    }
}

fn runtime_json(m: &mut Json, e: &RtErr) {
    m.set("code", e.code.as_str());
    m.set("message", e.msg.as_str());
    m.set("stack", e.stack.clone());
    if !e.extra.is_empty() {
        m.set("detail", e.extra.as_str());
    }
}

fn flush_out(vm: &mut Vm) {
    if !vm.out.is_empty() {
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(&vm.out);
        vm.out.clear();
    }
}

fn run_file(file: &str, input: Option<&str>, o: &Opts) -> i32 {
    let Some(prog) = load(file, o) else { return 1 };
    // The program lives until the process ends: the native tier's compiling thread may still read it.
    let prog: &'static Program = Box::leak(Box::new(prog));
    let mut vm = Vm::new(prog);
    vm.release = o.release;
    start_native(&mut vm, o, true);
    let code = run_prog(&mut vm, prog, file, input, o);
    native_stats(&vm);
    code
}

/// The native tier's budget for this command (see Vm::use_native), or None to stay in the VM: on by
/// default for `run --release`, off with --no-native or LOCUS_NATIVE=off, and for every function of run
/// and test with LOCUS_NATIVE=all.
fn native_budget(o: &Opts, run: bool) -> Option<i32> {
    match std::env::var("LOCUS_NATIVE").as_deref() {
        Ok("off") | Ok("0") => None,
        Ok("all") => Some(0),
        _ if run && o.release && !o.no_native => Some(
            std::env::var("LOCUS_NATIVE_BUDGET")
                .ok()
                .and_then(|b| b.parse().ok())
                .unwrap_or(NATIVE_BUDGET),
        ),
        _ => None,
    }
}

/// Loop iterations and calls (at 4 each) a function runs in the VM before it is compiled: enough that
/// a short run compiles nothing, as compiling costs about as much as running this much bytecode.
const NATIVE_BUDGET: i32 = 20000;

fn start_native(vm: &mut Vm<'static>, o: &Opts, run: bool) {
    if let Some(budget) = native_budget(o, run) {
        if std::env::var_os("LOCUS_NATIVE_STATS").is_some() {
            native::count_slow_paths();
        }
        // LOCUS_NATIVE=all compiles on this thread, so every function runs natively from its first call.
        let j = native::Jit::new(vm.prog, vm.release, budget == 0);
        vm.use_native(Box::new(j), budget);
    }
}

/// Ends a run's native tier: saves what it compiled for the next run (native_cache.rs), and prints
/// what it did with LOCUS_NATIVE_STATS.
fn native_stats(vm: &Vm) {
    if let Some(j) = &vm.jit {
        j.save();
    }
    if std::env::var_os("LOCUS_NATIVE_STATS").is_none() {
        return;
    }
    match &vm.jit {
        None => eprintln!("native: off"),
        Some(j) => {
            let j = j.stats.lock().unwrap();
            let mut m = format!(
                "native: compiled {} of {} functions in {:.2} ms",
                j.compiled.len(),
                vm.prog.protos.len(),
                j.secs * 1000.0
            );
            if !j.compiled.is_empty() {
                m.push_str(&format!(": {}", j.compiled.join(", ")));
            }
            if !j.cached.is_empty() {
                m.push_str(&format!("; {} from the cache: {}", j.cached.len(), j.cached.join(", ")));
            }
            if !j.refused.is_empty() {
                m.push_str(&format!("; not compiled: {}", j.refused.join(", ")));
            }
            eprintln!("{m}");
            for s in native::slow_paths(vm.prog) {
                eprintln!("  slow path: {s}");
            }
        }
    }
}

fn run_prog(vm: &mut Vm, prog: &Program, file: &str, input: Option<&str>, o: &Opts) -> i32 {
    if prog.defs.contains_key("main") {
        let r = vm.call_name("main", vec![]);
        flush_out(vm);
        if let Err(e) = r {
            let mut m = Json::obj();
            m.set("kind", "error");
            m.set("file", file);
            m.set("def", "main");
            runtime_json(&mut m, &e);
            log_event(&m);
            if o.json {
                emit(&m);
            } else {
                eprintln!("{e}");
            }
            return 1;
        }
        return 0;
    }
    let input_path = match input {
        Some(i) => i.to_string(),
        None => {
            let p = Path::new(file);
            let stem = p
                .file_stem()
                .map_or(String::new(), |s| s.to_string_lossy().into_owned());
            let dir = p.parent().unwrap_or(Path::new(""));
            dir.join(format!("{stem}_input.txt")).to_string_lossy().into_owned()
        }
    };
    let data = match std::fs::read(&input_path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            eprintln!("cannot read input: open {input_path}: {e}");
            return 1;
        }
    };
    let input = Value::string(data);
    let mut ran = false;
    for (i, name) in ["part1", "part2"].iter().enumerate() {
        if o.part != 0 && o.part as usize != i + 1 {
            continue;
        }
        if !prog.defs.contains_key(*name) {
            continue;
        }
        ran = true;
        let mut times = vec![];
        let mut res = Ok(Value::Unit);
        for _ in 0..o.repeat.max(1) {
            let start = Instant::now();
            res = vm.call_name(name, vec![input.clone()]);
            times.push(start.elapsed().as_secs_f64() * 1000.0);
            if res.is_err() {
                break;
            }
        }
        flush_out(vm);
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let ms = times[times.len() / 2];
        match res {
            Err(e) => {
                let mut m = Json::obj();
                m.set("kind", "error");
                m.set("file", file);
                m.set("def", *name);
                runtime_json(&mut m, &e);
                log_event(&m);
                if o.json {
                    emit(&m);
                } else {
                    eprintln!("{name}: {e}");
                }
                return 1;
            }
            Ok(v) => {
                if o.json {
                    let mut m = Json::obj();
                    m.set("kind", "answer");
                    m.set("part", (i + 1) as i64);
                    m.set("value", display(prog, &v));
                    m.set("ms", ms);
                    emit(&m);
                } else {
                    print!("{name}: {}", display(prog, &v));
                    let _ = std::io::stdout().flush();
                    eprint!("   ({ms:.3} ms)");
                    println!();
                }
            }
        }
    }
    if !ran {
        eprintln!("nothing to run: define main(), part1(input: Text) or part2(input: Text)");
        return 1;
    }
    0
}

fn test_file(file: &str, o: &Opts) -> i32 {
    let Some(prog) = load(file, o) else { return 1 };
    let prog: &'static Program = Box::leak(Box::new(prog));
    let mut vm = Vm::new(prog);
    vm.release = o.release;
    start_native(&mut vm, o, false);
    let mut failed = 0;
    for t in &prog.tests {
        let start = Instant::now();
        let res = vm.run_test(t);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        flush_out(&mut vm);
        let mut m = Json::obj();
        m.set("kind", "test");
        m.set("file", file);
        m.set("test", t.name.as_str());
        m.set("ms", ms);
        let status = match &res {
            Err(e) => {
                runtime_json(&mut m, e);
                "error"
            }
            Ok(false) => {
                if !vm.last_test_eq.is_empty() {
                    m.set("detail", vm.last_test_eq.as_str());
                }
                "fail"
            }
            Ok(true) => "pass",
        };
        m.set("status", status);
        if status != "pass" {
            failed += 1;
            log_event(&m);
        }
        if o.json {
            emit(&m);
            continue;
        }
        match &res {
            Err(e) => println!(
                "FAIL {} ({ms:.3} ms)\n  {}",
                t.name,
                e.to_string().replace('\n', "\n  ")
            ),
            Ok(false) => {
                println!("FAIL {} ({ms:.3} ms)", t.name);
                if !vm.last_test_eq.is_empty() {
                    println!("  {}", vm.last_test_eq.replace('\n', "\n  "));
                }
            }
            Ok(true) => println!("ok   {} ({ms:.3} ms)", t.name),
        }
    }
    let n = prog.tests.len();
    let mut s = Json::obj();
    s.set("kind", "summary");
    s.set("file", file);
    s.set("passed", (n - failed) as i64);
    s.set("failed", failed as i64);
    log_event(&s);
    if o.json {
        emit(&s);
    } else {
        println!("{file}: {} passed, {failed} failed", n - failed);
    }
    native_stats(&vm);
    if failed > 0 { 1 } else { 0 }
}

const DAY_TEMPLATE: &str = "namespace day{DD}

// Paste the puzzle's example input here.
const example = \"\"\"
\"\"\"

def part1(input: Text) -> Int
  why \"Advent of Code{YEAR} day {N}, part 1.\"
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
";

/// The AoC year a folder path names (the "2025" of `AoC2025\locus`): the first run of exactly four
/// digits starting "20" in the deepest path component that has one.
fn year_in(path: &str) -> Option<String> {
    for part in path.split(['/', '\\']).rev() {
        let b = part.as_bytes();
        let mut j = 0;
        while j < b.len() {
            if !b[j].is_ascii_digit() {
                j += 1;
                continue;
            }
            let mut k = j;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            if k - j == 4 && b[j] == b'2' && b[j + 1] == b'0' {
                return Some(part[j..k].to_string());
            }
            j = k;
        }
    }
    None
}

fn new_day(args: &[String]) -> i32 {
    if args.is_empty() || args.len() > 2 {
        eprintln!("usage: locus new <day> [dir]");
        return 2;
    }
    let n: u32 = match args[0].parse() {
        Ok(n @ 1..=25) => n,
        _ => {
            eprintln!("day must be a number from 1 to 25");
            return 2;
        }
    };
    let root = args.get(1).map_or(".", |s| s.as_str());
    let dd = format!("{n:02}");
    let dir = Path::new(root).join(format!("day{dd}"));
    let path = dir.join(format!("day{dd}.loc"));
    if path.exists() {
        eprintln!("{} already exists", path.display());
        return 1;
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("{e}");
        return 1;
    }
    let year = std::path::absolute(&dir)
        .ok()
        .and_then(|p| year_in(&p.to_string_lossy()));
    let year = year.map_or(String::new(), |y| format!(" {y}"));
    let text = DAY_TEMPLATE
        .replace("{DD}", &dd)
        .replace("{N}", &n.to_string())
        .replace("{YEAR}", &year);
    if let Err(e) = std::fs::write(&path, text) {
        eprintln!("{e}");
        return 1;
    }
    println!("created {}", path.display());
    println!(
        "put your puzzle input in {}",
        dir.join(format!("day{dd}_input.txt")).display()
    );
    0
}
