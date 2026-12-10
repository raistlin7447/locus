//! Native code saved by one run and loaded by the next (DESIGN.md "Native code cache").
//!
//! A run of the native tier saves the functions it compiled, as their bytes and relocations, in a file
//! named by a cheap hash of this binary and the program's shape (`name`), which holds a hash of
//! everything the code depends on: the program's bytecode, the CPU features Cranelift compiled for and
//! the value layout (`fingerprint`). The next run of the same program links them before its first call,
//! so they run natively from the start. A missing, stale or damaged file is a miss: the run compiles as
//! if there were none. Nothing here ever fails a run.

use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as _;
use std::hash::Hasher;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::bytecode::Program;
use crate::value::Value;

/// The file format; a new one changes this.
const MAGIC: &[u8; 8] = b"LOCUSNC1";
/// The cache's size cap: past it, a save deletes the least recently used files down to three quarters.
const CAP: u64 = 64 << 20;

/// What a relocation's 8 bytes hold, plus its addend.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// An address in this binary, as an offset from the anchor function (`native::anchor`): the
    /// binary moves as a whole, so the offset is the same in every run of it.
    Image,
    /// The run's table of native code (`Jit::table`).
    Table,
    /// The Rc of constant idx of proto pid.
    Const,
}

/// The 8 bytes at off hold the address of target plus addend.
#[derive(Clone, Copy, Debug)]
pub struct Rel {
    pub off: u32,
    pub target: Target,
    pub pid: u32,
    pub idx: u32,
    pub addend: i64,
}

/// A compiled function: its code, with zeros where its relocations go.
pub struct Code {
    pub pid: u32,
    pub bytes: Vec<u8>,
    pub relocs: Vec<Rel>,
}

/// One program's cache file: what compiled, and what cannot.
#[derive(Default)]
pub struct Entry {
    pub funcs: Vec<Code>,
    pub refused: Vec<u32>,
}

/// The cache's directory: LOCUS_CACHE names one, `off` turns the cache off, and by default it is the
/// user's local cache directory (`%LOCALAPPDATA%\locus\cache`, `$XDG_CACHE_HOME/locus`, ...).
pub fn dir() -> Option<PathBuf> {
    match std::env::var_os("LOCUS_CACHE") {
        Some(v) if v == "off" || v == "0" => None,
        Some(v) if !v.is_empty() => Some(PathBuf::from(v)),
        _ => default_dir(),
    }
}

fn default_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        return env("LOCALAPPDATA").map(|d| d.join("locus").join("cache"));
    }
    if cfg!(target_os = "macos") {
        return env("HOME").map(|d| d.join("Library/Caches/locus"));
    }
    env("XDG_CACHE_HOME")
        .or_else(|| env("HOME").map(|h| h.join(".cache")))
        .map(|d| d.join("locus"))
}

/// Feeds formatted text to a hasher.
struct HashW<'a>(&'a mut DefaultHasher);

impl std::fmt::Write for HashW<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

/// The name of prog's cache file: a hash of this binary's path, --release and the program's shape,
/// cheap enough for every run (most runs have no file).
pub fn name(prog: &Program, release: bool) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(MAGIC);
    h.write(env!("CARGO_PKG_VERSION").as_bytes());
    if let Ok(exe) = std::env::current_exe() {
        h.write(exe.to_string_lossy().as_bytes());
    }
    h.write_u8(release as u8);
    for p in &prog.protos {
        h.write(p.name.as_bytes());
        for n in [p.nregs as usize, p.nparams as usize, p.code.len(), p.consts.len()] {
            h.write_usize(n);
        }
    }
    h.finish()
}

/// A hash of everything compiled code depends on: this binary, prog's bytecode (all the native tier
/// reads to compile it) and machine (the target's features and the value layout); None for a program
/// with a constant it cannot hash. It touches no reference count, so the compiling thread may run it.
pub fn fingerprint(prog: &Program, machine: &str) -> Option<u64> {
    let mut h = DefaultHasher::new();
    // This binary's size and modification time (a rebuild changes them).
    if let Some(m) = std::env::current_exe().ok().and_then(|e| std::fs::metadata(e).ok()) {
        h.write_u64(m.len());
        if let Ok(t) = m.modified() {
            h.write_u128(t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos());
        }
    }
    h.write(machine.as_bytes());
    let mut w = HashW(&mut h);
    for p in &prog.protos {
        let _ = write!(
            w,
            "\x01{}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{}|{}|{:?}",
            p.name,
            p.nregs,
            p.nparams,
            p.is_def,
            p.code,
            p.lines,
            p.text_pats,
            p.switches,
            p.muts,
            p.withs,
            p.dst_kinds,
            p.fails,
            p.prov_ret,
            p.prov_pass.len(),
            p.prov_sites.len(),
            p.param_kinds,
        );
        for c in &p.consts {
            let bits = super::bits_ref(c);
            let _ = match c {
                Value::Text(t) => write!(w, "\x02{}:{:?}", bits.lo, t.s),
                Value::Frac(f) => write!(w, "\x02{}:{:?}", bits.lo, **f),
                // A constant literal (a List, record or constructor built once): its literal text, and
                // its structural hash, which also covers each Float's exact bits.
                _ if c.holds_rc() => {
                    write!(
                        w,
                        "\x02{}:{}:{}",
                        bits.lo,
                        crate::value::show(prog, c),
                        crate::value::key_hash(c)
                    )
                }
                _ => write!(w, "\x02{}:{}", bits.lo, bits.hi),
            };
        }
    }
    let _ = write!(w, "\x03{:?}{:?}{:?}", prog.ctors, prog.globals, prog.field_pos);
    Some(h.finish())
}

fn path(dir: &Path, name: u64) -> PathBuf {
    dir.join(format!("{name:016x}.lnc"))
}

fn checksum(b: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(b);
    h.finish()
}

/// The cache file called name, if there is one.
pub fn read(dir: &Path, name: u64) -> Option<Vec<u8>> {
    std::fs::read(path(dir, name)).ok()
}

/// The entry in file b, read from the file called name, or None when it is not whole or not for
/// fingerprint fp.
pub fn load(dir: &Path, name: u64, b: &[u8], fp: u64) -> Option<Entry> {
    let e = parse(b, name, fp)?;
    touch(&path(dir, name));
    Some(e)
}

/// Marks a file used, for the size cap's least-recently-used order (at most once an hour).
fn touch(p: &Path) {
    let now = SystemTime::now();
    let old = std::fs::metadata(p).and_then(|m| m.modified()).map_or(true, |t| {
        now.duration_since(t).unwrap_or_default() > Duration::from_secs(3600)
    });
    if old && let Ok(f) = std::fs::File::options().write(true).open(p) {
        let _ = f.set_modified(now);
    }
}

struct Rd<'a>(&'a [u8]);

impl Rd<'_> {
    fn bytes(&mut self, n: usize) -> Option<&[u8]> {
        if n > self.0.len() {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }
}

fn parse(b: &[u8], name: u64, fp: u64) -> Option<Entry> {
    let (body, sum) = b.split_at(b.len().checked_sub(8)?);
    if checksum(body) != u64::from_le_bytes(sum.try_into().ok()?) {
        return None;
    }
    let mut r = Rd(body);
    if r.bytes(8)? != MAGIC || r.u64()? != name || r.u64()? != fp {
        return None;
    }
    let (nf, nr) = (r.u32()?, r.u32()?);
    let mut e = Entry::default();
    for _ in 0..nr {
        e.refused.push(r.u32()?);
    }
    for _ in 0..nf {
        let (pid, len, nrel) = (r.u32()?, r.u32()?, r.u32()?);
        let bytes = r.bytes(len as usize)?.to_vec();
        let mut relocs = vec![];
        for _ in 0..nrel {
            let off = r.u32()?;
            let target = match r.u32()? {
                0 => Target::Image,
                1 => Target::Table,
                2 => Target::Const,
                _ => return None,
            };
            let (pid, idx, addend) = (r.u32()?, r.u32()?, r.u64()? as i64);
            if off as usize + 8 > bytes.len() {
                return None;
            }
            relocs.push(Rel {
                off,
                target,
                pid,
                idx,
                addend,
            });
        }
        e.funcs.push(Code { pid, bytes, relocs });
    }
    r.0.is_empty().then_some(e)
}

fn serialize(e: &Entry, name: u64, fp: u64) -> Vec<u8> {
    let mut b = MAGIC.to_vec();
    b.extend(name.to_le_bytes());
    b.extend(fp.to_le_bytes());
    b.extend((e.funcs.len() as u32).to_le_bytes());
    b.extend((e.refused.len() as u32).to_le_bytes());
    for &p in &e.refused {
        b.extend(p.to_le_bytes());
    }
    for f in &e.funcs {
        for n in [f.pid, f.bytes.len() as u32, f.relocs.len() as u32] {
            b.extend(n.to_le_bytes());
        }
        b.extend(&f.bytes);
        for r in &f.relocs {
            for n in [r.off, r.target as u32, r.pid, r.idx] {
                b.extend(n.to_le_bytes());
            }
            b.extend(r.addend.to_le_bytes());
        }
    }
    let sum = checksum(&b);
    b.extend(sum.to_le_bytes());
    b
}

/// Writes e as the file called name, in place: a run that reads it half written, or two runs writing
/// it at once, give a file whose checksum fails, which is a miss (writing a temporary file and renaming
/// it cost a run 0.3 ms more). A new file (fresh) may take the cache over its cap, so then this also
/// prunes. Errors are ignored: the next run compiles again.
pub fn save(dir: &Path, name: u64, fp: u64, e: &Entry, fresh: bool) {
    let p = path(dir, name);
    let b = serialize(e, name, fp);
    let write = || std::fs::File::create(&p).and_then(|mut f| f.write_all(&b));
    let r = match write() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir_all(dir).and_then(|_| write()),
        r => r,
    };
    if r.is_err() {
        let _ = std::fs::remove_file(&p);
    } else if fresh {
        prune(dir);
    }
}

/// Deletes the least recently used files while the cache is over its cap.
fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files = vec![];
    let mut total = 0;
    for d in rd.flatten() {
        let p = d.path();
        let Ok(m) = d.metadata() else { continue };
        if p.extension().is_some_and(|x| x == "lnc") {
            total += m.len();
            files.push((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), p));
        }
    }
    if total <= CAP {
        return;
    }
    files.sort();
    for (_, n, p) in files {
        if total <= CAP / 4 * 3 {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= n;
        }
    }
}
