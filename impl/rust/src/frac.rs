//! Frac: an exact rational, a numerator and a positive denominator with no common factor, both Ints.
//! Every operation is exact on i128 (an operand's parts are below 2^63, so every product and sum below
//! fits), and one whose reduced result does not fit aborts with E-RT-OVERFLOW: the same boundary as Go's
//! int64-then-math/big version. An Int operand (`f * 2`, `f == 0`) is read as n/1.

use std::cmp::Ordering;
use std::rc::Rc;

use crate::ast::BinOp;
use crate::value::Value;
use crate::vm::{R, rt};

/// The Frac n/d, which must already be reduced with d > 0.
pub fn mk(n: i64, d: i64) -> Value {
    Value::Frac(Rc::new((n, d)))
}

/// The numerator and denominator of an Int or a Frac.
pub fn parts(v: &Value) -> Option<(i64, i64)> {
    match v {
        Value::Int(n) => Some((*n, 1)),
        Value::Frac(f) => Some(**f),
        _ => None,
    }
}

/// Whether a and b are a Frac and a Frac or Int, the operands `arith` takes.
pub fn mixed(a: &Value, b: &Value) -> bool {
    (matches!(a, Value::Frac(_)) || matches!(b, Value::Frac(_))) && parts(a).is_some() && parts(b).is_some()
}

/// n/d as `str` writes it: `3/4`, `-3/4`, or `5` for a whole number.
pub fn text(n: i64, d: i64) -> String {
    if d == 1 { n.to_string() } else { format!("{n}/{d}") }
}

/// n/d as a Locus literal: `frac(3, 4)`, `frac(5)`.
pub fn literal(n: i64, d: i64) -> String {
    if d == 1 {
        format!("frac({n})")
    } else {
        format!("frac({n}, {d})")
    }
}

fn operand_text(v: &Value) -> String {
    let (n, d) = parts(v).unwrap_or((0, 1));
    text(n, d)
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The reduced Frac n/d (d != 0), with the sign on the numerator, if it fits.
fn reduce(n: i128, d: i128) -> Option<Value> {
    let (n, d) = if d < 0 { (-n, -d) } else { (n, d) };
    if n == 0 {
        return Some(mk(0, 1));
    }
    let g = gcd(n.unsigned_abs(), d as u128) as i128;
    Some(mk(i64::try_from(n / g).ok()?, i64::try_from(d / g).ok()?))
}

/// `frac(n, d)`.
pub fn new(n: i64, d: i64) -> R<Value> {
    if d == 0 {
        return Err(rt("E-RT-DIV-ZERO", format!("division by zero: frac({n}, 0)")));
    }
    reduce(n as i128, d as i128).ok_or_else(|| rt("E-RT-OVERFLOW", format!("fraction overflow: frac({n}, {d})")))
}

/// `a op b` for two Fracs, or a Frac and an Int.
pub fn arith(op: BinOp, a: &Value, b: &Value) -> R<Value> {
    let ((an, ad), (bn, bd)) = (parts(a).unwrap_or((0, 1)), parts(b).unwrap_or((0, 1)));
    if bn == 0 && op == BinOp::Div {
        return Err(rt(
            "E-RT-DIV-ZERO",
            format!("division by zero: {} / 0", operand_text(a)),
        ));
    }
    if bn == 0 && op == BinOp::Mod {
        return Err(rt("E-RT-DIV-ZERO", format!("modulo by zero: {} % 0", operand_text(a))));
    }
    let (an, ad, bn, bd) = (an as i128, ad as i128, bn as i128, bd as i128);
    let r = match op {
        BinOp::Add => reduce(an * bd + bn * ad, ad * bd),
        BinOp::Sub => reduce(an * bd - bn * ad, ad * bd),
        BinOp::Mul => reduce(an * bn, ad * bd),
        BinOp::Div => reduce(an * bd, ad * bn),
        _ => {
            // a - b*floor(a/b) = floormod(an*bd, bn*ad) / (ad*bd).
            let (x, y) = (an * bd, bn * ad);
            let mut m = x % y;
            if m != 0 && (m < 0) != (y < 0) {
                m += y;
            }
            reduce(m, ad * bd)
        }
    };
    r.ok_or_else(|| {
        let msg = format!(
            "fraction overflow: {} {} {}",
            operand_text(a),
            op.as_str(),
            operand_text(b)
        );
        rt("E-RT-OVERFLOW", msg)
    })
}

/// Orders two Fracs, or a Frac and an Int.
pub fn compare(a: &Value, b: &Value) -> Ordering {
    let ((an, ad), (bn, bd)) = (parts(a).unwrap_or((0, 1)), parts(b).unwrap_or((0, 1)));
    (an as i128 * bd as i128).cmp(&(bn as i128 * ad as i128))
}

/// `==` on two Fracs, or a Frac and an Int; both sides are reduced.
pub fn equal(a: &Value, b: &Value) -> bool {
    parts(a) == parts(b)
}

/// `-f`.
pub fn neg(n: i64, d: i64) -> R<Value> {
    if n == i64::MIN {
        return Err(rt(
            "E-RT-OVERFLOW",
            format!("fraction overflow negating {}", text(n, d)),
        ));
    }
    Ok(mk(-n, d))
}

pub fn floor(n: i64, d: i64) -> i64 {
    n.div_euclid(d)
}

pub fn ceil(n: i64, d: i64) -> i64 {
    n.div_euclid(d) + i64::from(n.rem_euclid(d) != 0)
}

/// Rounds half away from zero, like round on a Float.
pub fn round(n: i64, d: i64) -> i64 {
    if d == 1 {
        return n;
    }
    let (nu, du) = (n.unsigned_abs(), d as u64);
    let (mut q, r) = (nu / du, nu % du);
    if r >= du - r {
        q += 1;
    }
    if n < 0 { -(q as i64) } else { q as i64 }
}

pub fn trunc(n: i64, d: i64) -> i64 {
    n / d
}
