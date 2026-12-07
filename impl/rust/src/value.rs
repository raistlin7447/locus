//! Runtime values. A `Value` is 16 bytes: Unit, Bool, Int, Float, short Text and constructors without
//! fields are stored inline; everything else is reference counted. Collections have value semantics by
//! copy-on-write: a mutation through a var calls `Rc::make_mut`, which copies only when the collection
//! is shared, so a var that is the only holder is changed in place.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::rc::Rc;

use crate::bytecode::Program;
use crate::compiler::SOME_ID;

/// Texts up to this many bytes live inside the Value.
pub const SMALL: usize = 14;

#[derive(Clone, Copy)]
pub struct SmallStr {
    len: u8,
    buf: [u8; SMALL],
}

pub struct TextObj {
    /// Length in code points, so `length` is O(1) and ASCII text (n == s.len()) slices by byte.
    pub n: usize,
    pub s: String,
}

/// The variants that own nothing come first, so one comparison of the tag tells whether a value holds an
/// `Rc` (see `holds_rc`): writing over or copying the others needs no drop or reference count.
#[derive(Default)]
pub enum Value {
    #[default]
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    SText(SmallStr),
    /// A constructor without fields (`None`, `Stop`).
    Tag(u32),
    Builtin(u32),
    /// `Some(n)` of an Int and `Some(t)` of a short Text, without an object (as Rust packs
    /// `Option<char>`): an AoC loop that fills a slot table with `Some(color)` allocates nothing.
    /// `Value::some` always packs these two, so equal values have the same variant.
    SomeI(i64),
    SomeS(SmallStr),
    Text(Rc<TextObj>),
    List(Rc<Vec<Value>>),
    Map(Rc<MapObj>),
    Set(Rc<SetObj>),
    Heap(Rc<HeapObj>),
    Range(Rc<(i64, i64)>),
    Data(Rc<DataObj>),
    Func(Rc<Closure>),
}

impl Value {
    /// Whether the value owns a reference count.
    #[inline(always)]
    pub fn holds_rc(&self) -> bool {
        !matches!(
            self,
            Value::Unit
                | Value::Bool(_)
                | Value::Int(_)
                | Value::Float(_)
                | Value::SText(_)
                | Value::Tag(_)
                | Value::Builtin(_)
                | Value::SomeI(_)
                | Value::SomeS(_)
        )
    }

    /// Replaces the value. Over a value without an `Rc` this is a plain store: the compiler otherwise
    /// calls the enum's out-of-line drop glue on every register write.
    #[inline(always)]
    pub fn set(&mut self, v: Value) {
        if self.holds_rc() {
            *self = v;
        } else {
            // SAFETY: the old value owns nothing, so skipping its drop leaks nothing.
            unsafe { std::ptr::write(self, v) }
        }
    }

    #[inline(never)]
    fn clone_rc(&self) -> Value {
        match self {
            Value::Text(x) => Value::Text(x.clone()),
            Value::List(x) => Value::List(x.clone()),
            Value::Map(x) => Value::Map(x.clone()),
            Value::Set(x) => Value::Set(x.clone()),
            Value::Heap(x) => Value::Heap(x.clone()),
            Value::Range(x) => Value::Range(x.clone()),
            Value::Data(x) => Value::Data(x.clone()),
            Value::Func(x) => Value::Func(x.clone()),
            _ => unreachable!(),
        }
    }
}

impl Clone for Value {
    #[inline(always)]
    fn clone(&self) -> Value {
        if self.holds_rc() {
            self.clone_rc()
        } else {
            // SAFETY: a value without an Rc is plain data, so a bitwise copy is a clone.
            unsafe { std::ptr::read(self) }
        }
    }
}

const _: () = assert!(std::mem::size_of::<Value>() == 16);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Unit,
    Bool,
    Int,
    Float,
    Text,
    List,
    Map,
    Set,
    Heap,
    Range,
    Data,
    Func,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Unit => "Unit",
            Kind::Bool => "Bool",
            Kind::Int => "Int",
            Kind::Float => "Float",
            Kind::Text => "Text",
            Kind::List => "List",
            Kind::Map => "Map",
            Kind::Set => "Set",
            Kind::Heap => "Heap",
            Kind::Range => "Range",
            Kind::Data => "Data",
            Kind::Func => "Fn",
        }
    }
}

pub struct Closure {
    pub proto: u32,
    pub caps: Vec<Value>,
}

/// A constructor value with fields. Up to two fields are stored in the object itself.
#[derive(Clone)]
pub struct DataObj {
    pub ctor: u32,
    pub f: Fields,
}

#[derive(Clone)]
pub enum Fields {
    Inline(u8, [Value; 2]),
    Heap(Vec<Value>),
}

impl DataObj {
    pub fn new(ctor: u32, fields: Vec<Value>) -> DataObj {
        let f = if fields.len() <= 2 {
            let n = fields.len() as u8;
            let mut it = fields.into_iter();
            Fields::Inline(n, [it.next().unwrap_or_default(), it.next().unwrap_or_default()])
        } else {
            Fields::Heap(fields)
        };
        DataObj { ctor, f }
    }

    pub fn two(ctor: u32, a: Value, b: Value) -> DataObj {
        DataObj {
            ctor,
            f: Fields::Inline(2, [a, b]),
        }
    }

    pub fn one(ctor: u32, a: Value) -> DataObj {
        DataObj {
            ctor,
            f: Fields::Inline(1, [a, Value::Unit]),
        }
    }

    pub fn fields(&self) -> &[Value] {
        match &self.f {
            Fields::Inline(n, a) => &a[..*n as usize],
            Fields::Heap(v) => v,
        }
    }

    pub fn fields_mut(&mut self) -> &mut [Value] {
        match &mut self.f {
            Fields::Inline(n, a) => &mut a[..*n as usize],
            Fields::Heap(v) => v,
        }
    }
}

// ---- constructors ----

impl Value {
    pub fn text(s: &str) -> Value {
        if s.len() <= SMALL {
            let mut buf = [0u8; SMALL];
            buf[..s.len()].copy_from_slice(s.as_bytes());
            return Value::SText(SmallStr {
                len: s.len() as u8,
                buf,
            });
        }
        Value::Text(Rc::new(TextObj {
            n: s.chars().count(),
            s: s.to_string(),
        }))
    }

    pub fn string(s: String) -> Value {
        if s.len() <= SMALL {
            return Value::text(&s);
        }
        Value::Text(Rc::new(TextObj {
            n: s.chars().count(),
            s,
        }))
    }

    /// A text whose code-point count is already known.
    pub fn string_n(s: String, n: usize) -> Value {
        if s.len() <= SMALL {
            return Value::text(&s);
        }
        Value::Text(Rc::new(TextObj { n, s }))
    }

    pub fn ascii(c: u8) -> Value {
        let mut buf = [0u8; SMALL];
        buf[0] = c;
        Value::SText(SmallStr { len: 1, buf })
    }

    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Rc::new(items))
    }

    pub fn data(ctor: u32, mut fields: Vec<Value>) -> Value {
        if fields.is_empty() {
            return Value::Tag(ctor);
        }
        if ctor == SOME_ID && fields.len() == 1 {
            return Value::some(fields.pop().unwrap());
        }
        Value::Data(Rc::new(DataObj::new(ctor, fields)))
    }

    #[inline]
    pub fn some(x: Value) -> Value {
        match x {
            Value::Int(n) => Value::SomeI(n),
            Value::SText(s) => Value::SomeS(s),
            x => Value::Data(Rc::new(DataObj::one(SOME_ID, x))),
        }
    }

    pub fn none() -> Value {
        Value::Tag(crate::compiler::NONE_ID)
    }

    pub fn pair(a: Value, b: Value) -> Value {
        Value::Data(Rc::new(DataObj::two(crate::compiler::PAIR_ID, a, b)))
    }

    pub fn range(lo: i64, hi: i64) -> Value {
        Value::Range(Rc::new((lo, hi)))
    }

    // ---- accessors ----

    pub fn kind(&self) -> Kind {
        match self {
            Value::Unit => Kind::Unit,
            Value::Bool(_) => Kind::Bool,
            Value::Int(_) => Kind::Int,
            Value::Float(_) => Kind::Float,
            Value::SText(_) | Value::Text(_) => Kind::Text,
            Value::List(_) => Kind::List,
            Value::Map(_) => Kind::Map,
            Value::Set(_) => Kind::Set,
            Value::Heap(_) => Kind::Heap,
            Value::Range(_) => Kind::Range,
            Value::Tag(_) | Value::Data(_) | Value::SomeI(_) | Value::SomeS(_) => Kind::Data,
            Value::Func(_) | Value::Builtin(_) => Kind::Func,
        }
    }

    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            // SAFETY: SText is only built from a &str's bytes, so buf[..len] is valid UTF-8.
            Value::SText(s) => Some(unsafe { std::str::from_utf8_unchecked(&s.buf[..s.len as usize]) }),
            Value::Text(t) => Some(&t.s),
            _ => None,
        }
    }

    /// The text of a value the checker proved to be Text.
    #[inline]
    pub fn str(&self) -> &str {
        self.as_str().unwrap_or("")
    }

    /// Code-point count of a Text.
    pub fn text_len(&self) -> usize {
        match self {
            Value::SText(s) => {
                let b = &s.buf[..s.len as usize];
                if b.is_ascii() {
                    b.len()
                } else {
                    self.str().chars().count()
                }
            }
            Value::Text(t) => t.n,
            _ => 0,
        }
    }

    pub fn is_text(&self) -> bool {
        matches!(self, Value::SText(_) | Value::Text(_))
    }

    /// The constructor id of a data value, or None.
    #[inline]
    pub fn tag(&self) -> Option<u32> {
        match self {
            Value::Tag(t) => Some(*t),
            Value::Data(d) => Some(d.ctor),
            Value::SomeI(_) | Value::SomeS(_) => Some(SOME_ID),
            _ => None,
        }
    }

    /// Calls f with a data value's fields (none for anything else).
    #[inline]
    pub fn with_fields<R>(&self, f: impl FnOnce(&[Value]) -> R) -> R {
        match self {
            Value::Data(d) => f(d.fields()),
            Value::SomeI(n) => f(&[Value::Int(*n)]),
            Value::SomeS(s) => f(&[Value::SText(*s)]),
            _ => f(&[]),
        }
    }

    /// Field i of a data value.
    #[inline]
    pub fn field(&self, i: usize) -> Value {
        match self {
            Value::Data(d) => d.fields()[i].clone(),
            Value::SomeI(n) => Value::Int(*n),
            Value::SomeS(s) => Value::SText(*s),
            _ => panic!("field of a value that is not data"),
        }
    }
}

// ---- maps and sets ----

/// Maps a key to its position in a Map's or Set's key list: open addressing with linear probing. A slot
/// is 0 when empty, TOMB when deleted, and position + 1 otherwise.
#[derive(Clone, Default)]
pub struct KeyIndex {
    slots: Vec<u32>,
    used: usize,
}

const TOMB: u32 = u32::MAX;

impl KeyIndex {
    #[inline]
    fn start(&self, h: u64) -> usize {
        (h >> 32) as usize & (self.slots.len() - 1)
    }

    pub fn find(&self, keys: &[Value], k: &Value) -> Option<usize> {
        if keys.is_empty() || self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut i = self.start(key_hash(k));
        loop {
            match self.slots[i] {
                0 => return None,
                TOMB => {}
                p => {
                    if key_eq(&keys[p as usize - 1], k) {
                        return Some(p as usize - 1);
                    }
                }
            }
            i = (i + 1) & mask;
        }
    }

    /// Finds k, or records it at position `at` (the caller appends it) and returns None.
    pub fn find_or_put(&mut self, keys: &[Value], k: &Value, at: usize) -> Option<usize> {
        if (self.used + 1) * 2 > self.slots.len() {
            self.grow(keys);
        }
        let mask = self.slots.len() - 1;
        let mut i = self.start(key_hash(k));
        let mut free = None;
        loop {
            match self.slots[i] {
                0 => {
                    let j = match free {
                        Some(f) => f,
                        None => {
                            self.used += 1;
                            i
                        }
                    };
                    self.slots[j] = at as u32 + 1;
                    return None;
                }
                TOMB => {
                    if free.is_none() {
                        free = Some(i);
                    }
                }
                p => {
                    if key_eq(&keys[p as usize - 1], k) {
                        return Some(p as usize - 1);
                    }
                }
            }
            i = (i + 1) & mask;
        }
    }

    /// Points the slot holding position `from` at position `to` (the key moved in the list).
    fn moved(&mut self, keys: &[Value], k: &Value, from: usize, to: usize) {
        let mask = self.slots.len() - 1;
        let mut i = self.start(key_hash(k));
        loop {
            if self.slots[i] == from as u32 + 1 {
                self.slots[i] = to as u32 + 1;
                return;
            }
            debug_assert!(self.slots[i] != 0, "{}", keys.len());
            i = (i + 1) & mask;
        }
    }

    fn delete(&mut self, k: &Value, pos: usize) {
        let mask = self.slots.len() - 1;
        let mut i = self.start(key_hash(k));
        loop {
            if self.slots[i] == pos as u32 + 1 {
                self.slots[i] = TOMB;
                return;
            }
            i = (i + 1) & mask;
        }
    }

    fn grow(&mut self, keys: &[Value]) {
        let mut n = 8;
        while n < (keys.len() + 1) * 4 {
            n *= 2;
        }
        self.slots = vec![0; n];
        self.used = keys.len();
        let mask = n - 1;
        for (p, k) in keys.iter().enumerate() {
            let mut i = self.start(key_hash(k));
            while self.slots[i] != 0 {
                i = (i + 1) & mask;
            }
            self.slots[i] = p as u32 + 1;
        }
    }
}

#[derive(Clone, Default)]
pub struct MapObj {
    pub keys: Vec<Value>,
    pub vals: Vec<Value>,
    idx: KeyIndex,
    /// empty_map(d)'s d: what m[k] reads, and m[k].push(x) or m[k] += 1 starts from, for a missing k.
    pub dflt: Option<Value>,
}

impl MapObj {
    pub fn get(&self, k: &Value) -> Option<&Value> {
        self.idx.find(&self.keys, k).map(|i| &self.vals[i])
    }

    pub fn pos(&self, k: &Value) -> Option<usize> {
        self.idx.find(&self.keys, k)
    }

    pub fn contains(&self, k: &Value) -> bool {
        self.idx.find(&self.keys, k).is_some()
    }

    pub fn set(&mut self, k: Value, v: Value) {
        match self.idx.find_or_put(&self.keys, &k, self.keys.len()) {
            Some(i) => self.vals[i] = v,
            None => {
                self.keys.push(k);
                self.vals.push(v);
            }
        }
    }

    /// The position of k, inserting `with()` first when it is missing.
    pub fn entry(&mut self, k: &Value, with: impl FnOnce() -> Value) -> usize {
        match self.idx.find_or_put(&self.keys, k, self.keys.len()) {
            Some(i) => i,
            None => {
                self.keys.push(k.clone());
                self.vals.push(with());
                self.keys.len() - 1
            }
        }
    }

    pub fn remove(&mut self, k: &Value) -> bool {
        let Some(i) = self.idx.find(&self.keys, k) else {
            return false;
        };
        let last = self.keys.len() - 1;
        self.idx.delete(k, i);
        if i != last {
            let lk = self.keys[last].clone();
            self.idx.moved(&self.keys, &lk, last, i);
            self.keys.swap(i, last);
            self.vals.swap(i, last);
        }
        self.keys.pop();
        self.vals.pop();
        true
    }
}

#[derive(Clone, Default)]
pub struct SetObj {
    pub items: Vec<Value>,
    idx: KeyIndex,
}

impl SetObj {
    pub fn has(&self, v: &Value) -> bool {
        self.idx.find(&self.items, v).is_some()
    }

    pub fn add(&mut self, v: Value) -> bool {
        if self.idx.find_or_put(&self.items, &v, self.items.len()).is_some() {
            return false;
        }
        self.items.push(v);
        true
    }

    pub fn remove(&mut self, v: &Value) -> bool {
        let Some(i) = self.idx.find(&self.items, v) else {
            return false;
        };
        let last = self.items.len() - 1;
        self.idx.delete(v, i);
        if i != last {
            let lk = self.items[last].clone();
            self.idx.moved(&self.items, &lk, last, i);
            self.items.swap(i, last);
        }
        self.items.pop();
        true
    }

    pub fn from_items(items: impl IntoIterator<Item = Value>) -> SetObj {
        let mut s = SetObj::default();
        for x in items {
            s.add(x);
        }
        s
    }
}

#[derive(Clone, Default)]
pub struct HeapObj {
    pub prios: Vec<Value>,
    pub vals: Vec<Value>,
}

impl HeapObj {
    pub fn push(&mut self, p: Value, v: Value) -> Result<(), String> {
        self.prios.push(p);
        self.vals.push(v);
        let mut i = self.prios.len() - 1;
        while i > 0 {
            let parent = (i - 1) / 2;
            if compare(&self.prios[i], &self.prios[parent])? != Ordering::Less {
                break;
            }
            self.swap(i, parent);
            i = parent;
        }
        Ok(())
    }

    fn swap(&mut self, i: usize, j: usize) {
        self.prios.swap(i, j);
        self.vals.swap(i, j);
    }

    pub fn pop(&mut self) -> Result<(Value, Value), String> {
        let last = self.prios.len() - 1;
        self.swap(0, last);
        let p = self.prios.pop().unwrap();
        let v = self.vals.pop().unwrap();
        let mut i = 0;
        loop {
            let (l, r) = (2 * i + 1, 2 * i + 2);
            let mut m = i;
            if l < last && compare(&self.prios[l], &self.prios[m])? == Ordering::Less {
                m = l;
            }
            if r < last && compare(&self.prios[r], &self.prios[m])? == Ordering::Less {
                m = r;
            }
            if m == i {
                break;
            }
            self.swap(i, m);
            i = m;
        }
        Ok((p, v))
    }
}

// ---- hashing and key equality ----

#[inline]
fn mix(x: u64) -> u64 {
    (x ^ (x >> 29)).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// Hash of a value as a map key. Equal keys (key_eq) hash alike; Sets and Maps hash independently of
/// order.
pub fn key_hash(v: &Value) -> u64 {
    match v {
        Value::Int(n) => (*n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
        Value::Unit => 0x51,
        Value::Bool(b) => mix(*b as u64 + 0x77),
        Value::Float(f) => mix(f.to_bits() ^ 0xF10A7),
        Value::SText(_) | Value::Text(_) => {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            let s = v.str().as_bytes();
            let (chunks, rest) = s.as_chunks::<8>();
            for c in chunks {
                h = (h.rotate_left(5) ^ u64::from_le_bytes(*c)).wrapping_mul(0x517c_c1b7_2722_0a95);
            }
            for &b in rest {
                h = (h.rotate_left(5) ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
            }
            mix(h ^ s.len() as u64)
        }
        Value::Tag(t) => mix(*t as u64 + 0x7A6),
        Value::Data(_) | Value::SomeI(_) | Value::SomeS(_) => v.with_fields(|fs| {
            let mut h = v.tag().unwrap() as u64 + 0xDA7A;
            for f in fs {
                h = (h.rotate_left(17) ^ key_hash(f)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            }
            h
        }),
        Value::List(l) => {
            let mut h = 0x1157u64 + l.len() as u64;
            for x in l.iter() {
                h = (h.rotate_left(17) ^ key_hash(x)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            }
            h
        }
        Value::Set(s) => {
            let sum = s.items.iter().fold(0u64, |a, x| a.wrapping_add(mix(key_hash(x))));
            mix(sum ^ 0x5E7)
        }
        Value::Map(m) => {
            let sum = (0..m.keys.len()).fold(0u64, |a, i| {
                a.wrapping_add(mix(key_hash(&m.keys[i]) ^ key_hash(&m.vals[i]).rotate_left(7)))
            });
            mix(sum ^ 0x3A9)
        }
        Value::Range(r) => mix((r.0 as u64).wrapping_mul(31) ^ r.1 as u64),
        Value::Heap(h) => mix(Rc::as_ptr(h) as u64),
        Value::Func(f) => mix(Rc::as_ptr(f) as u64),
        Value::Builtin(b) => mix(*b as u64 + 0xB1),
    }
}

/// Equality of map keys: structural, with Floats compared by their bits.
pub fn key_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x.to_bits() == y.to_bits(),
        (Value::Data(x), Value::Data(y)) => {
            x.ctor == y.ctor && x.fields().iter().zip(y.fields()).all(|(p, q)| key_eq(p, q))
        }
        (Value::SomeI(x), Value::SomeI(y)) => x == y,
        (Value::List(x), Value::List(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| key_eq(p, q)),
        (Value::Set(x), Value::Set(y)) => x.items.len() == y.items.len() && x.items.iter().all(|i| y.has(i)),
        (Value::Map(x), Value::Map(y)) => {
            x.keys.len() == y.keys.len()
                && x.keys
                    .iter()
                    .enumerate()
                    .all(|(i, k)| y.get(k).is_some_and(|v| key_eq(v, &x.vals[i])))
        }
        _ => equal(a, b),
    }
}

// ---- equality and ordering ----

pub fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Unit, Value::Unit) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::SText(x), Value::SText(y)) => x.len == y.len && x.buf[..x.len as usize] == y.buf[..y.len as usize],
        (Value::Text(x), Value::Text(y)) => Rc::ptr_eq(x, y) || x.s == y.s,
        (Value::SText(_), Value::Text(_)) | (Value::Text(_), Value::SText(_)) => false,
        (Value::List(x), Value::List(y)) => {
            Rc::ptr_eq(x, y) || x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| equal(p, q))
        }
        (Value::Tag(x), Value::Tag(y)) => x == y,
        (Value::SomeI(x), Value::SomeI(y)) => x == y,
        (Value::SomeS(x), Value::SomeS(y)) => x.len == y.len && x.buf[..x.len as usize] == y.buf[..y.len as usize],
        (Value::Data(x), Value::Data(y)) => {
            x.ctor == y.ctor && x.fields().iter().zip(y.fields()).all(|(p, q)| equal(p, q))
        }
        (Value::Set(x), Value::Set(y)) => x.items.len() == y.items.len() && x.items.iter().all(|i| y.has(i)),
        (Value::Map(x), Value::Map(y)) => {
            x.keys.len() == y.keys.len()
                && x.keys
                    .iter()
                    .enumerate()
                    .all(|(i, k)| y.get(k).is_some_and(|v| equal(v, &x.vals[i])))
        }
        (Value::Range(x), Value::Range(y)) => x == y,
        (Value::Heap(x), Value::Heap(y)) => Rc::ptr_eq(x, y),
        (Value::Func(x), Value::Func(y)) => Rc::ptr_eq(x, y),
        (Value::Builtin(x), Value::Builtin(y)) => x == y,
        _ => false,
    }
}

/// Orders values of the same kind; lists and records compare lexicographically. The error is an
/// E-RT-TYPE message.
pub fn compare(a: &Value, b: &Value) -> Result<Ordering, String> {
    Ok(match (a, b) {
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Float(x), Value::Float(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (Value::Unit, Value::Unit) => Ordering::Equal,
        _ if a.is_text() && b.is_text() => a.str().cmp(b.str()),
        (Value::List(x), Value::List(y)) => {
            for (p, q) in x.iter().zip(y.iter()) {
                let c = compare(p, q)?;
                if c != Ordering::Equal {
                    return Ok(c);
                }
            }
            x.len().cmp(&y.len())
        }
        _ if a.tag().is_some() && b.tag().is_some() => {
            let (ta, tb) = (a.tag().unwrap(), b.tag().unwrap());
            if ta != tb {
                return Ok(ta.cmp(&tb));
            }
            return a.with_fields(|fa| {
                b.with_fields(|fb| {
                    for (p, q) in fa.iter().zip(fb) {
                        let c = compare(p, q)?;
                        if c != Ordering::Equal {
                            return Ok(c);
                        }
                    }
                    Ok(Ordering::Equal)
                })
            });
        }
        _ if a.kind() != b.kind() => {
            return Err(format!("cannot compare {} with {}", a.kind().name(), b.kind().name()));
        }
        _ => return Err(format!("values of kind {} cannot be ordered", a.kind().name())),
    })
}

// ---- display ----

/// Renders v as a Locus literal (text is quoted).
pub fn show(p: &Program, v: &Value) -> String {
    let mut s = String::new();
    show_into(p, &mut s, v);
    s
}

/// Renders v for printing: like show, but top-level text is not quoted.
pub fn display(p: &Program, v: &Value) -> String {
    match v.as_str() {
        Some(s) => s.to_string(),
        None => show(p, v),
    }
}

pub fn show_into(p: &Program, sb: &mut String, v: &Value) {
    match v {
        Value::Unit => sb.push_str("unit"),
        Value::Bool(b) => sb.push_str(if *b { "true" } else { "false" }),
        Value::Int(n) => {
            let _ = write!(sb, "{n}");
        }
        Value::Float(f) => {
            let s = format_float(*f);
            sb.push_str(&s);
            if !s.contains(['.', 'e', 'E', 'n']) {
                sb.push_str(".0");
            }
        }
        Value::SText(_) | Value::Text(_) => go_quote(v.str(), sb),
        Value::List(l) => {
            sb.push('[');
            for (i, x) in l.iter().enumerate() {
                if i > 0 {
                    sb.push_str(", ");
                }
                show_into(p, sb, x);
            }
            sb.push(']');
        }
        Value::Set(s) => {
            sb.push_str("set_of([");
            for (i, x) in s.items.iter().enumerate() {
                if i > 0 {
                    sb.push_str(", ");
                }
                show_into(p, sb, x);
            }
            sb.push_str("])");
        }
        Value::Map(m) => {
            sb.push_str("map_of([");
            for i in 0..m.keys.len() {
                if i > 0 {
                    sb.push_str(", ");
                }
                sb.push_str("Pair { first: ");
                show_into(p, sb, &m.keys[i]);
                sb.push_str(", second: ");
                show_into(p, sb, &m.vals[i]);
                sb.push_str(" }");
            }
            sb.push_str("])");
        }
        Value::Heap(h) => {
            let _ = write!(sb, "<heap of {}>", h.prios.len());
        }
        Value::Range(r) => {
            let _ = write!(sb, "{}..{}", r.0, r.1);
        }
        Value::Tag(t) => sb.push_str(&p.ctors[*t as usize].name),
        Value::Data(_) | Value::SomeI(_) | Value::SomeS(_) => v.with_fields(|fs| {
            let ci = &p.ctors[v.tag().unwrap() as usize];
            sb.push_str(&ci.name);
            if ci.is_record {
                sb.push_str(" { ");
                for (i, x) in fs.iter().enumerate() {
                    if i > 0 {
                        sb.push_str(", ");
                    }
                    sb.push_str(&ci.fields[i]);
                    sb.push_str(": ");
                    show_into(p, sb, x);
                }
                sb.push_str(" }");
                return;
            }
            sb.push('(');
            for (i, x) in fs.iter().enumerate() {
                if i > 0 {
                    sb.push_str(", ");
                }
                show_into(p, sb, x);
            }
            sb.push(')');
        }),
        Value::Func(c) => {
            let _ = write!(sb, "<fn {}>", p.protos[c.proto as usize].name);
        }
        Value::Builtin(b) => {
            let _ = write!(sb, "<builtin {}>", crate::builtins::BUILTINS[*b as usize].name);
        }
    }
}

/// Formats a Float as Go's strconv.FormatFloat(f, 'g', -1, 64): the shortest digits that read back
/// exactly, in exponent form when the exponent is below -4 or at least 6.
pub fn format_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "+Inf".into() } else { "-Inf".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    // Rust's `{:e}` gives the shortest round-trip digits: "1.2345e-7", "5e0".
    let e = format!("{:e}", f.abs());
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let neg = if f < 0.0 { "-" } else { "" };
    let nd = digits.len() as i32;
    if !(-4..6).contains(&exp) {
        let mut s = String::from(neg);
        s.push_str(&digits[..1]);
        if digits.len() > 1 {
            s.push('.');
            s.push_str(&digits[1..]);
        }
        let _ = write!(s, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
        return s;
    }
    let mut s = String::from(neg);
    if exp < 0 {
        s.push_str("0.");
        for _ in 0..(-exp - 1) {
            s.push('0');
        }
        s.push_str(&digits);
    } else if exp + 1 >= nd {
        s.push_str(&digits);
        for _ in 0..(exp + 1 - nd) {
            s.push('0');
        }
    } else {
        s.push_str(&digits[..(exp + 1) as usize]);
        s.push('.');
        s.push_str(&digits[(exp + 1) as usize..]);
    }
    s
}

/// Quotes text as Go's strconv.Quote does.
pub fn go_quote(s: &str, sb: &mut String) {
    sb.push('"');
    for c in s.chars() {
        match c {
            '"' => sb.push_str("\\\""),
            '\\' => sb.push_str("\\\\"),
            '\n' => sb.push_str("\\n"),
            '\t' => sb.push_str("\\t"),
            '\r' => sb.push_str("\\r"),
            '\u{7}' => sb.push_str("\\a"),
            '\u{8}' => sb.push_str("\\b"),
            '\u{c}' => sb.push_str("\\f"),
            '\u{b}' => sb.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(sb, "\\x{:02x}", c as u32);
            }
            c if (0x80..0xa0).contains(&(c as u32)) || c == '\u{ad}' || c == '\u{feff}' => {
                let _ = write!(sb, "\\u{:04x}", c as u32);
            }
            c => sb.push(c),
        }
    }
    sb.push('"');
}
