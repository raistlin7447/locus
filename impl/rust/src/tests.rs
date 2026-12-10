//! The crate's own checks: builtin signatures, the conformance programs run in-process (as
//! scripts/conformance.ps1 runs them through the binary), and a rename of every symbol of every
//! conformance program and back, which must pass its tests in between and restore the original bytes.
//! `LOCUS_EXTRA` (directories, `;`-separated) adds programs, such as the AoC solutions.

use std::path::{Path, PathBuf};

use crate::Opts;
use crate::builtins;
use crate::compiler;
use crate::parser;
use crate::sigs::{SigCache, is_custom, sig_src};
use crate::vm::Vm;

const SUITE: &str = "../../tests/conformance";

fn locs(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(locs(&p));
        } else if p.extension().is_some_and(|x| x == "loc") {
            out.push(p);
        }
    }
    out.sort();
    out
}

fn extra() -> Vec<PathBuf> {
    std::env::var("LOCUS_EXTRA")
        .unwrap_or_default()
        .split(';')
        .filter(|s| !s.is_empty())
        .flat_map(|d| locs(Path::new(d)))
        .collect()
}

/// Compile codes, or the runtime codes of failing tests (empty when every test passes), and the fixes.
/// The codes of a file's diagnostics, or of its tests' runtime errors (`fail name` for a false test), their
/// fixes, the diagnostics' or errors' messages, and the number of tests.
fn run_file(path: &Path, release: bool) -> (Vec<String>, Vec<String>, Vec<String>, usize) {
    let file = path.to_string_lossy().into_owned();
    let src = std::fs::read_to_string(path).unwrap();
    let m = match parser::parse(&file, &src) {
        Ok(m) => m,
        Err(d) => return (vec![d.code], vec![d.fix], vec![d.msg], 0),
    };
    let prog = match compiler::compile(&m) {
        Ok(p) => p,
        Err(ds) => {
            return (
                ds.iter().map(|d| d.code.clone()).collect(),
                ds.iter().map(|d| d.fix.clone()).collect(),
                ds.into_iter().map(|d| d.msg).collect(),
                0,
            );
        }
    };
    let mut vm = Vm::new(&prog);
    vm.release = release;
    vm.max_depth = 100_000;
    let (mut codes, mut msgs) = (vec![], vec![]);
    for t in &prog.tests {
        match vm.run_test(t) {
            Ok(true) => {}
            Ok(false) => codes.push(format!("fail {}", t.name)),
            Err(e) => {
                assert!(
                    !e.stack.is_empty(),
                    "{file}: runtime error {} has no call stack",
                    e.code
                );
                codes.push(e.code.clone());
                msgs.push(e.msg.clone());
            }
        }
    }
    (codes, vec![], msgs, prog.tests.len())
}

fn header_flags(src: &str, line: usize) -> bool {
    src.lines()
        .nth(line)
        .is_some_and(|l| l.starts_with("// flags:") && l.contains("--release"))
}

/// The VM writes scalars and short-Text Somes as raw words (`Value::set_words`), which needs these tags.
#[test]
fn value_tags() {
    use crate::value::*;
    let tag = |v: &Value| unsafe { *(v as *const Value as *const u8) };
    assert_eq!(tag(&Value::Bool(true)), TAG_BOOL);
    assert_eq!(tag(&Value::Int(1)), TAG_INT);
    assert_eq!(tag(&Value::Float(1.0)), TAG_FLOAT);
    assert_eq!(tag(&Value::some(Value::ascii(b'a'))), TAG_SOME_S);
    let mut v = Value::Unit;
    v.set_int(-7);
    assert!(matches!(v, Value::Int(-7)));
    v.set_bool(true);
    assert!(matches!(v, Value::Bool(true)));
    v.set_float(2.5);
    assert!(matches!(v, Value::Float(f) if f == 2.5));
    v.set_ascii(b'z');
    assert!(equal(&v, &Value::ascii(b'z')));
    assert!(v.set_some_stext(&Value::ascii(b'q')));
    assert!(equal(&v, &Value::some(Value::ascii(b'q'))));
}

#[test]
fn builtin_signatures_parse() {
    let mut c = SigCache::default();
    for name in builtins::public_names() {
        assert!(
            !sig_src(name).is_empty() || is_custom(name),
            "builtin {name} has no signature"
        );
        let _ = c.get(name);
    }
}

#[test]
fn conformance_pass() {
    let mut files = locs(&Path::new(SUITE).join("pass"));
    assert!(!files.is_empty(), "no conformance files found");
    files.extend(extra());
    for f in files {
        let src = std::fs::read_to_string(&f).unwrap();
        let (codes, _, _, _) = run_file(&f, header_flags(&src, 0));
        assert!(codes.is_empty(), "{}: {codes:?}", f.display());
    }
}

#[test]
fn conformance_fail() {
    let files = locs(&Path::new(SUITE).join("fail"));
    assert!(!files.is_empty(), "no conformance files found");
    for f in files {
        let src = std::fs::read_to_string(&f).unwrap();
        let want = src
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("// expect: "))
            .unwrap()
            .trim()
            .to_string();
        let (codes, fixes, msgs, _) = run_file(&f, header_flags(&src, 1));
        assert!(codes.contains(&want), "{}: want {want}, got {codes:?}", f.display());
        for l in src.lines().take(20) {
            if let Some(fx) = l.strip_prefix("// fix: ") {
                assert!(
                    fixes.iter().any(|g| g.contains(fx.trim_end())),
                    "{}: no fix contains {fx:?}: {fixes:?}",
                    f.display()
                );
            }
            if let Some(ms) = l.strip_prefix("// message: ") {
                assert!(
                    msgs.iter().any(|g| g == ms.trim_end_matches('\r')),
                    "{}: no message is {ms:?}: {msgs:?}",
                    f.display()
                );
            }
        }
    }
}

fn mentioned_in_text(src: &str, word: &str) -> bool {
    let src = crate::lexer::strip_bom(src);
    let Ok(toks) = crate::lexer::lex("x", src) else {
        return true;
    };
    toks.iter().filter(|t| t.kind == crate::lexer::TokKind::Text).any(|t| {
        src[t.off..t.end]
            .split(|c: char| !(c == '_' || c.is_ascii_alphanumeric()))
            .any(|w| w == word)
    })
}

/// Renames every symbol of every program to a fresh name and back. The renamed program must pass its
/// tests, and renaming back must give the original bytes.
#[test]
fn rename_round_trip() {
    let mut files = locs(&Path::new(SUITE).join("pass"));
    files.extend(locs(&Path::new(SUITE).join("tools")));
    files.extend(extra());
    let tmp = std::env::temp_dir().join(format!("locus-rename-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let o = Opts::default();
    for f in files {
        let orig = std::fs::read(&f).unwrap();
        let copy = tmp.join(f.file_name().unwrap());
        std::fs::write(&copy, &orig).unwrap();
        let cs = copy.to_string_lossy().into_owned();
        let release = header_flags(&String::from_utf8_lossy(&orig), 0);
        for name in crate::tools::declared_names(&cs) {
            if builtins::public(&name).is_some() {
                continue; // rename refuses a name that would hide a builtin, so it cannot rename back
            }
            let (short, prefix) = match name.split_once('.') {
                Some((t, fd)) => (fd.to_string(), format!("{t}.")),
                None => (name.clone(), String::new()),
            };
            let fresh = if short.starts_with(|c: char| c.is_ascii_uppercase()) {
                format!("{short}Zq")
            } else {
                format!("{short}_zq")
            };
            let args = |a: &str, b: &str| vec![a.to_string(), b.to_string(), cs.clone()];
            let code = crate::tools::command("rename", &args(&name, &fresh), &o);
            assert_eq!(code, 0, "{}: rename {name} {fresh}", f.display());
            // A text literal that spells the name may be compared with show() output, which changes.
            if !mentioned_in_text(&String::from_utf8_lossy(&orig), &short) {
                let (codes, _, _, _) = run_file(&copy, release);
                assert!(
                    codes.is_empty(),
                    "{}: after renaming {name} to {fresh}: {codes:?}",
                    f.display()
                );
            }
            let code = crate::tools::command("rename", &args(&format!("{prefix}{fresh}"), &short), &o);
            assert_eq!(code, 0, "{}: rename {fresh} back to {short}", f.display());
            assert!(
                std::fs::read(&copy).unwrap() == orig,
                "{}: renaming {name} and back changed the file",
                f.display()
            );
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
