//! The native tier's interface when it is not built (the in-crate tests, or a machine other than x86-64):
//! nothing ever compiles, so the VM runs everything.

use std::sync::{Arc, Mutex};

use crate::bytecode::Program;
use crate::value::{Closure, Value};
use crate::vm::Vm;

#[derive(Default)]
pub struct Stats {
    pub compiled: Vec<String>,
    pub refused: Vec<String>,
    pub cached: Vec<String>,
    pub secs: f64,
}

pub struct Jit {
    pub stats: Arc<Mutex<Stats>>,
}

impl Jit {
    pub fn new(_prog: &'static Program, _release: bool, _sync: bool) -> Jit {
        Jit {
            stats: Default::default(),
        }
    }

    pub fn code(&self, _p: u32) -> usize {
        0
    }

    pub fn refused(&self, _p: u32) -> bool {
        true
    }

    pub fn request(&mut self, _p: u32) -> usize {
        0
    }

    pub fn save(&self) {}
}

/// Never called: no proto has code.
///
/// # Safety
/// None needed.
pub unsafe fn enter(_f: usize, _vm: &mut Vm, _regs: *mut Value, _caps: *const Closure, _entry: i64) -> Option<Value> {
    unreachable!("the native tier is not built")
}

pub fn count_slow_paths() {}

pub fn slow_paths(_prog: &Program) -> Vec<String> {
    vec![]
}
