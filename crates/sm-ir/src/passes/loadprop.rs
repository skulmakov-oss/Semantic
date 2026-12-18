//! SEP-W5R / GAP-04: available-value elimination of redundant local loads
//! and pure instructions (O1).
//!
//! The lowering reads a local by copying its slot into a fresh register
//! (`LoadVar`) at every use. When the slot is already known to equal a live
//! register on every incoming path, the copy is redundant: the load is
//! removed and its uses read that register. This removes executed
//! instructions (and so charged Steps) without changing values, traps or
//! effects:
//! - a removed `LoadVar` cannot trap: the slot was stored or loaded on every
//!   path to it, and nothing in between can unbind a local;
//! - the register holds exactly the slot's value: facts are killed by any
//!   store to the slot and by any (re)definition of the register;
//! - the VM's consumption and liveness plans are computed on the final
//!   bytecode, so the longer register lifetime is visible to them.
//!
//! Rewrites are restricted to temporaries defined once and used only later in
//! the same basic block; functions with device-gate instructions are skipped.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    validate_activation_sites, validate_write_sites, IrModule, OptError, OptPass, OptReport,
};
use crate::legacy_lowering::{IrFunction, IrInstr};

pub struct LoadPropagationPass;

impl OptPass for LoadPropagationPass {
    fn name(&self) -> &'static str {
        "LoadPropagation"
    }

    fn version(&self) -> u32 {
        1
    }

    fn run(&self, ir: &mut IrModule) -> Result<OptReport, OptError> {
        let mut rewrites = 0u32;
        for func in &mut ir.functions {
            validate_activation_sites(func)?;
            validate_write_sites(func)?;
            // Each round exposes equal operands to the next (renamed loads make
            // pure keys coincide); bounded, and every round strictly shrinks.
            for _ in 0..8 {
                let n = propagate_loads(func);
                rewrites = rewrites.saturating_add(n);
                if n == 0 {
                    break;
                }
            }
            validate_activation_sites(func)?;
            validate_write_sites(func)?;
        }
        Ok(OptReport {
            changed: rewrites > 0,
            num_rewrites: rewrites,
        })
    }
}

/// Visits every register operand of `i`; the flag is true for a definition.
pub(crate) fn visit_regs(i: &mut IrInstr, f: &mut impl FnMut(&mut u16, bool)) {
    use IrInstr::*;
    match i {
        Label { .. } | Jmp { .. } | PulseEmit { .. } | EventPost { .. } => {}
        LoadQ { dst, .. }
        | LoadBool { dst, .. }
        | LoadI32 { dst, .. }
        | LoadU32 { dst, .. }
        | LoadF64 { dst, .. }
        | LoadFx { dst, .. }
        | LoadText { dst, .. }
        | MapEmpty { dst }
        | LoadVar { dst, .. }
        | StateQuery { dst, .. }
        | ClockRead { dst } => f(dst, true),
        ConcatText { dst, lhs, rhs }
        | AddFx { dst, lhs, rhs }
        | SubFx { dst, lhs, rhs }
        | MulFx { dst, lhs, rhs }
        | DivFx { dst, lhs, rhs }
        | QAnd { dst, lhs, rhs }
        | QOr { dst, lhs, rhs }
        | QImpl { dst, lhs, rhs }
        | QTruthAnd { dst, lhs, rhs }
        | QTruthOr { dst, lhs, rhs }
        | QTruthImpl { dst, lhs, rhs }
        | BoolAnd { dst, lhs, rhs }
        | BoolOr { dst, lhs, rhs }
        | CmpEq { dst, lhs, rhs }
        | CmpNe { dst, lhs, rhs }
        | CmpI32Lt { dst, lhs, rhs }
        | CmpI32Le { dst, lhs, rhs }
        | AddI32 { dst, lhs, rhs }
        | SubI32 { dst, lhs, rhs }
        | MulI32 { dst, lhs, rhs }
        | DivI32 { dst, lhs, rhs }
        | ModI32 { dst, lhs, rhs }
        | CmpU32Lt { dst, lhs, rhs }
        | CmpU32Le { dst, lhs, rhs }
        | AddU32 { dst, lhs, rhs }
        | SubU32 { dst, lhs, rhs }
        | MulU32 { dst, lhs, rhs }
        | DivU32 { dst, lhs, rhs }
        | ModU32 { dst, lhs, rhs }
        | AddF64 { dst, lhs, rhs }
        | SubF64 { dst, lhs, rhs }
        | MulF64 { dst, lhs, rhs }
        | DivF64 { dst, lhs, rhs } => {
            f(lhs, false);
            f(rhs, false);
            f(dst, true);
        }
        SequenceLen { dst, src }
        | SequenceIsEmpty { dst, src }
        | SequencePop { dst, src }
        | AdtTag { dst, src, .. }
        | AdtGet { dst, src, .. }
        | RecordGet { dst, src, .. }
        | TupleGet { dst, src, .. }
        | QNot { dst, src }
        | QTruthNot { dst, src }
        | BoolNot { dst, src } => {
            f(src, false);
            f(dst, true);
        }
        SequenceContains { dst, seq, val }
        | SequencePush { dst, seq, val }
        | SequencePrepend { dst, seq, val } => {
            f(seq, false);
            f(val, false);
            f(dst, true);
        }
        MapContains { dst, map, key } => {
            f(map, false);
            f(key, false);
            f(dst, true);
        }
        MapGet {
            dst,
            map,
            key,
            default_val,
        } => {
            f(map, false);
            f(key, false);
            f(default_val, false);
            f(dst, true);
        }
        MapSet { dst, map, key, val } => {
            f(map, false);
            f(key, false);
            f(val, false);
            f(dst, true);
        }
        RngSeed { dst, seed } => {
            f(seed, false);
            f(dst, true);
        }
        RngNextI32 { dst, lo, hi } => {
            f(lo, false);
            f(hi, false);
            f(dst, true);
        }
        SequenceGet { dst, src, index } => {
            f(src, false);
            f(index, false);
            f(dst, true);
        }
        MakeSequence { dst, items }
        | MakeTuple { dst, items }
        | MakeRecord { dst, items, .. }
        | MakeAdt { dst, items, .. }
        | MakeClosure {
            dst,
            captures: items,
            ..
        } => {
            for x in items.iter_mut() {
                f(x, false);
            }
            f(dst, true);
        }
        ClosureCall { dst, closure, arg } => {
            f(closure, false);
            f(arg, false);
            if let Some(d) = dst {
                f(d, true);
            }
        }
        Call { dst, args, .. } => {
            for x in args.iter_mut() {
                f(x, false);
            }
            if let Some(d) = dst {
                f(d, true);
            }
        }
        StoreVar { src, .. } | StateUpdate { src, .. } => f(src, false),
        JmpIf { cond, .. } | Assert { cond, .. } => f(cond, false),
        Ret { src } => {
            if let Some(s) = src {
                f(s, false);
            }
        }
        // Device ports are not plain register operands; functions using them
        // are skipped by the pass.
        GateRead { dst, .. } => f(dst, true),
        GateWrite { src, .. } => f(src, false),
    }
}

/// key -> (register holding the value, operand registers the value depends on).
/// Keys: `var:<slot>` for a local, `op_key` for a pure instruction.
type Facts = BTreeMap<String, (u16, Vec<u16>)>;

fn meet(a: &Facts, b: &Facts) -> Facts {
    a.iter()
        .filter(|(k, v)| b.get(*k) == Some(*v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// The value key an instruction computes, with its result and operands.
fn value_key(i: &IrInstr) -> Option<(String, u16, Vec<u16>)> {
    if let IrInstr::LoadVar { dst, name } = i {
        return Some((format!("var:{name}"), *dst, Vec::new()));
    }
    if !is_pure(i) {
        return None;
    }
    let (mut ops, mut ds) = (Vec::new(), Vec::new());
    let mut tmp = i.clone();
    visit_regs(&mut tmp, &mut |r, d| {
        if d {
            ds.push(*r)
        } else {
            ops.push(*r)
        }
    });
    match ds.as_slice() {
        [dst] if !ops.contains(dst) => Some((op_key(i), *dst, ops)),
        _ => None,
    }
}

/// Applies one instruction to the facts (original program semantics).
fn transfer(facts: &mut Facts, i: &IrInstr) {
    let mut defs = Vec::new();
    let mut tmp = i.clone();
    visit_regs(&mut tmp, &mut |r, d| {
        if d {
            defs.push(*r);
        }
    });
    if !defs.is_empty() {
        facts.retain(|_, (r, ops)| !defs.contains(r) && !ops.iter().any(|o| defs.contains(o)));
    }
    if let IrInstr::StoreVar { name, src, .. } = i {
        facts.insert(format!("var:{name}"), (*src, Vec::new()));
    } else if let Some((key, dst, ops)) = value_key(i) {
        facts.insert(key, (dst, ops));
    }
}

fn propagate_loads(func: &mut IrFunction) -> u32 {
    let ins = &func.instrs;
    if ins.is_empty()
        || ins
            .iter()
            .any(|i| matches!(i, IrInstr::GateRead { .. } | IrInstr::GateWrite { .. }))
    {
        return 0;
    }
    // Basic blocks.
    let mut labels: BTreeMap<&str, usize> = BTreeMap::new();
    let mut starts = vec![0usize];
    for (k, i) in ins.iter().enumerate() {
        match i {
            IrInstr::Label { name } => {
                if labels.insert(name.as_str(), k).is_some() {
                    return 0;
                }
                starts.push(k);
            }
            IrInstr::Jmp { .. } | IrInstr::JmpIf { .. } | IrInstr::Ret { .. } => starts.push(k + 1),
            _ => {}
        }
    }
    starts.retain(|&s| s < ins.len());
    starts.sort_unstable();
    starts.dedup();
    let nb = starts.len();
    let block_of = |k: usize| starts.partition_point(|&s| s <= k) - 1;
    let end_of = |b: usize| starts.get(b + 1).copied().unwrap_or(ins.len());
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); nb];
    for (b, s) in succ.iter_mut().enumerate() {
        let last = end_of(b) - 1;
        let target = |l: &str| labels.get(l).map(|&k| block_of(k));
        match &ins[last] {
            IrInstr::Jmp { label } => match target(label) {
                Some(t) => s.push(t),
                None => return 0,
            },
            IrInstr::JmpIf { label, .. } => {
                match target(label) {
                    Some(t) => s.push(t),
                    None => return 0,
                }
                if b + 1 < nb {
                    s.push(b + 1);
                }
            }
            IrInstr::Ret { .. } => {}
            _ => {
                if b + 1 < nb {
                    s.push(b + 1);
                }
            }
        }
    }
    // Phase A: available (slot == register) facts at block entry.
    let mut entry: Vec<Option<Facts>> = vec![None; nb];
    entry[0] = Some(Facts::new());
    let mut work: BTreeSet<usize> = BTreeSet::from([0]);
    while let Some(b) = work.pop_first() {
        let mut f = entry[b].clone().expect("queued blocks have facts");
        for i in &ins[starts[b]..end_of(b)] {
            transfer(&mut f, i);
        }
        for &s in &succ[b] {
            let next = match &entry[s] {
                None => f.clone(),
                Some(old) => meet(old, &f),
            };
            if entry[s].as_ref() != Some(&next) {
                entry[s] = Some(next);
                work.insert(s);
            }
        }
    }
    // Register def/use positions.
    let mut defs: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    let mut uses: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for (k, i) in ins.iter().enumerate() {
        let mut tmp = i.clone();
        visit_regs(&mut tmp, &mut |r, d| {
            if d {
                defs.entry(*r).or_default().push(k);
            } else {
                uses.entry(*r).or_default().push(k);
            }
        });
    }
    // Phase B: choose removals.
    let mut removed: BTreeMap<usize, (u16, u16)> = BTreeMap::new(); // pc -> (dst, r)
    let mut eliminated: BTreeSet<u16> = BTreeSet::new();
    let mut relied: BTreeSet<u16> = BTreeSet::new();
    for b in 0..nb {
        let Some(mut f) = entry[b].clone() else {
            continue;
        };
        let (s, e) = (starts[b], end_of(b));
        for (k, instr) in ins.iter().enumerate().take(e).skip(s) {
            if let Some((key, dst, _)) = value_key(instr) {
                let dst = &dst;
                if let Some(&(r, _)) = f.get(&key) {
                    let du = uses.get(dst).map(Vec::as_slice).unwrap_or(&[]);
                    let last = du.last().copied().unwrap_or(k);
                    let ok = r != *dst
                        && defs.get(dst).map(Vec::len) == Some(1)
                        && du.iter().all(|&u| u > k && u < e)
                        && !defs
                            .get(&r)
                            .is_some_and(|d| d.iter().any(|&p| p > k && p <= last))
                        && !eliminated.contains(&r)
                        && !relied.contains(dst);
                    if ok {
                        removed.insert(k, (*dst, r));
                        eliminated.insert(*dst);
                        relied.insert(r);
                    }
                }
            }
            transfer(&mut f, instr);
        }
    }
    if removed.is_empty() {
        return 0;
    }
    let mut rename: BTreeMap<usize, Vec<(u16, u16)>> = BTreeMap::new();
    for (&k, &(dst, r)) in &removed {
        for &u in uses.get(&dst).map(Vec::as_slice).unwrap_or(&[]) {
            rename.entry(u).or_default().push((dst, r));
        }
        let _ = k;
    }
    let old = core::mem::take(&mut func.instrs);
    let n = removed.len() as u32;
    for (k, mut i) in old.into_iter().enumerate() {
        if removed.contains_key(&k) {
            continue;
        }
        if let Some(map) = rename.get(&k) {
            visit_regs(&mut i, &mut |reg, d| {
                if !d {
                    if let Some(&(_, r)) = map.iter().find(|(from, _)| from == reg) {
                        *reg = r;
                    }
                }
            });
        }
        func.instrs.push(i);
    }
    n
}

/// Pure, deterministic instructions: the same operands give the same value,
/// and a trap (overflow, division by zero, bad index) would already have
/// happened at an identical earlier instance in the same block.
fn is_pure(i: &IrInstr) -> bool {
    use IrInstr::*;
    matches!(
        i,
        RecordGet { .. }
            | TupleGet { .. }
            | SequenceGet { .. }
            | SequenceLen { .. }
            | SequenceIsEmpty { .. }
            | AdtTag { .. }
            | AdtGet { .. }
            | AddI32 { .. }
            | SubI32 { .. }
            | MulI32 { .. }
            | DivI32 { .. }
            | ModI32 { .. }
            | AddU32 { .. }
            | SubU32 { .. }
            | MulU32 { .. }
            | DivU32 { .. }
            | ModU32 { .. }
            | CmpEq { .. }
            | CmpNe { .. }
            | CmpI32Lt { .. }
            | CmpI32Le { .. }
            | CmpU32Lt { .. }
            | CmpU32Le { .. }
            | BoolAnd { .. }
            | BoolOr { .. }
            | BoolNot { .. }
    )
}

/// The instruction with its result register zeroed: equal keys compute equal
/// values from equal operand registers.
fn op_key(i: &IrInstr) -> String {
    let mut k = i.clone();
    visit_regs(&mut k, &mut |r, d| {
        if d {
            *r = 0;
        }
    });
    format!("{k:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lv(dst: u16, name: &str) -> IrInstr {
        IrInstr::LoadVar {
            dst,
            name: name.to_string(),
        }
    }
    fn sv(name: &str, src: u16) -> IrInstr {
        IrInstr::StoreVar {
            name: name.to_string(),
            src,
            activation_site: None,
            write_site: None,
        }
    }
    fn func(instrs: Vec<IrInstr>) -> IrFunction {
        IrFunction {
            name: "f".to_string(),
            instrs,
            ownership_events: Vec::new(),
            params: Vec::new(),
        }
    }

    #[test]
    fn identical_pure_ops_in_a_block_are_computed_once() {
        let rg = |dst| IrInstr::RecordGet {
            dst,
            src: 1,
            record_name: "R".to_string(),
            index: 0,
        };
        let mut f = func(vec![
            lv(1, "a"),
            rg(2),
            rg(3),
            IrInstr::AddI32 {
                dst: 4,
                lhs: 2,
                rhs: 3,
            },
            IrInstr::Ret { src: Some(4) },
        ]);
        assert_eq!(propagate_loads(&mut f), 1);
        assert!(matches!(
            f.instrs[2],
            IrInstr::AddI32 { lhs: 2, rhs: 2, .. }
        ));
        // Across a label the value is still available on the only path.
        let mut g = func(vec![
            lv(1, "a"),
            rg(2),
            IrInstr::Label {
                name: "L".to_string(),
            },
            rg(3),
            IrInstr::AddI32 {
                dst: 4,
                lhs: 2,
                rhs: 3,
            },
            IrInstr::Ret { src: Some(4) },
        ]);
        assert_eq!(propagate_loads(&mut g), 1);
    }

    #[test]
    fn repeated_loads_in_a_block_share_one_register() {
        let mut f = func(vec![
            lv(1, "a"),
            lv(2, "a"),
            IrInstr::AddI32 {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::Ret { src: Some(3) },
        ]);
        assert_eq!(propagate_loads(&mut f), 1);
        assert_eq!(
            f.instrs,
            vec![
                lv(1, "a"),
                IrInstr::AddI32 {
                    dst: 3,
                    lhs: 1,
                    rhs: 1
                },
                IrInstr::Ret { src: Some(3) },
            ]
        );
    }

    #[test]
    fn a_store_between_loads_or_a_join_without_the_fact_blocks_removal() {
        let mut f = func(vec![
            lv(1, "a"),
            sv("a", 5),
            lv(2, "a"),
            IrInstr::AddI32 {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::Ret { src: Some(3) },
        ]);
        // After the store, "a" equals r5: the load is replaced by r5.
        assert_eq!(propagate_loads(&mut f), 1);
        assert!(matches!(
            f.instrs[2],
            IrInstr::AddI32 { lhs: 1, rhs: 5, .. }
        ));
        // A load reached by a path that never touched "a" must stay.
        let mut g = func(vec![
            IrInstr::LoadBool { dst: 0, val: true },
            IrInstr::JmpIf {
                cond: 0,
                label: "L".to_string(),
            },
            lv(1, "a"),
            IrInstr::Label {
                name: "L".to_string(),
            },
            lv(2, "a"),
            IrInstr::Ret { src: Some(2) },
        ]);
        assert_eq!(propagate_loads(&mut g), 0);
    }

    #[test]
    fn a_redefined_register_or_a_cross_block_use_blocks_removal() {
        let mut f = func(vec![
            lv(1, "a"),
            IrInstr::Label {
                name: "L".to_string(),
            },
            lv(2, "a"),
            IrInstr::LoadI32 { dst: 1, val: 7 },
            IrInstr::AddI32 {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::Ret { src: Some(3) },
        ]);
        assert_eq!(propagate_loads(&mut f), 0);
        let mut g = func(vec![
            lv(1, "a"),
            lv(2, "a"),
            IrInstr::Jmp {
                label: "L".to_string(),
            },
            IrInstr::Label {
                name: "L".to_string(),
            },
            IrInstr::Ret { src: Some(2) },
        ]);
        assert_eq!(propagate_loads(&mut g), 0);
    }
}
