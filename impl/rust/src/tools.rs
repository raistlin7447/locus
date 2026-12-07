//! `locus query`, `locus view` and `locus rename` (spec/CLI.md), from the checker's resolved references.
//! Each file is its own program: Locus has no imports yet.

use std::collections::{HashMap, HashSet};

use crate::ast::Module;
use crate::builtins;
use crate::compiler::{self, Ref, Sym, SymKind, closest, is_pascal, is_snake, uses};
use crate::diag::{Diag, Json, Pos, span};
use crate::lexer::{self, Comment, TokKind, Token, is_keyword};
use crate::sigs::sig_src;
use crate::types::is_builtin_type;
use crate::{Opts, emit};

#[derive(Clone, Copy, Debug)]
enum Owner {
    Def(usize),
    Type(usize),
    Const(usize),
    Test(usize),
}

/// Where a symbol is declared. Sites are the positions that spell its name.
#[derive(Clone, Debug)]
struct Decl {
    pos: Pos,
    sites: Vec<Pos>,
    owner: Owner,
}

/// One file's program with its declarations and resolved references.
struct Analysis {
    file: String,
    /// The source as lexed: without a byte-order mark.
    src: String,
    bom: bool,
    m: Module,
    refs: Vec<Ref>,
    decls: HashMap<Sym, Decl>,
    order: Vec<Sym>,
    toks: Vec<Token>,
    comments: Vec<Comment>,
    const_ty: HashMap<String, String>,
    line_off: Vec<usize>,
}

/// Parses and checks a file and indexes it, or returns the diagnostics when it does not compile.
fn analyze(file: &str, src: &str) -> Result<Analysis, Vec<Diag>> {
    let bom = src.starts_with('\u{feff}');
    let src = lexer::strip_bom(src).to_string();
    let (toks, comments) = lexer::lex_all(file, &src).map_err(|d| vec![d])?;
    let m = crate::parser::parse(file, &src).map_err(|d| vec![d])?;
    let (refs, const_ty) = {
        let c = compiler::analyze(&m);
        if !c.diags.is_empty() {
            return Err(c.diags);
        }
        let const_ty = c.const_ty.iter().map(|(k, t)| (k.clone(), c.ty.show(*t))).collect();
        (dedup_refs(c.refs), const_ty)
    };
    let mut line_off = vec![0];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            line_off.push(i + 1);
        }
    }
    let mut ix = Analysis {
        file: file.to_string(),
        src,
        bom,
        m,
        refs,
        decls: HashMap::new(),
        order: vec![],
        toks,
        comments,
        const_ty,
        line_off,
    };
    ix.collect_decls();
    Ok(ix)
}

/// Drops repeats (a pending check can resolve a field twice) and sorts by position.
fn dedup_refs(refs: Vec<Ref>) -> Vec<Ref> {
    let mut seen = HashSet::new();
    let mut out: Vec<Ref> = refs.into_iter().filter(|r| seen.insert(r.clone())).collect();
    out.sort_by_key(|r| r.pos);
    out
}

fn sym_text(s: &Sym) -> String {
    format!("{} {}", s.kind.as_str(), s.name)
}

impl Analysis {
    fn add(&mut self, s: Sym, d: Decl) {
        if let Some(old) = self.decls.get_mut(&s) {
            old.sites.extend(d.sites);
            return;
        }
        self.decls.insert(s.clone(), d);
        self.order.push(s);
    }

    fn collect_decls(&mut self) {
        let m = std::mem::take(&mut self.m);
        for (i, d) in m.defs.iter().enumerate() {
            let decl = Decl {
                pos: d.pos,
                sites: vec![d.name_pos, d.end_pos],
                owner: Owner::Def(i),
            };
            self.add(Sym::new(SymKind::Def, &d.name), decl);
        }
        for (i, td) in m.types.iter().enumerate() {
            let decl = Decl {
                pos: td.pos,
                sites: vec![td.name_pos, td.end_pos],
                owner: Owner::Type(i),
            };
            self.add(Sym::new(SymKind::Type, &td.name), decl.clone());
            if !td.is_union {
                self.add(Sym::new(SymKind::Ctor, &td.name), decl);
            }
            let mut fields = td.fields.clone();
            for cd in &td.ctors {
                self.add(
                    Sym::new(SymKind::Ctor, &cd.name),
                    Decl {
                        pos: td.pos,
                        sites: vec![cd.pos],
                        owner: Owner::Type(i),
                    },
                );
                fields.extend(cd.fields.iter().cloned());
            }
            for f in &fields {
                if !f.name.is_empty() {
                    self.add(
                        Sym::field(&td.name, &f.name),
                        Decl {
                            pos: td.pos,
                            sites: vec![f.pos],
                            owner: Owner::Type(i),
                        },
                    );
                }
            }
        }
        for (i, k) in m.consts.iter().enumerate() {
            self.add(
                Sym::new(SymKind::Const, &k.name),
                Decl {
                    pos: k.pos,
                    sites: vec![k.name_pos],
                    owner: Owner::Const(i),
                },
            );
        }
        for (i, t) in m.tests.iter().enumerate() {
            self.add(
                Sym::new(SymKind::Test, &t.name),
                Decl {
                    pos: t.pos,
                    sites: vec![t.name_pos, t.end_pos],
                    owner: Owner::Test(i),
                },
            );
        }
        self.m = m;
        let decls = &self.decls;
        self.order.sort_by_key(|s| decls[s].pos);
    }

    /// The byte offset of a position in src.
    fn offset(&self, p: Pos) -> usize {
        if p.line < 1 || p.line as usize > self.line_off.len() {
            return self.src.len();
        }
        (self.line_off[p.line as usize - 1] + p.col as usize - 1).min(self.src.len())
    }

    /// The declared symbols a query names: `Type.field` for a field, otherwise every def, const, type,
    /// constructor and test with that name. A name that is only a builtin is a builtin.
    fn lookup(&self, name: &str) -> Vec<Sym> {
        let mut out = vec![];
        if name.contains('.') {
            let s = Sym::new(SymKind::Field, name);
            if self.decls.contains_key(&s) {
                out.push(s);
            }
            return out;
        }
        for k in [
            SymKind::Def,
            SymKind::Const,
            SymKind::Type,
            SymKind::Ctor,
            SymKind::Test,
        ] {
            let s = Sym::new(k, name);
            if self.decls.contains_key(&s) {
                out.push(s);
            }
        }
        if out.is_empty() && builtins::public(name).is_some() {
            out.push(Sym::new(SymKind::Builtin, name));
        }
        out
    }

    /// The definition a symbol belongs to in the dependency graph: a constructor or field belongs to its
    /// type.
    fn owner(&self, s: &Sym) -> Sym {
        if matches!(s.kind, SymKind::Ctor | SymKind::Field)
            && let Some(d) = self.decls.get(s)
            && let Owner::Type(i) = d.owner
        {
            return Sym::new(SymKind::Type, &self.m.types[i].name);
        }
        s.clone()
    }

    /// The text of a declaration, from its leading `//` comment lines to its terminator.
    fn source(&self, d: &Decl) -> String {
        let start = self.leading_comments(d.pos);
        let end = match d.owner {
            Owner::Def(i) => self.offset(self.m.defs[i].end_pos) + self.m.defs[i].name.len(),
            Owner::Type(i) => self.offset(self.m.types[i].end_pos) + self.m.types[i].name.len(),
            Owner::Test(i) => self.offset(self.m.tests[i].end_pos) + self.m.tests[i].name.len(),
            Owner::Const(i) => self.token_end_after(self.m.consts[i].x.pos),
        };
        self.src[start..end.min(self.src.len())].to_string()
    }

    /// A def's text up to `body` with its leading comment; for anything else, source.
    fn header(&self, d: &Decl) -> String {
        let Owner::Def(i) = d.owner else { return self.source(d) };
        let s = &self.src[self.leading_comments(d.pos)..self.offset(self.m.defs[i].body_pos)];
        s.trim_end_matches([' ', '\t', '\r', '\n']).to_string()
    }

    /// The offset where the run of whole-line comments just above p begins, or p's line.
    fn leading_comments(&self, p: Pos) -> usize {
        let mut line = p.line as usize;
        while line > 1 {
            let prev = &self.src[self.line_off[line - 2]..self.line_off[line - 1] - 1];
            if !prev.trim().starts_with("//") {
                break;
            }
            line -= 1;
        }
        self.line_off[line - 1]
    }

    /// The end offset of an expression's last token: the token before the first that starts a new
    /// top-level declaration after it.
    fn token_end_after(&self, p: Pos) -> usize {
        let start = self.offset(p);
        let mut end = start;
        for t in &self.toks {
            if t.off < start {
                continue;
            }
            if t.kind == TokKind::Eof
                || t.off > start
                    && t.nl
                    && t.kind == TokKind::Keyword
                    && matches!(t.text.as_str(), "def" | "type" | "const" | "test" | "private")
            {
                break;
            }
            end = t.end;
        }
        end
    }

    fn pos_of(&self, off: usize) -> Pos {
        let line = self.line_off.partition_point(|&o| o <= off);
        Pos::new(line as u32, (off - self.line_off[line - 1] + 1) as u32)
    }

    /// The text of a 1-based line, trimmed.
    fn line(&self, n: u32) -> String {
        let n = n as usize;
        if n < 1 || n > self.line_off.len() {
            return String::new();
        }
        let end = if n < self.line_off.len() {
            self.line_off[n] - 1
        } else {
            self.src.len()
        };
        self.src[self.line_off[n - 1]..end].trim().to_string()
    }

    fn def_effects(&self, s: &Sym) -> Vec<String> {
        match self.decls.get(s).map(|d| d.owner) {
            Some(Owner::Def(i)) => self.m.defs[i].effects.clone(),
            _ => vec![],
        }
    }
}

fn builtin_effect(name: &str) -> &'static str {
    builtins::public(name).map_or("", |b| b.effect)
}

/// A builtin's typed signatures, such as `length(Text) -> Int`.
fn builtin_signatures(name: &str) -> Vec<String> {
    let mut out: Vec<String> = sig_src(name).iter().map(|s| format!("{name}{}", s.trim())).collect();
    let custom = match name {
        "flat_map" => "(Seq[T], Fn(T) -> Seq[U]) -> List[U]",
        "flatten" => "(Seq[Seq[T]]) -> List[T]",
        "transpose" => "(Seq[Seq[T]]) -> List[List[T]]",
        _ => "",
    };
    if !custom.is_empty() {
        out.push(format!("{name}{custom}"));
    }
    out
}

struct Env<'o> {
    o: &'o Opts,
}

impl Env<'_> {
    fn fail(&self, code: &str, file: &str, pos: Pos, fix: &str, msg: String) -> i32 {
        self.diags(&[Diag::new(code, file, pos, msg).with_fix(fix)]);
        1
    }

    fn diags(&self, ds: &[Diag]) {
        for d in ds {
            if self.o.json {
                emit(&d.json());
            } else {
                eprintln!("{d}");
            }
        }
    }

    /// Analyzes every file; reports diagnostics and returns None if any does not compile.
    fn load(&self, files: &[String]) -> Option<Vec<Analysis>> {
        let mut out = vec![];
        let mut ok = true;
        for f in files {
            let src = match std::fs::read(f) {
                Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                Err(e) => {
                    self.diags(&[Diag::new("E-IO", f, Pos::default(), e.to_string())]);
                    ok = false;
                    continue;
                }
            };
            match analyze(f, &src) {
                Ok(ix) => out.push(ix),
                Err(ds) => {
                    self.diags(&ds);
                    ok = false;
                }
            }
        }
        if ok { Some(out) } else { None }
    }

    /// Reports a name no file declares, suggesting a field's full name or the nearest declared name.
    fn unknown(&self, ixs: &[Analysis], name: &str, files: &[String]) -> i32 {
        let mut fields = vec![];
        let mut names = vec![];
        for ix in ixs {
            for s in &ix.order {
                names.push(s.name.clone());
                if let Some((_, f)) = s.name.split_once('.')
                    && f == name
                {
                    fields.push(format!("`{}`", s.name));
                }
            }
        }
        let fix = if !fields.is_empty() {
            format!("a field is named with its type: {}", fields.join(" or "))
        } else {
            let c = closest(name, &mut names);
            if c.is_empty() {
                String::new()
            } else {
                format!("did you mean `{c}`?")
            }
        };
        let fl = files.join(", ");
        self.fail(
            "E-QUERY-UNKNOWN",
            &fl,
            Pos::default(),
            &fix,
            format!("`{name}` is not declared in {fl}"),
        )
    }
}

/// The names `rename` accepts in a file: every declared symbol, fields as `Type.field`.
#[cfg(test)]
pub fn declared_names(file: &str) -> Vec<String> {
    let src = std::fs::read_to_string(file).unwrap();
    let ix = analyze(file, &src).unwrap_or_else(|ds| panic!("{file}: {}", ds[0]));
    let mut out: Vec<String> = ix.order.iter().map(|s| s.name.clone()).collect();
    out.dedup();
    out
}

pub fn command(cmd: &str, args: &[String], o: &Opts) -> i32 {
    let e = Env { o };
    match cmd {
        "query" => {
            let kinds = ["callers", "deps", "dependents", "effects-of"];
            if args.len() < 3 {
                eprintln!("usage: locus query <{}> <name> <file.loc>...", kinds.join("|"));
                return 2;
            }
            if !kinds.contains(&args[0].as_str()) {
                eprintln!("unknown query \"{}\"; the kinds are {}", args[0], kinds.join("|"));
                return 2;
            }
            query(&e, &args[0], &args[1], &args[2..])
        }
        "view" => {
            if args.len() < 2 {
                eprintln!("usage: locus view <name> <file.loc>...");
                return 2;
            }
            view(&e, &args[1..], &args[0])
        }
        _ => {
            if args.len() < 3 {
                eprintln!("usage: locus rename <old> <new> <file.loc>... [--dry-run]");
                return 2;
            }
            rename(&e, &args[0], &args[1], &args[2..])
        }
    }
}

// ---- query ----

fn query(e: &Env, kind: &str, name: &str, files: &[String]) -> i32 {
    let Some(ixs) = e.load(files) else { return 1 };
    let mut found = false;
    for ix in &ixs {
        let syms = ix.lookup(name);
        if syms.is_empty() {
            continue;
        }
        found = true;
        match kind {
            "callers" => callers(e, ix, &syms),
            "deps" => deps(e, ix, &owners(ix, &syms)),
            "dependents" => dependents(e, ix, name, &syms),
            _ => effects_of(e, ix, &syms),
        }
    }
    if !found {
        return e.unknown(&ixs, name, files);
    }
    0
}

/// Maps symbols to the definitions that hold them (a constructor or field to its type).
fn owners(ix: &Analysis, syms: &[Sym]) -> Vec<Sym> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    for s in syms {
        if s.kind == SymKind::Builtin {
            continue;
        }
        let o = ix.owner(s);
        if seen.insert(o.clone()) {
            out.push(o);
        }
    }
    out
}

fn callers(e: &Env, ix: &Analysis, syms: &[Sym]) {
    for r in &ix.refs {
        if !syms.contains(&r.to) {
            continue;
        }
        if e.o.json {
            let mut m = Json::obj();
            m.set("kind", "ref");
            m.set("file", ix.file.as_str());
            m.set("span", span(r.pos));
            m.set("name", r.to.name.as_str());
            m.set("target_kind", r.to.kind.as_str());
            m.set("from", r.from.name.as_str());
            m.set("from_kind", r.from.kind.as_str());
            m.set("use", r.use_);
            emit(&m);
            continue;
        }
        let target = if syms.len() > 1 {
            format!(" of {}", sym_text(&r.to))
        } else {
            String::new()
        };
        println!(
            "{}:{}:{}  {}  {}{}",
            ix.file,
            r.pos.line,
            r.pos.col,
            sym_text(&r.from),
            r.use_,
            target
        );
    }
}

struct Dep {
    to: Sym,
    first: Pos,
    uses: usize,
}

/// What owner references, in order of first use.
fn direct_deps(ix: &Analysis, owner: &Sym) -> Vec<Dep> {
    let mut out: Vec<Dep> = vec![];
    let mut by_to: HashMap<Sym, usize> = HashMap::new();
    for r in &ix.refs {
        if r.from != *owner {
            continue;
        }
        match by_to.get(&r.to) {
            Some(&i) => out[i].uses += 1,
            None => {
                by_to.insert(r.to.clone(), out.len());
                out.push(Dep {
                    to: r.to.clone(),
                    first: r.pos,
                    uses: 1,
                });
            }
        }
    }
    out
}

fn deps(e: &Env, ix: &Analysis, os: &[Sym]) {
    for o in os {
        for d in direct_deps(ix, o) {
            if e.o.json {
                let mut m = Json::obj();
                m.set("kind", "dep");
                m.set("file", ix.file.as_str());
                m.set("name", o.name.as_str());
                m.set("from_kind", o.kind.as_str());
                m.set("target", d.to.name.as_str());
                m.set("target_kind", d.to.kind.as_str());
                m.set("uses", d.uses);
                m.set("span", span(d.first));
                emit(&m);
                continue;
            }
            let plural = if d.uses == 1 { "" } else { "s" };
            println!(
                "{}:{}:{}  {}  ({} use{plural})",
                ix.file,
                d.first.line,
                d.first.col,
                sym_text(&d.to),
                d.uses
            );
        }
    }
}

/// Every definition that reaches one of syms through references, nearest first.
fn dependents(e: &Env, ix: &Analysis, name: &str, syms: &[Sym]) {
    let mut callers_of: HashMap<Sym, Vec<Sym>> = HashMap::new();
    for r in &ix.refs {
        callers_of.entry(ix.owner(&r.to)).or_default().push(r.from.clone());
    }
    let mut depth: HashMap<Sym, usize> = HashMap::new();
    let mut frontier = vec![];
    for s in syms {
        frontier.push(s.clone());
        frontier.push(ix.owner(s));
    }
    for s in &frontier {
        depth.insert(s.clone(), 0);
    }
    let mut found = vec![];
    let mut d = 1;
    while !frontier.is_empty() {
        let mut next = vec![];
        for s in &frontier {
            for c in callers_of.get(s).into_iter().flatten() {
                if !depth.contains_key(c) {
                    depth.insert(c.clone(), d);
                    next.push(c.clone());
                    found.push(c.clone());
                }
            }
        }
        frontier = next;
        d += 1;
    }
    let pos = |s: &Sym| ix.decls.get(s).map_or(Pos::default(), |d| d.pos);
    found.sort_by(|a, b| depth[a].cmp(&depth[b]).then(pos(a).cmp(&pos(b))));
    for s in &found {
        let p = pos(s);
        if e.o.json {
            let mut m = Json::obj();
            m.set("kind", "dependent");
            m.set("file", ix.file.as_str());
            m.set("name", name);
            m.set("from", s.name.as_str());
            m.set("from_kind", s.kind.as_str());
            m.set("depth", depth[s]);
            m.set("span", span(p));
            emit(&m);
            continue;
        }
        println!(
            "{}:{}:{}  {}  (depth {})",
            ix.file,
            p.line,
            p.col,
            sym_text(s),
            depth[s]
        );
    }
}

fn needs(ix: &Analysis, s: &Sym, eff: &str) -> bool {
    match s.kind {
        SymKind::Builtin => builtin_effect(&s.name) == eff,
        SymKind::Def => ix.def_effects(s).iter().any(|x| x == eff),
        _ => false,
    }
}

/// Each effect a def declares (or a builtin needs) and the direct callees that need it.
fn effects_of(e: &Env, ix: &Analysis, syms: &[Sym]) {
    for s in syms {
        let declared: Vec<String> = match s.kind {
            SymKind::Def => ix.def_effects(s),
            SymKind::Builtin => {
                let eff = builtin_effect(&s.name);
                if eff.is_empty() { vec![] } else { vec![eff.to_string()] }
            }
            _ => continue,
        };
        if declared.is_empty() && !e.o.json {
            println!("{} is pure", sym_text(s));
        }
        for eff in &declared {
            let mut via: Vec<String> = vec![];
            let mut seen = HashSet::new();
            for r in &ix.refs {
                if r.from != *s || seen.contains(&r.to.name) || !needs(ix, &r.to, eff) {
                    continue;
                }
                seen.insert(r.to.name.clone());
                via.push(r.to.name.clone());
            }
            if e.o.json {
                let mut m = Json::obj();
                m.set("kind", "effect");
                m.set("file", ix.file.as_str());
                m.set("name", s.name.as_str());
                m.set("from_kind", s.kind.as_str());
                m.set("effect", eff.as_str());
                m.set("via", via);
                emit(&m);
                continue;
            }
            let mut line = format!("{}  {eff}", sym_text(s));
            if !via.is_empty() {
                line.push_str(&format!("  via {}", via.join(", ")));
            } else if s.kind == SymKind::Def {
                line.push_str("  (declared, not needed by any call)");
            }
            println!("{line}");
        }
    }
}

// ---- view ----

fn view(e: &Env, files: &[String], name: &str) -> i32 {
    let Some(ixs) = e.load(files) else { return 1 };
    let mut found = false;
    for ix in &ixs {
        let os = owners(ix, &ix.lookup(name));
        if os.is_empty() {
            continue;
        }
        found = true;
        for o in &os {
            view_one(e, ix, o);
        }
    }
    if !found {
        if builtins::public(name).is_some() {
            return e.fail(
                "E-QUERY-UNKNOWN",
                "",
                Pos::default(),
                "",
                format!("`{name}` is a builtin: {}", builtin_signatures(name).join(", ")),
            );
        }
        return e.unknown(&ixs, name, files);
    }
    0
}

fn view_one(e: &Env, ix: &Analysis, o: &Sym) {
    let d = &ix.decls[o];
    let mut used_by: Vec<String> = vec![];
    let mut seen: HashSet<Sym> = HashSet::from([o.clone()]);
    for r in &ix.refs {
        if ix.owner(&r.to) == *o && seen.insert(r.from.clone()) {
            used_by.push(sym_text(&r.from));
        }
    }
    if e.o.json {
        let mut m = Json::obj();
        m.set("kind", "view");
        m.set("file", ix.file.as_str());
        m.set("name", o.name.as_str());
        m.set("def_kind", o.kind.as_str());
        m.set("span", span(d.pos));
        m.set("source", ix.source(d));
        m.set("used_by", used_by.clone());
        emit(&m);
    } else {
        println!("// {}  ({}:{})", sym_text(o), ix.file, d.pos.line);
        if !used_by.is_empty() {
            println!("// used by: {}", used_by.join(", "));
        }
        println!("{}", ix.source(d));
    }
    let mut shown: HashSet<Sym> = HashSet::from([o.clone()]);
    for dp in direct_deps(ix, o) {
        let t = ix.owner(&dp.to);
        if !shown.insert(t.clone()) {
            continue;
        }
        let mut ctx = Json::obj();
        ctx.set("kind", "context");
        ctx.set("file", ix.file.as_str());
        ctx.set("name", o.name.as_str());
        ctx.set("target", t.name.as_str());
        ctx.set("target_kind", t.kind.as_str());
        let (title, text);
        if t.kind == SymKind::Builtin {
            text = builtin_signatures(&t.name).join("\n");
            let eff = builtin_effect(&t.name);
            if eff.is_empty() {
                title = format!("builtin {}", t.name);
            } else {
                ctx.set("effect", eff);
                title = format!("builtin {}  (effect {eff})", t.name);
            }
        } else {
            match ix.decls.get(&t) {
                None => {
                    // A built-in type such as Option or Pair.
                    title = format!("type {}  (built in)", t.name);
                    text = String::new();
                }
                Some(td) => {
                    text = context_text(ix, td);
                    title = format!("{}  ({}:{})", sym_text(&t), ix.file, td.pos.line);
                    ctx.set("span", span(td.pos));
                }
            }
        }
        ctx.set("source", text.as_str());
        if e.o.json {
            emit(&ctx);
            continue;
        }
        println!("\n// uses {title}");
        if !text.is_empty() {
            println!("{text}");
        }
    }
}

/// What view shows of something the viewed definition uses: a def's header, a type's or test's whole
/// declaration, and a constant's declaration unless it runs past three lines.
fn context_text(ix: &Analysis, d: &Decl) -> String {
    if let Owner::Const(i) = d.owner {
        let src = ix.source(d);
        let nl = src.matches('\n').count();
        if nl < 3 {
            return src;
        }
        let name = &ix.m.consts[i].name;
        let ty = ix.const_ty.get(name).cloned().unwrap_or_default();
        return format!("const {name}: {ty} = ...  // {} lines", nl + 1);
    }
    ix.header(d)
}

// ---- rename ----

fn is_ident(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty() && lexer::is_ident_start(b[0]) && b.iter().all(|&c| lexer::is_ident_char(c))
}

struct Edit {
    pos: Pos,
    off: usize,
    sym: Sym,
    use_: &'static str,
}

struct Mention {
    pos: Pos,
    in_: &'static str,
    line: String,
}

struct FileRename {
    file: String,
    edits: Vec<Edit>,
    /// The renamed source (with any byte-order mark).
    src: String,
    mentions: Vec<Mention>,
}

fn rename(e: &Env, old: &str, new: &str, files: &[String]) -> i32 {
    if !is_ident(new) || is_keyword(new) || new == "_" {
        return e.fail(
            "E-RENAME-NAME",
            "",
            Pos::default(),
            "",
            format!("`{new}` is not a valid name"),
        );
    }
    let (is_field, type_name, field) = match old.split_once('.') {
        Some((t, f)) => (true, t, f),
        None => (false, "", ""),
    };
    if is_field && (field.contains('.') || !is_ident(type_name) || !is_ident(field)) {
        return e.fail(
            "E-RENAME-NAME",
            "",
            Pos::default(),
            "write a field as `Type.field`",
            format!("`{old}` is not a name"),
        );
    }
    let old_spelled = if is_field { field } else { old };
    if old_spelled == new {
        return e.fail(
            "E-RENAME-NAME",
            "",
            Pos::default(),
            "",
            format!("`{old}` already has that name"),
        );
    }
    let Some(ixs) = e.load(files) else { return 1 };
    let mut plans = vec![];
    for ix in &ixs {
        let syms: Vec<Sym> = ix
            .lookup(old)
            .into_iter()
            .filter(|s| s.kind != SymKind::Builtin)
            .collect();
        if syms.is_empty() {
            continue;
        }
        let code = check_new_name(e, ix, &syms, is_field, type_name, new);
        if code != 0 {
            return code;
        }
        match plan_rename(e, ix, &syms, old_spelled, new) {
            Ok(p) => plans.push(p),
            Err(code) => return code,
        }
    }
    if plans.is_empty() {
        if builtins::public(old).is_some() {
            return e.fail(
                "E-RENAME-BUILTIN",
                "",
                Pos::default(),
                "",
                format!("`{old}` is a builtin and cannot be renamed"),
            );
        }
        return e.unknown(&ixs, old, files);
    }
    let write = !e.o.dry_run;
    if write {
        for p in &plans {
            if let Err(err) = std::fs::write(&p.file, &p.src) {
                return e.fail("E-IO", &p.file, Pos::default(), "", err.to_string());
            }
        }
    }
    report(e, &plans, old, new, write);
    0
}

/// Refuses a new name that breaks the naming rules or is already taken.
fn check_new_name(e: &Env, ix: &Analysis, syms: &[Sym], is_field: bool, type_name: &str, new: &str) -> i32 {
    let pascal = syms.iter().any(|s| matches!(s.kind, SymKind::Type | SymKind::Ctor));
    if pascal && !is_pascal(new) {
        return e.fail(
            "E-NAME-CASE",
            &ix.file,
            Pos::default(),
            "",
            format!("types and constructors are PascalCase, not `{new}`"),
        );
    }
    if !pascal && !is_snake(new) {
        return e.fail(
            "E-NAME-CASE",
            &ix.file,
            Pos::default(),
            "",
            format!("values, functions, fields and tests are snake_case, not `{new}`"),
        );
    }
    if is_field {
        if let Some(d) = ix.decls.get(&Sym::field(type_name, new)) {
            return e.fail(
                "E-RENAME-COLLISION",
                &ix.file,
                d.sites[0],
                "",
                format!("`{type_name}` already has a field `{new}`"),
            );
        }
        return 0;
    }
    for k in [
        SymKind::Def,
        SymKind::Const,
        SymKind::Type,
        SymKind::Ctor,
        SymKind::Test,
    ] {
        if let Some(d) = ix.decls.get(&Sym::new(k, new)) {
            return e.fail(
                "E-RENAME-COLLISION",
                &ix.file,
                d.pos,
                "",
                format!("{} `{new}` already exists", k.as_str()),
            );
        }
    }
    let builtin_ctor = matches!(new, "Some" | "None" | "Ok" | "Err" | "Pair");
    if builtins::public(new).is_some() || is_builtin_type(new) || builtin_ctor {
        return e.fail(
            "E-RENAME-COLLISION",
            &ix.file,
            Pos::default(),
            "",
            format!("`{new}` is built in; a definition with that name would hide it"),
        );
    }
    0
}

/// One file's edits, applied, after checking that the result compiles and that every reference still
/// resolves to the same definition (now spelled new).
fn plan_rename(e: &Env, ix: &Analysis, syms: &[Sym], old: &str, new: &str) -> Result<FileRename, i32> {
    let mut edits: Vec<Edit> = vec![];
    let mut by_off: HashSet<usize> = HashSet::new();
    let mut add = |p: Pos, s: &Sym, use_: &'static str| {
        let off = ix.offset(p);
        if by_off.insert(off) {
            edits.push(Edit {
                pos: p,
                off,
                sym: s.clone(),
                use_,
            });
        }
    };
    for s in syms {
        for &p in &ix.decls[s].sites {
            add(p, s, "declaration");
        }
    }
    for r in &ix.refs {
        if syms.contains(&r.to) {
            add(r.pos, &r.to, r.use_);
        }
    }
    edits.sort_by_key(|e| e.off);
    let mut out = String::with_capacity(ix.src.len());
    let mut last = 0;
    for ed in &edits {
        if ed.off + old.len() > ix.src.len() || &ix.src[ed.off..ed.off + old.len()] != old {
            return Err(e.fail(
                "E-RENAME-INTERNAL",
                &ix.file,
                ed.pos,
                "",
                format!("expected `{old}` here; the index is out of step with the source"),
            ));
        }
        out.push_str(&ix.src[last..ed.off]);
        out.push_str(new);
        last = ed.off + old.len();
    }
    out.push_str(&ix.src[last..]);
    let nix = match analyze(&ix.file, &out) {
        Ok(n) => n,
        Err(ds) => {
            let code = e.fail(
                "E-RENAME-BROKEN",
                &ix.file,
                Pos::default(),
                "",
                format!("renaming `{old}` to `{new}` would not compile; nothing was written"),
            );
            e.diags(&ds);
            return Err(code);
        }
    };
    let code = same_refs(e, ix, &nix, &edits, syms, old, new);
    if code != 0 {
        return Err(code);
    }
    let mentions = mentions(ix, old, &by_off);
    let src = if ix.bom { format!("\u{feff}{out}") } else { out };
    Ok(FileRename {
        file: ix.file.clone(),
        edits,
        src,
        mentions,
    })
}

/// Checks that the renamed program resolves every name as the original did. A difference means the new
/// name is captured by a local (or captures one), which the collision check cannot see.
fn same_refs(e: &Env, ix: &Analysis, nix: &Analysis, edits: &[Edit], syms: &[Sym], old: &str, new: &str) -> i32 {
    let delta = new.len() as i64 - old.len() as i64;
    let shift = |p: Pos| {
        let n = edits
            .iter()
            .filter(|ed| ed.pos.line == p.line && ed.pos.col < p.col)
            .count() as i64;
        Pos::new(p.line, (p.col as i64 + n * delta) as u32)
    };
    let renamed_types: HashSet<&str> = syms
        .iter()
        .filter(|s| s.kind == SymKind::Type)
        .map(|s| s.name.as_str())
        .collect();
    let map_sym = |s: &Sym| -> Sym {
        if syms.contains(s) {
            if s.kind == SymKind::Field {
                let t = s.name.split_once('.').map_or("", |x| x.0);
                return Sym::field(t, new);
            }
            return Sym::new(s.kind, new);
        }
        if s.kind == SymKind::Field
            && let Some((t, f)) = s.name.split_once('.')
            && renamed_types.contains(t)
        {
            return Sym::field(new, f);
        }
        s.clone()
    };
    let mut want: HashMap<(Pos, Sym), Sym> = HashMap::new();
    let mut orig: HashMap<(Pos, Sym), &Ref> = HashMap::new();
    let mut order = vec![];
    for r in &ix.refs {
        let k = (shift(r.pos), map_sym(&r.from));
        want.insert(k.clone(), map_sym(&r.to));
        orig.insert(k.clone(), r);
        order.push(k);
    }
    let mut got: HashMap<(Pos, Sym), &Ref> = HashMap::new();
    for r in &nix.refs {
        got.insert((r.pos, r.from.clone()), r);
    }
    let shadow = |p: Pos, what: String| -> i32 {
        e.fail(
            "E-RENAME-SHADOW",
            &ix.file,
            p,
            "choose another name",
            format!("renaming `{old}` to `{new}` would change what a name means: {what}"),
        )
    };
    for k in &order {
        let o = orig[k];
        match got.get(k) {
            None => {
                return shadow(
                    o.pos,
                    format!(
                        "at {}:{} in {} it would name a local variable instead of {}",
                        o.pos.line,
                        o.pos.col,
                        sym_text(&o.from),
                        sym_text(&o.to)
                    ),
                );
            }
            Some(r) if r.to != want[k] => {
                return shadow(
                    o.pos,
                    format!(
                        "at {}:{} in {} it would name {} instead of {}",
                        o.pos.line,
                        o.pos.col,
                        sym_text(&o.from),
                        sym_text(&r.to),
                        sym_text(&o.to)
                    ),
                );
            }
            _ => {}
        }
    }
    for r in &nix.refs {
        if !want.contains_key(&(r.pos, r.from.clone())) {
            return shadow(
                r.pos,
                format!(
                    "the `{new}` at {}:{} in {} (a local before) would name {}",
                    r.pos.line,
                    r.pos.col,
                    sym_text(&r.from),
                    sym_text(&r.to)
                ),
            );
        }
    }
    0
}

fn is_word_byte(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphanumeric()
}

/// The old name, as a whole word, in comments and text literals: rename leaves those alone, so it reports
/// them for the author to check.
fn mentions(ix: &Analysis, word: &str, edited: &HashSet<usize>) -> Vec<Mention> {
    let mut out = vec![];
    let mut scan = |off: usize, end: usize, in_: &'static str| {
        let text = &ix.src.as_bytes()[off..end];
        let w = word.as_bytes();
        let mut i = 0;
        while i + w.len() <= text.len() {
            let Some(j) = text[i..].windows(w.len()).position(|x| x == w) else {
                return;
            };
            let at = i + j;
            let before = at == 0 || !is_word_byte(text[at - 1]);
            let after = at + w.len() >= text.len() || !is_word_byte(text[at + w.len()]);
            if before && after && !edited.contains(&(off + at)) {
                let p = ix.pos_of(off + at);
                out.push(Mention {
                    pos: p,
                    in_,
                    line: ix.line(p.line),
                });
            }
            i = at + w.len();
        }
    };
    for c in &ix.comments {
        scan(c.off, c.end, "comment");
    }
    for t in &ix.toks {
        if t.kind == TokKind::Text {
            scan(t.off, t.end, "text");
        }
    }
    out.sort_by_key(|m| m.pos);
    out
}

fn report(e: &Env, plans: &[FileRename], old: &str, new: &str, written: bool) {
    let as_json = e.o.json || e.o.dry_run;
    let total: usize = plans.iter().map(|p| p.edits.len()).sum();
    let names: Vec<String> = plans.iter().map(|p| p.file.clone()).collect();
    if as_json {
        for p in plans {
            for ed in &p.edits {
                let mut m = Json::obj();
                m.set("kind", "edit");
                m.set("file", p.file.as_str());
                m.set("span", span(ed.pos));
                m.set("old", old.rsplit('.').next().unwrap_or(old));
                m.set("new", new);
                m.set("target_kind", ed.sym.kind.as_str());
                m.set("use", ed.use_);
                emit(&m);
            }
            for mn in &p.mentions {
                let mut m = Json::obj();
                m.set("kind", "mention");
                m.set("file", p.file.as_str());
                m.set("span", span(mn.pos));
                m.set("in", mn.in_);
                m.set("text", mn.line.as_str());
                emit(&m);
            }
        }
        let mut m = Json::obj();
        m.set("kind", "rename");
        m.set("old", old);
        m.set("new", new);
        m.set("files", names);
        m.set("edits", total);
        m.set("written", written);
        emit(&m);
        return;
    }
    println!("renamed {old} to {new}: {total} edits in {}", names.join(", "));
    for p in plans {
        for mn in &p.mentions {
            println!(
                "{}:{}:{}  not renamed ({}): {}",
                p.file, mn.pos.line, mn.pos.col, mn.in_, mn.line
            );
        }
    }
}

#[allow(dead_code)]
const _USES: &str = uses::CALL;
