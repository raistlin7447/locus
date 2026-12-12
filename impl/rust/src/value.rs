//! Runtime values. A `Value` is 16 bytes: Unit, Bool, Int, Float, short Text and constructors without
//! fields are stored inline; everything else is reference counted. Collections have value semantics by
//! copy-on-write: a mutation through a var calls `Rc::make_mut`, which copies only when the collection
//! is shared, so a var that is the only holder is changed in place.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt::Write as _;
use std::rc::Rc;

use crate::bytecode::Program;
use crate::compiler::SOME_ID;

/// Texts up to this many bytes live inside the Value.
pub const SMALL: usize = 14;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct SmallStr {
    len: u8,
    buf: [u8; SMALL],
}

/// The bytes past `len` are always zero, so two SmallStrs are equal texts exactly when all 15 of their
/// bytes are equal: two overlapping 8-byte compares, with no `memcmp` call.
impl PartialEq for SmallStr {
    #[inline(always)]
    fn eq(&self, o: &SmallStr) -> bool {
        self.word(0) == o.word(0) && self.word(7) == o.word(7)
    }
}

impl SmallStr {
    /// The 8 bytes at `at` (0 or 7) of the 15 that make up a SmallStr, its length byte first.
    #[inline(always)]
    fn word(&self, at: usize) -> u64 {
        debug_assert!(at <= 7);
        // SAFETY: a SmallStr is 15 initialized bytes, so reads at 0..8 and 7..15 stay inside it.
        unsafe { std::ptr::read_unaligned((self as *const SmallStr as *const u8).add(at) as *const u64) }
    }

    /// Hash as a map key: its two words, which hold every byte (the ones past `len` are zero).
    #[inline(always)]
    fn key_hash(&self) -> u64 {
        mix(self.word(0).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ self.word(7))
    }
}

impl Eq for SmallStr {}

const _: () = assert!(std::mem::size_of::<SmallStr>() == 1 + SMALL && SMALL + 1 == 15);

/// repr(C): native code reads s at a fixed offset (native.rs).
#[repr(C)]
pub struct TextObj {
    /// Length in code points, so `length` is O(1) and ASCII text (n == s.len()) slices by byte.
    pub n: usize,
    pub s: String,
}

/// The variants that own nothing come first, so one comparison of the tag tells whether a value holds an
/// `Rc` (see `holds_rc`): writing over or copying the others needs no drop or reference count.
///
/// `repr(u8)` fixes the layout: the tag is byte 0 and each variant's fields follow in order, so the VM
/// can write an Int, Float or Bool as one 16-byte store (`set_int`).
#[derive(Default)]
#[repr(u8)]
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
    /// A constructor value other than `Some` with two fields that are each an Int that fits an i32 or
    /// a one-character ASCII Text (AoC day 3's `Point(r, c)`, probed in a Set millions of times; day 4's
    /// `Pair(i, c)`), or with one Int field: no object, and a Set key hashes as two words. Rec2's first
    /// word is the constructor id with REC_CHAR0/REC_CHAR1 set for a field that is a character, kept
    /// as its code. Every constructor path packs these (`Value::rec2`, `Value::rec1`), so equal values
    /// have the same variant.
    Rec2(u32, i32, i32),
    Rec1(u32, i64),
    Text(Rc<TextObj>),
    List(Rc<Vec<Value>>),
    Map(Rc<MapObj>),
    Set(Rc<SetObj>),
    Heap(Rc<HeapObj>),
    Grid(Rc<GridObj>),
    Range(Rc<(i64, i64)>),
    Data(Rc<DataObj>),
    Func(Rc<Closure>),
    /// An exact rational (frac.rs): the numerator and the positive denominator, reduced.
    Frac(Rc<(i64, i64)>),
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
                | Value::Rec2(..)
                | Value::Rec1(..)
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

    /// Replaces the value with the one whose two 8-byte words are lo and hi, in one 16-byte store. A
    /// handler that writes a fresh Int as a tag byte and a payload word, followed by one that copies the
    /// register whole, stalls the CPU's store forwarding (a 16-byte load cannot take its bytes from two
    /// stores): about 12 cycles a time on AoC day 4's loop.
    #[inline(always)]
    fn set_words(&mut self, lo: u64, hi: u64) {
        if self.holds_rc() {
            *self = Value::Unit;
        }
        #[cfg(target_arch = "x86_64")]
        // SAFETY: lo and hi are a valid Value without an Rc in the repr(u8) layout (the callers below),
        // and the old value owns nothing now.
        unsafe {
            use std::arch::x86_64::{__m128i, _mm_set_epi64x, _mm_storeu_si128};
            _mm_storeu_si128(self as *mut Value as *mut __m128i, _mm_set_epi64x(hi as i64, lo as i64));
        }
        #[cfg(not(target_arch = "x86_64"))]
        // SAFETY: as above.
        unsafe {
            std::ptr::write(self as *mut Value as *mut [u64; 2], [lo, hi]);
        }
    }

    #[inline(always)]
    pub fn set_int(&mut self, n: i64) {
        self.set_words(TAG_INT as u64, n as u64);
    }

    #[inline(always)]
    pub fn set_float(&mut self, f: f64) {
        self.set_words(TAG_FLOAT as u64, f.to_bits());
    }

    /// Replaces the value with the one-character Text of ASCII code c.
    #[inline(always)]
    pub fn set_ascii(&mut self, c: u8) {
        self.set_words(TAG_STEXT as u64 | 1 << 8 | (c as u64) << 16, 0);
    }

    /// Replaces the value with field i of a Rec2 whose first word is cl, in one store.
    #[inline(always)]
    pub fn set_rec2_field(&mut self, cl: u32, x: i32, i: usize) {
        if cl & (REC_CHAR0 >> i) != 0 {
            self.set_ascii(x as u8);
        } else {
            self.set_int(x as i64);
        }
    }

    #[inline(always)]
    pub fn set_bool(&mut self, b: bool) {
        self.set_words(TAG_BOOL as u64 | (b as u64) << 8, 0);
    }

    /// Replaces the value with Some(x) for a short Text x, in one 16-byte store: SomeS has SText's bytes
    /// with another tag. False, with nothing written, when x is not a short Text.
    #[inline(always)]
    pub fn set_some_stext(&mut self, x: &Value) -> bool {
        if !matches!(x, Value::SText(_)) {
            return false;
        }
        // SAFETY: an SText has no padding: tag, len and buf fill its 16 bytes.
        let [lo, hi] = unsafe { std::ptr::read(x as *const Value as *const [u64; 2]) };
        self.set_words(lo & !0xFF | TAG_SOME_S as u64, hi);
        true
    }

    #[inline(never)]
    fn clone_rc(&self) -> Value {
        match self {
            Value::Text(x) => Value::Text(x.clone()),
            Value::List(x) => Value::List(x.clone()),
            Value::Map(x) => Value::Map(x.clone()),
            Value::Set(x) => Value::Set(x.clone()),
            Value::Heap(x) => Value::Heap(x.clone()),
            Value::Grid(x) => Value::Grid(x.clone()),
            Value::Range(x) => Value::Range(x.clone()),
            Value::Data(x) => Value::Data(x.clone()),
            Value::Func(x) => Value::Func(x.clone()),
            Value::Frac(x) => Value::Frac(x.clone()),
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

/// Tags of the repr(u8) layout, in declaration order (checked by a test).
pub const TAG_BOOL: u8 = 1;
pub const TAG_INT: u8 = 2;
pub const TAG_FLOAT: u8 = 3;
pub const TAG_STEXT: u8 = 4;
pub const TAG_SOME_S: u8 = 8;

/// Flags in a Rec2's first word: field 0 or 1 is a one-character Text. The rest is the constructor id.
pub const REC_CHAR0: u32 = 1 << 31;
pub const REC_CHAR1: u32 = 1 << 30;
pub const REC_CTOR: u32 = REC_CHAR1 - 1;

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
    Grid,
    Range,
    Data,
    Func,
    Frac,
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
            Kind::Grid => "Grid",
            Kind::Range => "Range",
            Kind::Data => "Data",
            Kind::Func => "Fn",
            Kind::Frac => "Frac",
        }
    }
}

/// repr(C): native code reads proto and caps at fixed offsets (native.rs).
#[repr(C)]
pub struct Closure {
    pub proto: u32,
    pub caps: Vec<Value>,
}

/// A constructor value with fields. Up to two fields are stored in the object itself.
#[derive(Clone)]
/// repr(C): native code reads ctor first (native.rs).
#[repr(C)]
pub struct DataObj {
    pub ctor: u32,
    pub f: Fields,
}

/// repr(u8): native code reads the variant and the fields at fixed offsets (native.rs).
#[derive(Clone)]
#[repr(u8)]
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

    /// A short Text of len bytes (at most SMALL), the low bytes of w, whose other bytes are zero.
    #[inline]
    pub fn small_text(len: usize, w: u128) -> Value {
        let mut buf = [0u8; SMALL];
        buf.copy_from_slice(&w.to_le_bytes()[..SMALL]);
        Value::SText(SmallStr { len: len as u8, buf })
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
        match fields.len() {
            1 => Value::rec1(ctor, fields.pop().unwrap()),
            2 => {
                let b = fields.pop().unwrap();
                Value::rec2(ctor, fields.pop().unwrap(), b)
            }
            _ => Value::Data(Rc::new(DataObj::new(ctor, fields))),
        }
    }

    /// ctor(a, b) for any constructor but `Some`, packed when each field is a small Int or a
    /// one-character ASCII Text.
    #[inline(always)]
    pub fn rec2(ctor: u32, a: Value, b: Value) -> Value {
        if let (Value::Int(x), Value::Int(y)) = (&a, &b)
            && let (Ok(x), Ok(y)) = (i32::try_from(*x), i32::try_from(*y))
        {
            return Value::Rec2(ctor, x, y);
        }
        Value::rec2_chars(ctor, a, b)
    }

    #[inline(never)]
    fn rec2_chars(ctor: u32, a: Value, b: Value) -> Value {
        if let (Some((x, cx)), Some((y, cy))) = (a.rec_slot(), b.rec_slot()) {
            let flags = if cx { REC_CHAR0 } else { 0 } | if cy { REC_CHAR1 } else { 0 };
            return Value::Rec2(ctor | flags, x, y);
        }
        Value::Data(Rc::new(DataObj::two(ctor, a, b)))
    }

    /// The value as a Rec2 field: its bits, and whether it is a character.
    fn rec_slot(&self) -> Option<(i32, bool)> {
        match self {
            Value::Int(n) => i32::try_from(*n).ok().map(|x| (x, false)),
            Value::SText(t) if t.len == 1 && t.buf[0] < 0x80 => Some((t.buf[0] as i32, true)),
            _ => None,
        }
    }

    /// Field i of a Rec2 whose first word is cl.
    #[inline(always)]
    pub fn rec2_field(cl: u32, x: i32, i: usize) -> Value {
        if cl & (REC_CHAR0 >> i) != 0 {
            Value::ascii(x as u8)
        } else {
            Value::Int(x as i64)
        }
    }

    /// ctor(a) for any constructor but `Some`, packed when the field is an Int.
    #[inline]
    pub fn rec1(ctor: u32, a: Value) -> Value {
        match a {
            Value::Int(x) => Value::Rec1(ctor, x),
            a => Value::Data(Rc::new(DataObj::one(ctor, a))),
        }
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
        Value::rec2(crate::compiler::PAIR_ID, a, b)
    }

    /// Pos(r, c).
    #[inline]
    pub fn pos(r: i64, c: i64) -> Value {
        Value::rec2(crate::compiler::POS_ID, Value::Int(r), Value::Int(c))
    }

    /// The row and column of a Pos, or None for any other value.
    #[inline(always)]
    pub fn as_pos(&self) -> Option<(i64, i64)> {
        match self {
            Value::Rec2(crate::compiler::POS_ID, r, c) => Some((*r as i64, *c as i64)),
            Value::Data(d) if d.ctor == crate::compiler::POS_ID => match d.fields() {
                [Value::Int(r), Value::Int(c)] => Some((*r, *c)),
                _ => None,
            },
            _ => None,
        }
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
            Value::Grid(_) => Kind::Grid,
            Value::Range(_) => Kind::Range,
            Value::Tag(_) | Value::Data(_) | Value::SomeI(_) | Value::SomeS(_) | Value::Rec2(..) | Value::Rec1(..) => {
                Kind::Data
            }
            Value::Func(_) | Value::Builtin(_) => Kind::Func,
            Value::Frac(_) => Kind::Frac,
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
            Value::Rec2(c, ..) => Some(*c & REC_CTOR),
            Value::Rec1(c, _) => Some(*c),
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
            Value::Rec2(c, a, b) => f(&[Value::rec2_field(*c, *a, 0), Value::rec2_field(*c, *b, 1)]),
            Value::Rec1(_, a) => f(&[Value::Int(*a)]),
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
            Value::Rec2(c, a, b) => Value::rec2_field(*c, if i == 0 { *a } else { *b }, i),
            Value::Rec1(_, a) => Value::Int(*a),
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

    /// Finds k, or records it at position `at` (the caller appends it) and returns None. Positions
    /// marked in `dead` are removed keys.
    pub fn find_or_put(&mut self, keys: &[Value], dead: &[bool], k: &Value, at: usize) -> Option<usize> {
        if (self.used + 1) * 2 > self.slots.len() {
            self.grow(keys, dead);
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

    /// Rebuilds the index for the live keys.
    fn grow(&mut self, keys: &[Value], dead: &[bool]) {
        let live = keys.len() - dead.iter().filter(|d| **d).count();
        let mut n = 8;
        while n < (live + 1) * 4 {
            n *= 2;
        }
        self.slots = vec![0; n];
        self.used = live;
        let mask = n - 1;
        for (p, k) in keys.iter().enumerate() {
            if dead.get(p).copied().unwrap_or(false) {
                continue;
            }
            let mut i = self.start(key_hash(k));
            while self.slots[i] != 0 {
                i = (i + 1) & mask;
            }
            self.slots[i] = p as u32 + 1;
        }
    }
}

/// Removed keys leave a hole (a tombstone) so the others keep their places: iteration stays in
/// insertion order, and `remove` is O(1). Holes are dropped when the last key goes, and the arrays are
/// compacted once holes make up half of them. Readers go through `len`, `live`, `iter` and `is_live`,
/// never the raw arrays' length.
#[derive(Clone, Default)]
struct Holes {
    /// Empty while there are no holes; otherwise one flag per position.
    dead: Vec<bool>,
    count: usize,
}

impl Holes {
    #[inline]
    fn is_dead(&self, i: usize) -> bool {
        self.count > 0 && self.dead[i]
    }

    fn mark(&mut self, i: usize, len: usize) {
        if self.dead.is_empty() {
            self.dead = vec![false; len];
        }
        self.dead[i] = true;
        self.count += 1;
    }

    fn pushed(&mut self) {
        if !self.dead.is_empty() {
            self.dead.push(false);
        }
    }

    fn popped(&mut self, len: usize) {
        if !self.dead.is_empty() {
            self.dead.truncate(len);
        }
    }

    /// Whether the arrays of this length should be compacted now.
    fn too_many(&self, len: usize) -> bool {
        self.count >= 16 && self.count * 2 >= len
    }
}

/// Keeps the entries of `xs` whose positions are live.
fn retain_live(xs: &mut Vec<Value>, dead: &[bool]) {
    let mut i = 0;
    xs.retain(|_| {
        i += 1;
        !dead[i - 1]
    });
}

#[derive(Clone, Default)]
pub struct MapObj {
    keys: Vec<Value>,
    vals: Vec<Value>,
    idx: KeyIndex,
    holes: Holes,
    /// empty_map(d)'s d: what m[k] reads, and m[k].push(x) or m[k] += 1 starts from, for a missing k.
    pub dflt: Option<Value>,
}

impl MapObj {
    /// The map of keys, all different, to vals, in order: the index is built without comparing keys.
    pub fn from_distinct(keys: Vec<Value>, vals: Vec<Value>) -> MapObj {
        let mut idx = KeyIndex::default();
        idx.grow(&keys, &[]);
        MapObj {
            keys,
            vals,
            idx,
            ..MapObj::default()
        }
    }

    pub fn get(&self, k: &Value) -> Option<&Value> {
        self.idx.find(&self.keys, k).map(|i| &self.vals[i])
    }

    pub fn pos(&self, k: &Value) -> Option<usize> {
        self.idx.find(&self.keys, k)
    }

    pub fn contains(&self, k: &Value) -> bool {
        self.idx.find(&self.keys, k).is_some()
    }

    pub fn len(&self) -> usize {
        self.keys.len() - self.holes.count
    }

    /// The number of positions, holes included: bfs and loops walk positions 0..slots().
    pub fn slots(&self) -> usize {
        self.keys.len()
    }

    #[inline]
    pub fn is_live(&self, i: usize) -> bool {
        !self.holes.is_dead(i)
    }

    pub fn key_at(&self, i: usize) -> &Value {
        &self.keys[i]
    }

    pub fn val_at(&self, i: usize) -> &Value {
        &self.vals[i]
    }

    pub fn val_at_mut(&mut self, i: usize) -> &mut Value {
        &mut self.vals[i]
    }

    /// The live keys and values, in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&Value, &Value)> {
        (0..self.keys.len())
            .filter(|&i| self.is_live(i))
            .map(|i| (&self.keys[i], &self.vals[i]))
    }

    /// The live keys, borrowed when there are no holes.
    pub fn live_keys(&self) -> Cow<'_, [Value]> {
        if self.holes.count == 0 {
            Cow::Borrowed(&self.keys)
        } else {
            Cow::Owned(self.iter().map(|(k, _)| k.clone()).collect())
        }
    }

    pub fn live_vals(&self) -> Vec<Value> {
        self.iter().map(|(_, v)| v.clone()).collect()
    }

    pub fn has_holes(&self) -> bool {
        self.holes.count > 0
    }

    /// A copy without holes.
    pub fn compacted(&self) -> MapObj {
        let mut m = self.clone();
        m.compact();
        m
    }

    fn compact(&mut self) {
        if self.holes.count == 0 {
            return;
        }
        retain_live(&mut self.keys, &self.holes.dead);
        retain_live(&mut self.vals, &self.holes.dead);
        self.holes = Holes::default();
        self.idx.grow(&self.keys, &[]);
    }

    pub fn set(&mut self, k: Value, v: Value) {
        match self.idx.find_or_put(&self.keys, &self.holes.dead, &k, self.keys.len()) {
            Some(i) => self.vals[i] = v,
            None => {
                self.keys.push(k);
                self.vals.push(v);
                self.holes.pushed();
            }
        }
    }

    /// The position of k, inserting `with()` first when it is missing.
    pub fn entry(&mut self, k: &Value, with: impl FnOnce() -> Value) -> usize {
        match self.idx.find_or_put(&self.keys, &self.holes.dead, k, self.keys.len()) {
            Some(i) => i,
            None => {
                self.keys.push(k.clone());
                self.vals.push(with());
                self.holes.pushed();
                self.keys.len() - 1
            }
        }
    }

    /// Keeps the keys at the positions where keep is true (false at holes), in order, and drops every
    /// hole.
    pub fn keep_where(&mut self, keep: &[bool]) {
        let drop: Vec<bool> = keep.iter().map(|k| !k).collect();
        retain_live(&mut self.keys, &drop);
        retain_live(&mut self.vals, &drop);
        self.holes = Holes::default();
        self.idx.grow(&self.keys, &[]);
    }

    pub fn remove(&mut self, k: &Value) -> bool {
        let Some(i) = self.idx.find(&self.keys, k) else {
            return false;
        };
        self.idx.delete(k, i);
        if i + 1 == self.keys.len() {
            // The last key: pop it, and any holes it leaves at the end.
            self.keys.pop();
            self.vals.pop();
            while self.holes.count > 0 && self.holes.dead[self.keys.len() - 1] {
                self.keys.pop();
                self.vals.pop();
                self.holes.count -= 1;
            }
            self.holes.popped(self.keys.len());
            if self.holes.count == 0 {
                self.holes.dead.clear();
            }
            return true;
        }
        self.keys[i] = Value::Unit;
        self.vals[i] = Value::Unit;
        self.holes.mark(i, self.keys.len());
        if self.holes.too_many(self.keys.len()) {
            self.compact();
        }
        true
    }
}

#[derive(Clone, Default)]
pub struct SetObj {
    items: Vec<Value>,
    idx: KeyIndex,
    holes: Holes,
}

impl SetObj {
    pub fn has(&self, v: &Value) -> bool {
        self.idx.find(&self.items, v).is_some()
    }

    pub fn len(&self) -> usize {
        self.items.len() - self.holes.count
    }

    pub fn slots(&self) -> usize {
        self.items.len()
    }

    #[inline]
    pub fn is_live(&self, i: usize) -> bool {
        !self.holes.is_dead(i)
    }

    pub fn item_at(&self, i: usize) -> &Value {
        &self.items[i]
    }

    /// The live elements, in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &Value> {
        (0..self.items.len())
            .filter(|&i| self.is_live(i))
            .map(|i| &self.items[i])
    }

    /// The live elements, borrowed when there are no holes.
    pub fn live(&self) -> Cow<'_, [Value]> {
        if self.holes.count == 0 {
            Cow::Borrowed(&self.items)
        } else {
            Cow::Owned(self.iter().cloned().collect())
        }
    }

    pub fn has_holes(&self) -> bool {
        self.holes.count > 0
    }

    /// A copy without holes.
    pub fn compacted(&self) -> SetObj {
        let mut s = self.clone();
        s.compact();
        s
    }

    fn compact(&mut self) {
        if self.holes.count == 0 {
            return;
        }
        retain_live(&mut self.items, &self.holes.dead);
        self.holes = Holes::default();
        self.idx.grow(&self.items, &[]);
    }

    pub fn add(&mut self, v: Value) -> bool {
        if self
            .idx
            .find_or_put(&self.items, &self.holes.dead, &v, self.items.len())
            .is_some()
        {
            return false;
        }
        self.items.push(v);
        self.holes.pushed();
        true
    }

    /// Keeps the elements at the positions where keep is true (false at holes), in order, and drops
    /// every hole.
    pub fn keep_where(&mut self, keep: &[bool]) {
        let drop: Vec<bool> = keep.iter().map(|k| !k).collect();
        retain_live(&mut self.items, &drop);
        self.holes = Holes::default();
        self.idx.grow(&self.items, &[]);
    }

    pub fn remove(&mut self, v: &Value) -> bool {
        let Some(i) = self.idx.find(&self.items, v) else {
            return false;
        };
        self.idx.delete(v, i);
        if i + 1 == self.items.len() {
            self.items.pop();
            while self.holes.count > 0 && self.holes.dead[self.items.len() - 1] {
                self.items.pop();
                self.holes.count -= 1;
            }
            self.holes.popped(self.items.len());
            if self.holes.count == 0 {
                self.holes.dead.clear();
            }
            return true;
        }
        self.items[i] = Value::Unit;
        self.holes.mark(i, self.items.len());
        if self.holes.too_many(self.items.len()) {
            self.compact();
        }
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

/// A rectangle of cells kept row by row in one Vec: the cell at row r, column c is cells[r * cols + c].
/// repr(C): native code reads rows, cols and cells at fixed offsets (native.rs).
#[derive(Clone, Default)]
#[repr(C)]
pub struct GridObj {
    pub rows: usize,
    pub cols: usize,
    pub cells: Vec<Value>,
}

impl GridObj {
    /// The index in cells of position (r, c), or None when it is outside the grid.
    #[inline(always)]
    pub fn at(&self, r: i64, c: i64) -> Option<usize> {
        if (r as u64) < self.rows as u64 && (c as u64) < self.cols as u64 {
            Some(r as usize * self.cols + c as usize)
        } else {
            None
        }
    }

    /// Whether every cell is a one-character Text other than a line break, so that grid(text) rebuilds
    /// the grid from how it prints.
    fn chars_only(&self) -> bool {
        self.cols > 0
            && self.cells.iter().all(|x| {
                x.as_str()
                    .is_some_and(|s| s.chars().count() == 1 && s != "\n" && s != "\r")
            })
    }
}

/// A min-heap on priority: (priority, value) entries in one Vec, a binary heap. Every Locus Heap runs
/// the same sift steps (Go's too), so entries with equal priorities leave in the same order everywhere.
/// repr(C) puts the Vec first, whose length native code reads.
#[derive(Clone, Default)]
#[repr(C)]
pub struct HeapObj {
    items: Vec<(Value, Value)>,
    /// How many priorities are not Ints. While none are, an Int priority's push and every pop compare
    /// raw Ints, which cannot fail.
    others: usize,
}

/// The Int of a priority that is one.
#[inline(always)]
fn prio(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        _ => unreachable!("a Heap of Int priorities holds another value"),
    }
}

/// An entry of a Heap of Int priorities held out of its slot while sifting, as std's BinaryHeap does:
/// the entries it passes move into the hole one at a time, and it goes into the hole's last place when
/// dropped (on a panic too), so each step writes one entry where a swap writes two.
struct Hole<'a> {
    items: &'a mut [(Value, Value)],
    held: std::mem::ManuallyDrop<(Value, Value)>,
    pos: usize,
}

impl<'a> Hole<'a> {
    fn new(items: &'a mut [(Value, Value)], pos: usize) -> Self {
        // SAFETY: pos is inside items; the slot is a hole until drop writes it back.
        let held = std::mem::ManuallyDrop::new(unsafe { std::ptr::read(&items[pos]) });
        Hole { items, held, pos }
    }

    /// The priority of the entry at i, which is not the hole.
    fn key(&self, i: usize) -> i64 {
        prio(&self.items[i].0)
    }

    /// Moves the entry at i, which is not the hole, into the hole; the hole goes to i.
    fn fill_from(&mut self, i: usize) {
        assert!(i < self.items.len() && i != self.pos);
        let p = self.items.as_mut_ptr();
        // SAFETY: both are inside items and distinct, and the hole's old value was moved out.
        unsafe { std::ptr::copy_nonoverlapping(p.add(i), p.add(self.pos), 1) };
        self.pos = i;
    }
}

impl Drop for Hole<'_> {
    fn drop(&mut self) {
        // SAFETY: the slot at pos was moved out (by new or fill_from) and is filled once, here.
        unsafe { std::ptr::write(&mut self.items[self.pos], std::mem::ManuallyDrop::take(&mut self.held)) };
    }
}

impl HeapObj {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, p: Value, v: Value) -> Result<(), String> {
        let mut i = self.items.len();
        if let Value::Int(k) = p
            && self.others == 0
        {
            self.items.push((p, v));
            let mut h = Hole::new(&mut self.items, i);
            while h.pos > 0 {
                let parent = (h.pos - 1) / 2;
                if k >= h.key(parent) {
                    break;
                }
                h.fill_from(parent);
            }
            return Ok(());
        }
        if !matches!(p, Value::Int(_)) {
            self.others += 1;
        }
        self.items.push((p, v));
        while i > 0 {
            let parent = (i - 1) / 2;
            if compare(&self.items[i].0, &self.items[parent].0)? != Ordering::Less {
                break;
            }
            self.items.swap(i, parent);
            i = parent;
        }
        Ok(())
    }

    /// The entry with the least priority, taken out; the caller checked the heap is not empty.
    pub fn pop(&mut self) -> Result<(Value, Value), String> {
        // The last entry takes the first's place, then sifts down.
        let last = self.items.pop().unwrap();
        if self.items.is_empty() {
            if !matches!(last.0, Value::Int(_)) {
                self.others -= 1;
            }
            return Ok(last);
        }
        let top = std::mem::replace(&mut self.items[0], last);
        let n = self.items.len();
        let mut i = 0;
        if self.others == 0 {
            let x = prio(&self.items[0].0);
            let mut h = Hole::new(&mut self.items, 0);
            loop {
                let l = 2 * h.pos + 1;
                if l >= n {
                    break;
                }
                let (mut m, mut least) = (h.pos, x);
                let pl = h.key(l);
                if pl < least {
                    (m, least) = (l, pl);
                }
                if l + 1 < n && h.key(l + 1) < least {
                    m = l + 1;
                }
                if m == h.pos {
                    break;
                }
                h.fill_from(m);
            }
            return Ok(top);
        }
        if !matches!(top.0, Value::Int(_)) {
            self.others -= 1;
        }
        loop {
            let (l, r) = (2 * i + 1, 2 * i + 2);
            let mut m = i;
            if l < n && compare(&self.items[l].0, &self.items[m].0)? == Ordering::Less {
                m = l;
            }
            if r < n && compare(&self.items[r].0, &self.items[m].0)? == Ordering::Less {
                m = r;
            }
            if m == i {
                break;
            }
            self.items.swap(i, m);
            i = m;
        }
        Ok(top)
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
        Value::SText(s) => s.key_hash(),
        Value::Text(_) => {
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
        Value::Rec2(c, a, b) => {
            mix(((*a as u32 as u64) << 32 | *b as u32 as u64) ^ (*c as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        }
        Value::Data(_) | Value::SomeI(_) | Value::SomeS(_) | Value::Rec1(..) => v.with_fields(|fs| {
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
            let sum = s.iter().fold(0u64, |a, x| a.wrapping_add(mix(key_hash(x))));
            mix(sum ^ 0x5E7)
        }
        Value::Map(m) => {
            let sum = m.iter().fold(0u64, |a, (k, v)| {
                a.wrapping_add(mix(key_hash(k) ^ key_hash(v).rotate_left(7)))
            });
            mix(sum ^ 0x3A9)
        }
        Value::Range(r) => mix((r.0 as u64).wrapping_mul(31) ^ r.1 as u64),
        Value::Heap(h) => mix(Rc::as_ptr(h) as u64),
        Value::Grid(g) => {
            let mut h = (0x6121u64 + g.rows as u64).wrapping_mul(31) ^ g.cols as u64;
            for x in &g.cells {
                h = (h.rotate_left(17) ^ key_hash(x)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            }
            h
        }
        Value::Func(f) => mix(Rc::as_ptr(f) as u64),
        Value::Builtin(b) => mix(*b as u64 + 0xB1),
        Value::Frac(f) => mix((f.0 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ f.1 as u64 ^ 0xF4AC),
    }
}

/// Equality of map keys: structural, with Floats compared by their bits.
pub fn key_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::SText(x), Value::SText(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x.to_bits() == y.to_bits(),
        (Value::Data(x), Value::Data(y)) => {
            x.ctor == y.ctor && x.fields().iter().zip(y.fields()).all(|(p, q)| key_eq(p, q))
        }
        (Value::SomeI(x), Value::SomeI(y)) => x == y,
        (Value::Rec2(c, x, y), Value::Rec2(d, p, q)) => c == d && x == p && y == q,
        (Value::List(x), Value::List(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| key_eq(p, q)),
        (Value::Set(x), Value::Set(y)) => x.len() == y.len() && x.iter().all(|i| y.has(i)),
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len() && x.iter().all(|(k, xv)| y.get(k).is_some_and(|v| key_eq(v, xv)))
        }
        _ => equal(a, b),
    }
}

// ---- equality and ordering ----

/// `==` on two Texts. Texts of up to SMALL bytes are always SText, so a short and a long text differ.
#[inline(always)]
pub fn text_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::SText(x), Value::SText(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => Rc::ptr_eq(x, y) || x.s == y.s,
        _ => false,
    }
}

pub fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Unit, Value::Unit) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::SText(x), Value::SText(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => Rc::ptr_eq(x, y) || x.s == y.s,
        (Value::SText(_), Value::Text(_)) | (Value::Text(_), Value::SText(_)) => false,
        (Value::List(x), Value::List(y)) => {
            Rc::ptr_eq(x, y) || x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| equal(p, q))
        }
        (Value::Tag(x), Value::Tag(y)) => x == y,
        (Value::SomeI(x), Value::SomeI(y)) => x == y,
        (Value::SomeS(x), Value::SomeS(y)) => x == y,
        (Value::Rec2(c, x, y), Value::Rec2(d, p, q)) => c == d && x == p && y == q,
        (Value::Rec1(c, x), Value::Rec1(d, p)) => c == d && x == p,
        (Value::Data(x), Value::Data(y)) => {
            x.ctor == y.ctor && x.fields().iter().zip(y.fields()).all(|(p, q)| equal(p, q))
        }
        (Value::Set(x), Value::Set(y)) => x.len() == y.len() && x.iter().all(|i| y.has(i)),
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len() && x.iter().all(|(k, xv)| y.get(k).is_some_and(|v| equal(v, xv)))
        }
        (Value::Range(x), Value::Range(y)) => x == y,
        (Value::Heap(x), Value::Heap(y)) => Rc::ptr_eq(x, y),
        (Value::Grid(x), Value::Grid(y)) => {
            Rc::ptr_eq(x, y)
                || x.rows == y.rows && x.cols == y.cols && x.cells.iter().zip(&y.cells).all(|(p, q)| equal(p, q))
        }
        (Value::Func(x), Value::Func(y)) => Rc::ptr_eq(x, y),
        (Value::Builtin(x), Value::Builtin(y)) => x == y,
        (Value::Frac(x), Value::Frac(y)) => x == y,
        _ => crate::frac::mixed(a, b) && crate::frac::equal(a, b),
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
        (Value::Rec2(c, x, y), Value::Rec2(d, p, q)) if c == d => (x, y).cmp(&(p, q)),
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
        // By shape, then cell by cell in reading order.
        (Value::Grid(x), Value::Grid(y)) => {
            let c = (x.rows, x.cols).cmp(&(y.rows, y.cols));
            if c != Ordering::Equal {
                return Ok(c);
            }
            for (p, q) in x.cells.iter().zip(&y.cells) {
                let c = compare(p, q)?;
                if c != Ordering::Equal {
                    return Ok(c);
                }
            }
            Ordering::Equal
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
        _ if crate::frac::mixed(a, b) => crate::frac::compare(a, b),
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
    if let Value::Grid(g) = v {
        return grid_text(p, g);
    }
    if let Value::Frac(f) = v {
        return crate::frac::text(f.0, f.1);
    }
    match v.as_str() {
        Some(s) => s.to_string(),
        None => show(p, v),
    }
}

/// A Grid as printed: one line per row, Text cells side by side and other cells separated by spaces.
pub fn grid_text(p: &Program, g: &GridObj) -> String {
    let mut sb = String::new();
    let sep = g.cells.first().is_some_and(|x| !x.is_text());
    for r in 0..g.rows {
        if r > 0 {
            sb.push('\n');
        }
        for (c, x) in g.cells[r * g.cols..(r + 1) * g.cols].iter().enumerate() {
            if sep && c > 0 {
                sb.push(' ');
            }
            sb.push_str(&display(p, x));
        }
    }
    sb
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
            for (i, x) in s.iter().enumerate() {
                if i > 0 {
                    sb.push_str(", ");
                }
                show_into(p, sb, x);
            }
            sb.push_str("])");
        }
        Value::Map(m) => {
            sb.push_str("map_of([");
            for (i, (k, v)) in m.iter().enumerate() {
                if i > 0 {
                    sb.push_str(", ");
                }
                sb.push_str("Pair { first: ");
                show_into(p, sb, k);
                sb.push_str(", second: ");
                show_into(p, sb, v);
                sb.push_str(" }");
            }
            sb.push_str("])");
        }
        Value::Heap(h) => {
            let _ = write!(sb, "<heap of {}>", h.len());
        }
        // A call that builds it: grid("#.\n.#"), or grid([[1, 2], [3, 4]]).
        Value::Grid(g) => {
            if g.chars_only() {
                sb.push_str("grid(");
                go_quote(&grid_text(p, g), sb);
                sb.push(')');
                return;
            }
            sb.push_str("grid([");
            for r in 0..g.rows {
                if r > 0 {
                    sb.push_str(", ");
                }
                sb.push('[');
                for (c, x) in g.cells[r * g.cols..(r + 1) * g.cols].iter().enumerate() {
                    if c > 0 {
                        sb.push_str(", ");
                    }
                    show_into(p, sb, x);
                }
                sb.push(']');
            }
            sb.push_str("])");
        }
        Value::Range(r) => {
            let _ = write!(sb, "{}..{}", r.0, r.1);
        }
        Value::Tag(t) => sb.push_str(&p.ctors[*t as usize].name),
        Value::Data(_) | Value::SomeI(_) | Value::SomeS(_) | Value::Rec2(..) | Value::Rec1(..) => v.with_fields(|fs| {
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
        Value::Frac(f) => sb.push_str(&crate::frac::literal(f.0, f.1)),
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
