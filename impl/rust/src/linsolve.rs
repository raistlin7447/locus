//! solve(a, b): exact linear equations by fraction-free Gauss-Jordan elimination (DESIGN.md, "solve").
//! Every equation is kept as Ints: its terms over a common denominator, divided by their gcd, so a row
//! of the reduced form holds minors of the input and grows no larger than the answer needs. Each step is
//! exact on i128 (`a*x - b*y` of Int parts always fits) and aborts only when the reduced row does not
//! fit, the boundary linsolve.go has with math/big. Rows are sparse: (column, value) pairs sorted by
//! column, with no zeros. The elimination order is the spec's, step for step the same as linsolve.go.

use std::rc::Rc;

use crate::value::{MapObj, Value};
use crate::vm::{R, Vm, rt};

#[derive(Clone)]
struct Row {
    ents: Vec<(usize, i64)>,
    rhs: i64,
}

fn overflow() -> Box<crate::vm::RtErr> {
    rt(
        "E-RT-OVERFLOW",
        "solve: an equation's coefficients passed Int during elimination".into(),
    )
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The exact row (terms, rhs) divided by its gcd, if every part fits in Int. Zero terms are dropped.
fn reduce(terms: Vec<(usize, i128)>, rhs: i128) -> R<Row> {
    let mut g = rhs.unsigned_abs();
    for &(_, v) in &terms {
        g = gcd(g, v.unsigned_abs());
    }
    let g = g.max(1) as i128; // at most 2^127 - 1: every exact term is below that
    let fit = |x: i128| i64::try_from(x / g).map_err(|_| overflow());
    let mut ents = Vec::with_capacity(terms.len());
    for (c, v) in terms {
        if v != 0 {
            ents.push((c, fit(v)?));
        }
    }
    Ok(Row { ents, rhs: fit(rhs)? })
}

/// a*r - b*p, divided by its gcd, without the terms that cancel.
fn combine(a: i64, r: &Row, b: i64, p: &Row) -> R<Row> {
    let (a, b) = (a as i128, b as i128);
    let lin = |x: i64, y: i64| a * x as i128 - b * y as i128;
    let mut terms = Vec::with_capacity(r.ents.len() + p.ents.len());
    let (mut i, mut j) = (0, 0);
    while i < r.ents.len() || j < p.ents.len() {
        if j == p.ents.len() || i < r.ents.len() && r.ents[i].0 < p.ents[j].0 {
            terms.push((r.ents[i].0, lin(r.ents[i].1, 0)));
            i += 1;
        } else if i == r.ents.len() || p.ents[j].0 < r.ents[i].0 {
            terms.push((p.ents[j].0, lin(0, p.ents[j].1)));
            j += 1;
        } else {
            terms.push((r.ents[i].0, lin(r.ents[i].1, p.ents[j].1)));
            i += 1;
            j += 1;
        }
    }
    reduce(terms, lin(r.rhs, p.rhs))
}

/// r's coefficient at column c (0 when absent).
fn coef_at(r: &Row, c: usize) -> i64 {
    match r.ents.binary_search_by_key(&c, |e| e.0) {
        Ok(i) => r.ents[i].1,
        Err(_) => 0,
    }
}

/// r with column c cleared by p, whose coefficient there is positive.
fn eliminate(r: &Row, p: &Row, c: usize) -> R<Row> {
    let (rc, pc) = (coef_at(r, c), coef_at(p, c));
    let g = gcd(rc.unsigned_abs() as u128, pc as u128) as i64;
    combine(pc / g, r, rc / g, p)
}

/// Reduces rows over ncols unknowns: None when they contradict each other, else each unknown's value
/// when the rows pin it down.
fn gauss_jordan(rows: Vec<Row>, ncols: usize) -> R<Option<Vec<Option<Value>>>> {
    let mut pivot_of = vec![usize::MAX; ncols];
    let mut piv: Vec<Row> = vec![];
    let mut piv_col: Vec<usize> = vec![];
    // occ[c]: pivot rows that hold column c (or did; checked before use).
    let mut occ: Vec<Vec<usize>> = vec![vec![]; ncols];
    fn note(occ: &mut [Vec<usize>], i: usize, pc: usize, r: &Row) {
        for e in &r.ents {
            if e.0 != pc {
                occ[e.0].push(i);
            }
        }
    }
    for mut r in rows {
        let cs: Vec<usize> = r
            .ents
            .iter()
            .map(|e| e.0)
            .filter(|&c| pivot_of[c] != usize::MAX)
            .collect();
        for c in cs {
            r = eliminate(&r, &piv[pivot_of[c]], c)?;
        }
        if r.ents.is_empty() {
            if r.rhs != 0 {
                return Ok(None);
            }
            continue;
        }
        if r.ents[0].1 < 0 {
            if r.rhs == i64::MIN || r.ents.iter().any(|e| e.1 == i64::MIN) {
                return Err(overflow());
            }
            for e in &mut r.ents {
                e.1 = -e.1;
            }
            r.rhs = -r.rhs;
        }
        let p = r.ents[0].0;
        for i in std::mem::take(&mut occ[p]) {
            if coef_at(&piv[i], p) != 0 {
                piv[i] = eliminate(&piv[i], &r, p)?;
                note(&mut occ, i, piv_col[i], &r);
            }
        }
        pivot_of[p] = piv.len();
        note(&mut occ, piv.len(), p, &r);
        piv.push(r);
        piv_col.push(p);
    }
    let mut val = vec![None; ncols];
    for (i, r) in piv.iter().enumerate() {
        if r.ents.len() == 1 {
            val[piv_col[i]] = Some(crate::frac::new(r.rhs, r.ents[0].1)?);
        }
    }
    Ok(Some(val))
}

fn parts(vm: &Vm, v: &Value) -> R<(i64, i64)> {
    crate::frac::parts(v).ok_or_else(|| {
        rt(
            "E-RT-TYPE",
            format!("solve expects an Int or a Frac, got {}", vm.show(v)),
        )
    })
}

/// An equation of Int or Frac terms as Ints: over their least common denominator, divided by their
/// gcd. Zero terms are dropped.
fn int_row(vm: &Vm, cols: &[usize], xs: &[&Value], rhs: &Value) -> R<Row> {
    let mut ps = Vec::with_capacity(xs.len());
    for x in xs {
        ps.push(parts(vm, x)?);
    }
    let rp = parts(vm, rhs)?;
    // The gcd of the numerators shares no factor with any denominator, so dividing by it first gives
    // the same row as dividing the scaled terms by their gcd.
    let mut l: i128 = 1;
    let mut h: u128 = rp.0.unsigned_abs() as u128;
    for &(n, d) in ps.iter().chain(std::iter::once(&rp)) {
        let d = d as i128;
        l = (l / gcd(l as u128, d as u128) as i128)
            .checked_mul(d)
            .ok_or_else(overflow)?;
        h = gcd(h, n.unsigned_abs() as u128);
    }
    let h = h.max(1) as i128;
    let scale = |(n, d): (i64, i64)| (n as i128 / h).checked_mul(l / d as i128).ok_or_else(overflow);
    let mut terms = Vec::with_capacity(xs.len());
    for (i, &p) in ps.iter().enumerate() {
        if p.0 != 0 {
            terms.push((cols[i], scale(p)?));
        }
    }
    reduce(terms, scale(rp)?)
}

/// `solve(a, b)`; `maps` when the compiler knows the rows are Maps (`__solve_map`), so that no rows
/// still give a Map. Otherwise the first row tells the forms apart.
pub fn solve(vm: &mut Vm, a: &[Value], maps: bool) -> R<Value> {
    let (Value::List(rows), Value::List(rhs)) = (&a[0], &a[1]) else {
        let bad = if matches!(a[0], Value::List(_)) { &a[1] } else { &a[0] };
        return Err(rt("E-RT-TYPE", format!("solve expects a List, got {}", vm.show(bad))));
    };
    if rows.len() != rhs.len() {
        return Err(rt(
            "E-RT-ARG",
            format!(
                "solve: {} rows of coefficients but {} right-hand sides",
                rows.len(),
                rhs.len()
            ),
        ));
    }
    let mut qs = Vec::with_capacity(rows.len());
    if maps || matches!(rows.first(), Some(Value::Map(_))) {
        let mut col = MapObj::default(); // unknown -> column, in order of first use
        let mut names: Vec<Value> = vec![];
        for (i, rv) in rows.iter().enumerate() {
            let Value::Map(m) = rv else {
                return Err(rt("E-RT-TYPE", format!("solve expects a Map row, got {}", vm.show(rv))));
            };
            let mut cs = Vec::with_capacity(m.len());
            let mut xs = Vec::with_capacity(m.len());
            for (k, v) in m.iter() {
                let c = match col.get(k) {
                    Some(Value::Int(c)) => *c as usize,
                    _ => {
                        col.set(k.clone(), Value::Int(names.len() as i64));
                        names.push(k.clone());
                        names.len() - 1
                    }
                };
                cs.push(c);
                xs.push(v);
            }
            let mut r = int_row(vm, &cs, &xs, &rhs[i])?;
            r.ents.sort_by_key(|e| e.0);
            qs.push(r);
        }
        let Some(val) = gauss_jordan(qs, names.len())? else {
            return Ok(Value::none());
        };
        let mut out = MapObj::default();
        for (k, v) in names.into_iter().zip(val) {
            if let Some(v) = v {
                out.set(k, v);
            }
        }
        return Ok(Value::some(Value::Map(Rc::new(out))));
    }
    let mut ncols = 0;
    let mut cols: Vec<usize> = vec![];
    for (i, rv) in rows.iter().enumerate() {
        let Value::List(row) = rv else {
            return Err(rt("E-RT-TYPE", format!("solve expects a List, got {}", vm.show(rv))));
        };
        if i == 0 {
            ncols = row.len();
            cols = (0..ncols).collect();
        } else if row.len() != ncols {
            return Err(rt(
                "E-RT-ARG",
                format!("solve: row {i} has length {}, row 0 has length {ncols}", row.len()),
            ));
        }
        let xs: Vec<&Value> = row.iter().collect();
        qs.push(int_row(vm, &cols, &xs, &rhs[i])?);
    }
    let Some(val) = gauss_jordan(qs, ncols)? else {
        return Ok(Value::none());
    };
    let mut out = Vec::with_capacity(ncols);
    for v in val {
        match v {
            Some(v) => out.push(v),
            None => return Ok(Value::none()),
        }
    }
    Ok(Value::some(Value::list(out)))
}
