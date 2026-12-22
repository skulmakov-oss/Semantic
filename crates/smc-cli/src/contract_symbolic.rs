//! SEP-W5R / GAP-07: method `sym-sat` of scp-2.
//!
//! Bounded symbolic execution of the IR the artifact is emitted from, for one
//! function scope with symbolic parameters. Integers are 32-bit vectors with the
//! VM's semantics: i32 `+ - *` wrap; u32 arithmetic and every division trap
//! as in the VM; a trapping execution ends, so it never fails a later site.
//! Quad operators use the VM's own tables (`sm_vm::quad_op_table`).
//!
//! Every satisfiability question goes to an [`Oracle`]. The prover's oracle
//! runs the CDCL solver and logs each answer, with a RUP proof for UNSAT. The
//! checker's oracle answers from that log and accepts UNSAT only after
//! `sat::check_rup` validates the proof. A site is proved only if every path
//! reaching it has a validated UNSAT for its negated condition, and exploration
//! finished without hitting a limit or an unsupported instruction.

use std::collections::BTreeMap;

use sm_front::types::{Program, SymbolId, Type};
use sm_ir::{AssertOrigin, IrFunction, IrInstr};
use sm_runtime_core::{AdtCarrier, RecordCarrier};
use sm_vm::{MapKey, QuadVal, SemMap, Value, WideInt};

use crate::sat::{self, not, Answer, Cnf, Lit, FALSE, TRUE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SymLimits {
    pub max_paths: usize,
    pub max_steps_per_path: usize,
    pub max_depth: usize,
    pub max_conflicts: u64,
    pub max_vars: u32,
    /// Total solver queries per scope; with `max_conflicts` it bounds the work.
    pub max_queries: usize,
    /// SEP-W5T / RO-07-1 (method `sym-sum`): a call to a pure helper (no
    /// hidden state, no `requires`) returns an arbitrary value of its declared
    /// return type instead of being inlined. Sound by type safety: every
    /// execution of the helper returns such a value or ends the path.
    pub summaries: bool,
    /// SEP-W5T / RO-07-1b (methods `sym-inv`, `sym-sum-inv`): at a loop
    /// header the havoc keeps candidate invariants `a <= b` over 32-bit
    /// integer variables, sequence lengths and constants. A candidate is kept
    /// only while it holds at every arrival at the header (entry and back
    /// edges), each check an oracle query; a candidate that fails after it was
    /// assumed restarts the exploration without it (Houdini), so the final
    /// exploration assumes only checked, inductive facts.
    pub invariants: bool,
    /// SEP-W5 S12 / P2 (methods `sym-inv-aff`, `sym-sum-inv-aff`): extends
    /// checked loop invariants with modular 32-bit affine equalities
    /// `lhs == coeff * rhs + offset (mod 2^32)`.
    pub affine_invariants: bool,
    /// SEP-W5 S12 / P2 (method `sym-ind`): well-founded recursive contract
    /// induction for pure self-recursive functions with proved strictly
    /// decreasing measure (`0 <= m(args') < m(args)`).
    pub induction: bool,
}

impl Default for SymLimits {
    fn default() -> Self {
        Self {
            max_paths: 4096,
            max_steps_per_path: 20_000,
            max_depth: 64,
            max_conflicts: 100_000,
            max_vars: 4_000_000,
            max_queries: 2_000,
            summaries: false,
            invariants: false,
            affine_invariants: false,
            induction: false,
        }
    }
}

/// Answers "is the conjunction of `assume` satisfiable together with `cnf`?".
/// `Ok(None)`: UNSAT (proof recorded or verified). `Ok(Some(model))`: possibly
/// SAT (the checker returns an empty model).
pub(crate) trait Oracle {
    fn query(&mut self, cnf: &Cnf, assume: &[Lit]) -> Result<Option<Vec<bool>>, String>;
    /// RO-07-1b: like `query`, but a solver that gives up answers "possibly
    /// SAT" (recorded as `sat`, so a checker replays the same answer). Only
    /// for queries where "possibly SAT" is the safe answer (dropping a
    /// candidate invariant).
    fn query_lenient(&mut self, cnf: &Cnf, assume: &[Lit]) -> Result<Option<Vec<bool>>, String> {
        self.query(cnf, assume)
    }
}

fn with_units(cnf: &Cnf, assume: &[Lit]) -> Vec<Vec<Lit>> {
    let mut clauses = cnf.clauses.clone();
    clauses.extend(assume.iter().map(|l| vec![*l]));
    clauses
}

pub(crate) struct ProverOracle {
    pub log: String,
    pub max_conflicts: u64,
}

/// RO-07-1b: the conflict budget of one candidate-invariant check.
const CANDIDATE_CONFLICTS: u64 = 20_000;

impl Oracle for ProverOracle {
    fn query_lenient(&mut self, cnf: &Cnf, assume: &[Lit]) -> Result<Option<Vec<bool>>, String> {
        let budget = self.max_conflicts;
        self.max_conflicts = budget.min(CANDIDATE_CONFLICTS);
        let r = self.query(cnf, assume);
        self.max_conflicts = budget;
        match r {
            Err(_) => {
                self.log.push_str("sat\n");
                Ok(Some(Vec::new()))
            }
            ok => ok,
        }
    }

    fn query(&mut self, cnf: &Cnf, assume: &[Lit]) -> Result<Option<Vec<bool>>, String> {
        if assume.contains(&FALSE) {
            self.log.push_str("unsat 1\n\n");
            return Ok(None);
        }
        match sat::solve(cnf.vars, &with_units(cnf, assume), self.max_conflicts) {
            Answer::Sat(model) => {
                self.log.push_str("sat\n");
                Ok(Some(model))
            }
            Answer::Unsat(proof) => {
                self.log.push_str(&format!("unsat {}\n", proof.len()));
                for lemma in &proof {
                    let line: Vec<String> = lemma.iter().map(u32::to_string).collect();
                    self.log.push_str(&line.join(" "));
                    self.log.push('\n');
                }
                Ok(None)
            }
            Answer::Unknown => Err("limit-solver: conflict budget exhausted".to_string()),
        }
    }
}

pub(crate) struct CheckerOracle<'a> {
    pub lines: std::str::Lines<'a>,
}

/// Maximum RUP lemmas accepted in a single proof record (prevents OOM from
/// untrusted length prefixes in `.proof.rup`).
const MAX_PROOF_LEMMAS: usize = 2_000_000;

impl Oracle for CheckerOracle<'_> {
    fn query(&mut self, cnf: &Cnf, assume: &[Lit]) -> Result<Option<Vec<bool>>, String> {
        match self.lines.next() {
            Some("sat") => Ok(Some(Vec::new())),
            Some(line) if line.starts_with("unsat ") => {
                let n: usize = line[6..]
                    .parse()
                    .map_err(|_| "bad proof record".to_string())?;
                if n > MAX_PROOF_LEMMAS {
                    return Err("bad proof record: lemma count exceeds bound".to_string());
                }
                let mut proof = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    let l = self.lines.next().ok_or("proof stream ends early")?;
                    let lemma: Result<Vec<Lit>, _> =
                        l.split_whitespace().map(str::parse::<u32>).collect();
                    proof.push(lemma.map_err(|_| "bad lemma".to_string())?);
                }
                if (assume.contains(&FALSE) && proof.len() == 1 && proof[0].is_empty())
                    || sat::check_rup(cnf.vars, &with_units(cnf, assume), &proof)
                {
                    Ok(None)
                } else {
                    Err("a RUP proof does not check".to_string())
                }
            }
            _ => Err("proof stream does not match the exploration".to_string()),
        }
    }
}

/// The ring operation of a 32-bit add/sub/mul instruction.
fn ring_op(instr: &IrInstr) -> crate::ring::Op {
    match instr {
        IrInstr::AddI32 { .. } | IrInstr::AddU32 { .. } => crate::ring::Op::Add,
        IrInstr::SubI32 { .. } | IrInstr::SubU32 { .. } => crate::ring::Op::Sub,
        _ => crate::ring::Op::Mul,
    }
}

/// Literals naming why a failure through an operation happened.
type Causes = Vec<(Lit, &'static str)>;

/// RO-07-4b: the cause of a failure that went through a NaN comparison.
const UNORDERED: &str = "f64 NaN operand (unordered comparison)";

#[derive(Debug, Clone)]
enum Sv {
    B(Lit),
    /// An integer of the vector's width (8, 16, 32 or 64); `signed` selects the
    /// family (32: i32/u32; others: the rev32 wide families, RO-07-4).
    I(Vec<Lit>, bool),
    /// RO-07-4: a fixed-point `fx` value: the raw i32 (thousandths).
    X(Vec<Lit>),
    /// SEP-W5T / RO-07-4: an IEEE 754 binary64 value: its 64 raw bits.
    F(Vec<Lit>),
    Q([Lit; 2]),
    Tup(Vec<Sv>),
    Rec {
        name: String,
        fields: Vec<Sv>,
    },
    Adt {
        name: String,
        variant: String,
        tag: u16,
        fields: Vec<Sv>,
    },
    /// A value of a type the engine does not model; it may only be moved.
    Opaque(String),
    Unit,
    /// sym-abs: a sequence of symbolic length whose elements are arbitrary
    /// values of `item` (unknown item type: arbitrary values).
    Seq {
        len: Vec<Lit>,
        item: Option<Type>,
        /// Without an item type: the shape of a known element.
        shape: Option<Box<Sv>>,
    },
    /// sym-abs: a map whose values are arbitrary values of `val`.
    Map {
        val: Option<Type>,
    },
    /// sym-abs: an arbitrary value the abstraction does not track.
    Abs,
}

#[derive(Debug, Clone)]
struct Frame {
    func: String,
    ip: usize,
    regs: BTreeMap<u16, Sv>,
    vars: BTreeMap<String, Sv>,
    ret_dst: Option<u16>,
    /// sym-abs: loop headers of this frame already generalized on this path.
    headers: std::collections::BTreeSet<usize>,
    /// SEP-W5 S11 / RO-07-1 (`sym-ens`): a call replaced by its contract.
    contract: Option<EnsSlice>,
}

/// SEP-W5 S11 / RO-07-1 (method `sym-ens`, docs/spec/static_contracts_v2.md):
/// where a contract call runs in the callee's code. `[0, req_end)` binds the
/// parameters and evaluates `requires` (assumed); the body is skipped and the
/// result register gets an arbitrary value of the return type; then
/// `[ens_start, Ret]` evaluates the first return's `ensures` (assumed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EnsSlice {
    req_end: usize,
    ens_start: usize,
    result_reg: u16,
}

/// The contract slice of `f`, or `None` when a caller may not assume its
/// `ensures`: hidden state (effects, PRNG, clock, closures), a parameter
/// prologue of another shape, a parameter reassigned (the clause would read
/// the final value, not the argument), or a `requires`/`ensures` region that
/// stores, returns, asserts anything else, reads a non-parameter variable or
/// jumps out of itself. Whether the `ensures` is *proved* is the caller's
/// check (`contract_proof::reusable_contracts`).
fn ens_slice(ir: &[IrFunction], f: &IrFunction) -> Option<EnsSlice> {
    if crate::contract_proof::hidden_state_reason(ir, &f.name).is_some() {
        return None;
    }
    let code = &f.instrs;
    let n = f.params.len();
    let mut params = std::collections::BTreeSet::new();
    for (i, ins) in code.iter().take(n).enumerate() {
        match ins {
            IrInstr::StoreVar { name, src, .. } if usize::from(*src) == i => {
                params.insert(name.as_str());
            }
            _ => return None,
        }
    }
    if params.len() != n
        || code
            .iter()
            .skip(n)
            .any(|i| matches!(i, IrInstr::StoreVar { name, .. } if params.contains(name.as_str())))
    {
        return None;
    }
    let req_end = code
        .iter()
        .rposition(|i| {
            matches!(
                i,
                IrInstr::Assert {
                    origin: AssertOrigin::Requires(_),
                    ..
                }
            )
        })
        .map_or(n, |k| k + 1);
    let ens_start = code
        .iter()
        .position(|i| matches!(i, IrInstr::StoreVar { name, .. } if name == "result"))?;
    if ens_start < req_end {
        return None;
    }
    let IrInstr::StoreVar {
        src: result_reg, ..
    } = code[ens_start]
    else {
        return None;
    };
    let ret = ens_start
        + code[ens_start..]
            .iter()
            .position(|i| matches!(i, IrInstr::Ret { .. }))?;
    if !matches!(code[ret], IrInstr::Ret { src: Some(r) } if r == result_reg) {
        return None;
    }
    let mut any_ens = false;
    for (lo, hi, ens) in [(n, req_end, false), (ens_start + 1, ret, true)] {
        let region = &code[lo..hi];
        let labels: std::collections::BTreeSet<&str> = region
            .iter()
            .filter_map(|i| match i {
                IrInstr::Label { name } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        for i in region {
            match i {
                IrInstr::Assert {
                    origin: AssertOrigin::Ensures(_),
                    ..
                } if ens => any_ens = true,
                IrInstr::Assert {
                    origin: AssertOrigin::Requires(_),
                    ..
                } if !ens => {}
                IrInstr::Assert { .. } | IrInstr::Ret { .. } | IrInstr::StoreVar { .. } => {
                    return None
                }
                IrInstr::LoadVar { name, .. }
                    if !params.contains(name.as_str()) && !(ens && name == "result") =>
                {
                    return None
                }
                IrInstr::Jmp { label } | IrInstr::JmpIf { label, .. }
                    if !labels.contains(label.as_str()) =>
                {
                    return None
                }
                _ => {}
            }
        }
    }
    any_ens.then_some(EnsSlice {
        req_end,
        ens_start,
        result_reg,
    })
}

#[derive(Debug, Clone)]
struct Path {
    frames: Vec<Frame>,
    pc: Vec<Lit>,
    steps: usize,
    /// sym-abs: the path went through an over-approximation, so a failing
    /// model is not a counterexample.
    abstracted: bool,
    /// SEP-W5T / RO-07-4b: literals that hold when an operation on this path
    /// wrapped, rounded or produced an exceptional float, with the cause.
    causes: Vec<(Lit, &'static str)>,
    /// S12 / P2: genuine unshadowed `sqrt(arg) -> res` pairs recorded on this
    /// path, used exclusively to assert sound IEEE-754 monotonicity
    /// `(0.0 <= x && x <= y) => (sqrt(x) <= sqrt(y))` across `>= 2` calls.
    sqrts: Vec<(Vec<Lit>, Vec<Lit>)>,
}

/// The outcome of exploring one function scope.
#[derive(Debug, Default)]
pub(crate) struct Exploration {
    /// `(function, assert ordinal)` -> number of paths that reached it.
    pub reached: BTreeMap<(String, usize), u64>,
    /// Sites whose negated condition was satisfiable on some path, with the
    /// arguments of the first model when they are constructible.
    pub failing: BTreeMap<(String, usize), Option<Vec<Value>>>,
    /// SEP-W5T / RO-07-4b: for a failing site, the causes that hold in its
    /// model (empty: the failure is in exact arithmetic).
    pub causes: BTreeMap<(String, usize), Vec<&'static str>>,
    /// SEP-W5T / RO-07-1: for a failing site whose model is not a concrete
    /// counterexample (an abstract path), a candidate synthesized from it:
    /// scalars and lengths from the model, default elements and text. It is
    /// only a candidate: a refutation needs the VM to fail at the site.
    pub candidates: BTreeMap<(String, usize), Vec<Value>>,
    /// S12 / R3 soundness: helpers whose bodies were skipped via `sym-sum` or
    /// `sym-ens` summaries during this exploration; foreign sites inside them
    /// were not checked by this scope.
    pub summarized: std::collections::BTreeSet<String>,
    pub aborted: Option<String>,
    pub paths: usize,
}

/// sym-abs: a natural loop of the IR, by header index: the variables and
/// registers written anywhere in `[header, last back edge]`.
#[derive(Debug, Default, Clone)]
struct LoopRegion {
    end: usize,
    vars: std::collections::BTreeSet<String>,
    regs: std::collections::BTreeSet<u16>,
}

struct Code<'f> {
    f: &'f IrFunction,
    labels: BTreeMap<&'f str, usize>,
    ordinal: BTreeMap<usize, usize>,
    loops: BTreeMap<usize, LoopRegion>,
}

/// User type declarations, by name: ADT variants (name, payload types) and
/// record field types.
#[derive(Debug, Default, Clone)]
pub(crate) struct Decls {
    adts: BTreeMap<String, Vec<(String, Vec<Type>)>>,
    records: BTreeMap<String, Vec<Type>>,
    /// Declared names by symbol, to resolve `Type::Record`/`Type::Adt`.
    names: Vec<(SymbolId, String)>,
    /// sym-abs: collections and text get abstract values instead of opaque ones.
    abs: bool,
    /// Declared return types, by function name (sym-abs recursion rule).
    rets: BTreeMap<String, Type>,
    /// S11 / RO-07-1 closure witnesses: the program's own lambdas with their
    /// exact closure type and captured-value types (`decls_ir`).
    lambdas: Vec<(Type, String, Vec<Type>)>,
}

pub(crate) fn decls(program: &Program) -> Decls {
    let name = |s| program.arena.symbol_name(s).to_string();
    Decls {
        adts: program
            .adts
            .iter()
            .map(|a| {
                let vs = a
                    .variants
                    .iter()
                    .map(|v| (name(v.name), v.payload.clone()))
                    .collect();
                (name(a.name), vs)
            })
            .collect(),
        records: program
            .records
            .iter()
            .map(|r| {
                (
                    name(r.name),
                    r.fields.iter().map(|f| f.ty.clone()).collect(),
                )
            })
            .collect(),
        names: program
            .adts
            .iter()
            .map(|a| a.name)
            .chain(program.records.iter().map(|r| r.name))
            .map(|s| (s, name(s)))
            .collect(),
        abs: false,
        rets: program
            .functions
            .iter()
            .map(|f| (name(f.name), f.ret.clone()))
            .collect(),
        lambdas: Vec::new(),
    }
}

impl Decls {
    /// S11: whether a closure witness of type `t` can be built.
    pub(crate) fn has_lambda(&self, t: &Type) -> bool {
        self.lambdas.iter().any(|(u, _, _)| u == t)
    }
}

/// SEP-W5 S11 / RO-07-1: `decls` plus the lambdas a closure witness may use.
/// A lambda's type is taken only from a type-checked call: its value (the
/// register of its `MakeClosure`, or a local it was stored in) is argument `k`
/// of a call to a program function whose parameter `k` has that closure type.
/// Its captures must have scalar runtime families (exact types); a lambda
/// seen with two types, or with another capture, is not used. A witness is
/// the lambda with sampled captured values: the same code under another
/// binding of its captures, so a value the language can construct.
pub(crate) fn decls_ir(program: &Program, ir: &[IrFunction]) -> Decls {
    use sm_format::semcode_format::CallableValueFamily as F;
    let mut d = decls(program);
    let mut typed: BTreeMap<String, Option<Type>> = BTreeMap::new();
    for g in ir {
        let mut regs: BTreeMap<u16, String> = BTreeMap::new();
        let mut vars: BTreeMap<String, String> = BTreeMap::new();
        for i in &g.instrs {
            match i {
                IrInstr::MakeClosure { dst, name, .. } => {
                    regs.insert(*dst, name.clone());
                }
                IrInstr::StoreVar { name, src, .. } => match regs.get(src) {
                    Some(l) => {
                        vars.insert(name.clone(), l.clone());
                    }
                    None => {
                        vars.remove(name);
                    }
                },
                IrInstr::LoadVar { dst, name } => match vars.get(name) {
                    Some(l) => {
                        regs.insert(*dst, l.clone());
                    }
                    None => {
                        regs.remove(dst);
                    }
                },
                IrInstr::Call { name, args, .. } => {
                    let Some(ps) = param_types(program, name) else {
                        continue;
                    };
                    for (k, r) in args.iter().enumerate() {
                        if let (Some(l), Some(t @ Type::Closure(_))) = (regs.get(r), ps.get(k)) {
                            let e = typed.entry(l.clone()).or_insert_with(|| Some(t.clone()));
                            if e.as_ref() != Some(t) {
                                *e = None;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for (l, t) in typed {
        let (Some(t), Some(f)) = (t, ir.iter().find(|f| f.name == l)) else {
            continue;
        };
        let caps: Option<Vec<Type>> = f.params[..f.params.len().saturating_sub(1)]
            .iter()
            .map(|fam| {
                Some(match fam {
                    F::Bool => Type::Bool,
                    F::I32 => Type::I32,
                    F::U32 => Type::U32,
                    F::Fx => Type::Fx,
                    F::F64 => Type::F64,
                    F::Quad => Type::Quad,
                    F::Text => Type::Text,
                    F::Unit => Type::Unit,
                    _ => return None,
                })
            })
            .collect();
        if let (false, Some(caps)) = (f.params.is_empty(), caps) {
            d.lambdas.push((t, l, caps));
        }
    }
    d
}

/// A named type: `Type::Record(s)` and `Type::Adt(s)` may each name either
/// kind before resolution, so both are looked up by name.
fn named<'d>(d: &'d Decls, ty: &Type) -> Option<(String, Named<'d>)> {
    let (Type::Record(s) | Type::Adt(s)) = ty else {
        return None;
    };
    let n = d.names.iter().find(|(k, _)| k == s)?.1.clone();
    if let Some(v) = d.adts.get(&n) {
        return Some((n, Named::Adt(v)));
    }
    d.records.get(&n).map(|f| (n, Named::Record(f)))
}

enum Named<'d> {
    Adt(&'d [(String, Vec<Type>)]),
    Record(&'d [Type]),
}

fn param_alternatives(cnf: &mut Cnf, ty: &Type, p: &Decls) -> Vec<Sv> {
    match ty {
        Type::Bool => vec![Sv::B(cnf.fresh())],
        Type::I32 => vec![Sv::I(cnf.fresh_bv(32), true)],
        Type::U32 => vec![Sv::I(cnf.fresh_bv(32), false)],
        Type::Int(k) => {
            let (w, s) = int_width(u64::from(int_kind_code(*k))).expect("kind");
            vec![Sv::I(cnf.fresh_bv(w), s)]
        }
        Type::Fx => vec![Sv::X(cnf.fresh_bv(32))],
        // SEP-W5T / RO-07-4: every binary64 bit pattern (exact mode too).
        Type::F64 => vec![Sv::F(cnf.fresh_bv(64))],
        // sym-abs: closures are arbitrary values (no closure identity).
        Type::Closure(_) if p.abs => vec![Sv::Abs],
        Type::Quad => vec![Sv::Q([cnf.fresh(), cnf.fresh()])],
        Type::Unit => vec![Sv::Unit],
        Type::Sequence(s) if p.abs => vec![Sv::Seq {
            len: cnf.fresh_bv(32),
            item: Some((*s.item).clone()),
            shape: None,
        }],
        Type::Map(m) if p.abs => vec![Sv::Map {
            val: Some((*m.val).clone()),
        }],
        Type::Text if p.abs => vec![Sv::Abs],
        Type::Option(t) => vec![
            adt_sv("Option", "None", 0, vec![]),
            adt_sv("Option", "Some", 1, vec![field(cnf, t, p, 1)]),
        ],
        Type::Result(t, e) => vec![
            adt_sv("Result", "Ok", 0, vec![field(cnf, t, p, 1)]),
            adt_sv("Result", "Err", 1, vec![field(cnf, e, p, 1)]),
        ],
        Type::Tuple(ts) => vec![Sv::Tup(ts.iter().map(|t| field(cnf, t, p, 1)).collect())],
        Type::Record(_) | Type::Adt(_) => match named(p, ty) {
            // One path per variant of a user enum; payloads are symbolic.
            Some((name, Named::Adt(variants))) => variants
                .iter()
                .enumerate()
                .map(|(tag, (variant, payload))| {
                    let fields = payload.iter().map(|t| field(cnf, t, p, 1)).collect();
                    adt_sv(&name, variant, tag as u16, fields)
                })
                .collect(),
            Some((name, Named::Record(fields))) => vec![Sv::Rec {
                name,
                fields: fields.iter().map(|t| field(cnf, t, p, 1)).collect(),
            }],
            None => vec![Sv::Opaque(format!("{ty:?}"))],
        },
        other => vec![Sv::Opaque(format!("{other:?}"))],
    }
}

/// A nested value: scalars, tuples and records (to a bounded depth) are
/// symbolic; nested enums and anything recursive stay opaque, so a function
/// that inspects them is undecided rather than unfolded without bound.
fn field(cnf: &mut Cnf, ty: &Type, p: &Decls, depth: usize) -> Sv {
    match ty {
        Type::Bool
        | Type::I32
        | Type::U32
        | Type::Quad
        | Type::Unit
        | Type::Int(_)
        | Type::Fx
        | Type::F64 => param_alternatives(cnf, ty, p).remove(0),
        Type::Closure(_) if p.abs => Sv::Abs,
        Type::Sequence(_) | Type::Map(_) | Type::Text if p.abs => {
            param_alternatives(cnf, ty, p).remove(0)
        }
        Type::Tuple(ts) if depth < 4 => {
            Sv::Tup(ts.iter().map(|t| field(cnf, t, p, depth + 1)).collect())
        }
        Type::Record(_) | Type::Adt(_) if depth < 4 => match named(p, ty) {
            Some((name, Named::Record(fields))) => Sv::Rec {
                name,
                fields: fields.iter().map(|t| field(cnf, t, p, depth + 1)).collect(),
            },
            _ if p.abs => Sv::Abs,
            _ => Sv::Opaque(format!("{ty:?}")),
        },
        // sym-abs: any other type is an arbitrary well-typed value.
        _ if p.abs => Sv::Abs,
        other => Sv::Opaque(format!("{other:?}")),
    }
}

fn adt_sv(name: &str, variant: &str, tag: u16, fields: Vec<Sv>) -> Sv {
    Sv::Adt {
        name: name.to_string(),
        variant: variant.to_string(),
        tag,
        fields,
    }
}

fn bit(model: &[bool], l: Lit) -> bool {
    match l {
        TRUE => true,
        FALSE => false,
        _ => model.get((l >> 1) as usize).copied().unwrap_or(false) ^ (l & 1 == 1),
    }
}

fn witness(model: &[bool], v: &Sv) -> Option<Value> {
    Some(match v {
        Sv::B(l) => Value::Bool(bit(model, *l)),
        Sv::I(bits, signed) => {
            let raw = bits
                .iter()
                .enumerate()
                .fold(0u64, |acc, (i, l)| acc | (u64::from(bit(model, *l)) << i));
            match (bits.len(), *signed) {
                (32, true) => Value::I32(raw as u32 as i32),
                (32, false) => Value::U32(raw as u32),
                (w, s) => {
                    // Canonical WideInt bits: sign- or zero-extended to 64.
                    let shift = 64 - w as u32;
                    let canon = if s {
                        ((raw << shift) as i64 >> shift) as u64
                    } else {
                        raw
                    };
                    Value::Int(WideInt {
                        code: int_code(w, s),
                        bits: canon,
                    })
                }
            }
        }
        Sv::X(bits) => Value::Fx(
            bits.iter()
                .enumerate()
                .fold(0u32, |acc, (i, l)| acc | (u32::from(bit(model, *l)) << i))
                as i32,
        ),
        Sv::F(bits) => Value::F64(f64::from_bits(
            bits.iter()
                .enumerate()
                .fold(0u64, |acc, (i, l)| acc | (u64::from(bit(model, *l)) << i)),
        )),
        Sv::Q([a, b]) => Value::Quad(
            [QuadVal::N, QuadVal::F, QuadVal::T, QuadVal::S]
                [usize::from(bit(model, *a)) + 2 * usize::from(bit(model, *b))],
        ),
        Sv::Tup(items) => Value::Tuple(
            items
                .iter()
                .map(|i| witness(model, i))
                .collect::<Option<_>>()?,
        ),
        Sv::Adt {
            name,
            variant,
            tag,
            fields,
        } => Value::Adt(AdtCarrier {
            type_name: name.clone(),
            variant_name: variant.clone(),
            tag: *tag,
            payload: fields
                .iter()
                .map(|f| witness(model, f))
                .collect::<Option<_>>()?,
        }),
        Sv::Unit => Value::Unit,
        Sv::Rec { name, fields } => Value::Record(RecordCarrier {
            type_name: name.clone(),
            slots: fields
                .iter()
                .map(|f| witness(model, f))
                .collect::<Option<_>>()?,
        }),
        Sv::Opaque(_) | Sv::Seq { .. } | Sv::Map { .. } | Sv::Abs => return None,
    })
}

/// Relational divmod cache: (a, b, signed) -> (quotient, remainder, definition).
type DivKey = (Vec<Lit>, Vec<Lit>, bool);
type DivDef = (Vec<Lit>, Vec<Lit>, Lit);

struct Engine<'a> {
    code: BTreeMap<&'a str, Code<'a>>,
    cnf: Cnf,
    tables: BTreeMap<&'static str, [[u8; 4]; 4]>,
    entry: String,
    limits: SymLimits,
    queries: usize,
    /// sym-abs mode (over-approximating collections, text and loops).
    abs: bool,
    decls: Decls,
    /// The instruction being executed, named in abort reasons.
    cur: (String, usize),
    /// RO-07-3: relational quotient/remainder per (dividend, divisor, signed).
    divs: BTreeMap<DivKey, DivDef>,
    /// The scope's parameter types (counterexample synthesis).
    params: Vec<Type>,
    /// `sym-sum`: the helpers that may be summarized.
    pure: std::collections::BTreeSet<String>,
    /// RO-07-4: canonical polynomials of 32-bit words (ring normalization).
    ring: crate::ring::Ring,
    /// RO-07-1b: the candidate invariants of each loop header, by
    /// `(function, header)`; kept across restarts.
    inv: BTreeMap<(String, usize), Vec<Cand>>,
    /// RO-07-1b: the headers whose candidates this exploration has assumed.
    assumed: std::collections::BTreeSet<(String, usize)>,
    /// S11 `sym-ens`: helpers whose calls are replaced by their contract.
    ens: BTreeMap<String, EnsSlice>,
    /// S12 `sym-ind`: entry function's own contract slice when well-founded
    /// self-recursion induction is enabled.
    self_ens: Option<EnsSlice>,
    /// S12 `sym-ind`: deterministic measure parameter index for self-recursion.
    induct_param: Option<usize>,
}

impl Engine<'_> {
    fn ask_lenient(&mut self, oracle: &mut dyn Oracle, assume: &[Lit]) -> Step<Option<Vec<bool>>> {
        self.queries += 1;
        if self.queries > self.limits.max_queries {
            return Err(format!(
                "limit-queries: more than {} solver queries",
                self.limits.max_queries
            ));
        }
        oracle.query_lenient(&self.cnf, assume)
    }

    fn ask(&mut self, oracle: &mut dyn Oracle, assume: &[Lit]) -> Step<Option<Vec<bool>>> {
        self.queries += 1;
        if self.queries > self.limits.max_queries {
            return Err(format!(
                "limit-queries: more than {} solver queries",
                self.limits.max_queries
            ));
        }
        oracle.query(&self.cnf, assume)
    }
}

type Step<T> = Result<T, String>;

impl Engine<'_> {
    /// RO-07-3: relational division. `q` and `r` are fresh and `def` holds
    /// iff `a = q*b + r` exactly (64-bit, no wrap), `|r| < |b|` and `r` is
    /// zero or has the sign of `a` (unsigned: `r < b`). For a divisor that is
    /// non-zero and not `MIN / -1` (the caller's no-trap condition) exactly one
    /// pair satisfies it: the VM's truncating quotient and remainder. Sharing
    /// one pair between `/` and `%`, and building the product with the
    /// program's own multiplier rows (its low half hashes to the same gates
    /// as `q * b`), lets identities like `(a/b)*b + a%b == a` follow by unit
    /// propagation instead of a search through two divider circuits.
    fn divmod(&mut self, a: &[Lit], b: &[Lit], signed: bool) -> (Vec<Lit>, Vec<Lit>, Lit) {
        let key = (a.to_vec(), b.to_vec(), signed);
        if let Some(v) = self.divs.get(&key) {
            return v.clone();
        }
        let w = a.len();
        let c = &mut self.cnf;
        let (q, r) = (c.fresh_bv(w), c.fresh_bv(w));
        let ext = |v: &[Lit]| -> Vec<Lit> {
            let fill = if signed { v[w - 1] } else { FALSE };
            v.iter()
                .copied()
                .chain(std::iter::repeat_n(fill, w))
                .collect()
        };
        // Same operand order as the MulI32/MulU32 arms, so the low half is
        // the program's own product circuit.
        let prod = if q.as_slice() <= b {
            c.mul(&ext(&q), &ext(b), 2 * w)
        } else {
            c.mul(&ext(b), &ext(&q), 2 * w)
        };
        let sum = c.add(&prod, &ext(&r), FALSE).0;
        let exact = c.eq(&sum, &ext(a));
        let bound = if signed {
            let (nr, nb) = (c.neg(&r), c.neg(b));
            let ar = c.mux(r[w - 1], &nr, &r);
            let ab = c.mux(b[w - 1], &nb, b);
            let lt = c.ult(&ar, &ab);
            let rz = c.eq(&r, &Cnf::constant(0, w));
            let same = not(c.xor(r[w - 1], a[w - 1]));
            let sign = c.or(rz, same);
            c.and(lt, sign)
        } else {
            c.ult(&r, b)
        };
        let def = c.and(exact, bound);
        let v = (q, r, def);
        self.divs.insert(key, v.clone());
        v
    }

    /// RO-07-4: a `$int_*` call of the rev32 wide families, with the VM's
    /// semantics (exact arithmetic that traps on overflow, division by zero
    /// traps, shifts trap unless `0 <= amount < width`, `>>` arithmetic for
    /// signed families). Returns the alternative results, each with the
    /// condition under which the VM produces it (the complement traps).
    fn int_call(&mut self, name: &str, args: &[Sv]) -> Step<Vec<(Sv, Lit)>> {
        let int = |v: &Sv| match v {
            Sv::I(b, s) => Ok((b.clone(), *s)),
            other => Err(format!("unsupported: {name} on {}", kind(other))),
        };
        let code_of = |v: &Sv| match v {
            Sv::I(b, _) => konst(b).ok_or_else(|| format!("unsupported: symbolic width in {name}")),
            other => Err(format!("unsupported: {name} on {}", kind(other))),
        };
        match name {
            "$int_const" => {
                let (w, s) = int_width(code_of(&args[0])?).ok_or("unsupported: width code")?;
                let bits = (code_of(&args[1])? << 32) | code_of(&args[2])?;
                Ok(vec![(Sv::I(Cnf::constant(bits, w), s), TRUE)])
            }
            "$int_cast" | "$int_try_cast" => {
                let (b, s1) = int(&args[0])?;
                let (w2, s2) = int_width(code_of(&args[1])?).ok_or("unsupported: width code")?;
                let wide = ext(&b, s1, 66);
                let ok = fits(&mut self.cnf, &wide, w2, s2);
                let v = Sv::I(wide[..w2].to_vec(), s2);
                if name == "$int_cast" {
                    return Ok(vec![(v, ok)]);
                }
                Ok(vec![
                    (adt_sv("Option", "Some", 1, vec![v]), ok),
                    (adt_sv("Option", "None", 0, vec![]), not(ok)),
                ])
            }
            "$int_neg" => {
                let (b, s) = int(&args[0])?;
                let w = b.len();
                let c = &mut self.cnf;
                Ok(vec![if s {
                    let min = c.eq(&b, &Cnf::constant(1 << (w - 1), w));
                    (Sv::I(c.neg(&b), true), not(min))
                } else {
                    let zero = c.eq(&b, &Cnf::constant(0, w));
                    (Sv::I(Cnf::constant(0, w), false), zero)
                }])
            }
            "$int_not" => {
                let (b, s) = int(&args[0])?;
                Ok(vec![(Sv::I(b.iter().map(|l| not(*l)).collect(), s), TRUE)])
            }
            _ => {
                let ((a, s), (b, _)) = (int(&args[0])?, int(&args[1])?);
                let w = a.len();
                if b.len() != w {
                    return Err(format!("unsupported: {name} on mixed widths"));
                }
                let c = &mut self.cnf;
                let out = |v: Vec<Lit>, ok: Lit| Ok(vec![(Sv::I(v, s), ok)]);
                match name {
                    "$int_add" | "$int_sub" => {
                        let (x, y) = (ext(&a, s, w + 1), ext(&b, s, w + 1));
                        let r = if name == "$int_add" {
                            c.add(&x, &y, FALSE).0
                        } else {
                            c.sub(&x, &y).0
                        };
                        let ok = fits(c, &r, w, s);
                        out(r[..w].to_vec(), ok)
                    }
                    "$int_mul" => {
                        let (x, y) = (ext(&a, s, 2 * w), ext(&b, s, 2 * w));
                        let r = if x <= y {
                            c.mul(&x, &y, 2 * w)
                        } else {
                            c.mul(&y, &x, 2 * w)
                        };
                        let ok = fits(c, &r, w, s);
                        out(r[..w].to_vec(), ok)
                    }
                    "$int_div" | "$int_mod" => {
                        let zero = c.eq(&b, &Cnf::constant(0, w));
                        let ovf = if s {
                            let amin = c.eq(&a, &Cnf::constant(1 << (w - 1), w));
                            let bneg = c.eq(&b, &vec![TRUE; w]);
                            c.and(amin, bneg)
                        } else {
                            FALSE
                        };
                        let (q, r, def) = self.divmod(&a, &b, s);
                        let c = &mut self.cnf;
                        if name == "$int_div" {
                            // MIN / -1 is out of range: the VM traps.
                            let ok = c.and(not(zero), not(ovf));
                            let ok = c.and(ok, def);
                            out(q, ok)
                        } else {
                            // MIN % -1 is 0 (no pair satisfies def there).
                            let d = c.or(ovf, def);
                            let ok = c.and(not(zero), d);
                            let r = c.mux(ovf, &Cnf::constant(0, w), &r);
                            out(r, ok)
                        }
                    }
                    "$int_lt" | "$int_le" => {
                        let lt = |c: &mut Cnf, x: &[Lit], y: &[Lit]| {
                            if s {
                                c.slt(x, y)
                            } else {
                                c.ult(x, y)
                            }
                        };
                        let r = if name == "$int_lt" {
                            lt(c, &a, &b)
                        } else {
                            not(lt(c, &b, &a))
                        };
                        Ok(vec![(Sv::B(r), TRUE)])
                    }
                    "$int_and" | "$int_or" | "$int_xor" => {
                        let r = (0..w)
                            .map(|i| match name {
                                "$int_and" => c.and(a[i], b[i]),
                                "$int_or" => c.or(a[i], b[i]),
                                _ => c.xor(a[i], b[i]),
                            })
                            .collect();
                        out(r, TRUE)
                    }
                    "$int_shl" | "$int_shr" => {
                        let width = Cnf::constant(w as u64, w);
                        let ok = if s {
                            let lt = c.slt(&b, &width);
                            c.and(not(b[w - 1]), lt)
                        } else {
                            c.ult(&b, &width)
                        };
                        // Barrel shifter over the amount's low log2(w) bits
                        // (the rest are zero whenever `ok` holds).
                        let mut r = a.clone();
                        let mut k = 0;
                        while (1usize << k) < w {
                            let sh = 1usize << k;
                            let fill = if name == "$int_shr" && s {
                                r[w - 1]
                            } else {
                                FALSE
                            };
                            let shifted: Vec<Lit> = (0..w)
                                .map(|i| {
                                    if name == "$int_shl" {
                                        if i >= sh {
                                            r[i - sh]
                                        } else {
                                            FALSE
                                        }
                                    } else if i + sh < w {
                                        r[i + sh]
                                    } else {
                                        fill
                                    }
                                })
                                .collect();
                            r = c.mux(b[k], &shifted, &r);
                            k += 1;
                        }
                        out(r, ok)
                    }
                    _ => Err(format!("unsupported-op call {name}")),
                }
            }
        }
    }

    /// RO-07-4: fixed-point arithmetic on raw i32 thousandths, as the VM:
    /// exact i64 intermediates, `*` then `/ 1000` and `* 1000` then `/ b`
    /// truncating toward zero; the result must fit i32 (else the VM traps),
    /// and `/` by zero traps. Returns the result, the no-trap condition and
    /// the condition that the truncation discarded a remainder (RO-07-4b).
    ///
    /// SEP-W5T: a constant operand that makes the scaling exact (`a * k` with
    /// `k` a multiple of 1000, `a / k` with `k` dividing 1000) is the exact
    /// integer product `a * (k / 1000)` or `a * (1000 / k)`: the same value,
    /// with no divider circuit for the solver to see through.
    fn fx_op(&mut self, op: &IrInstr, a: &[Lit], b: &[Lit]) -> (Vec<Lit>, Lit, Lit) {
        let (x, y) = (ext(a, true, 64), ext(b, true, 64));
        let thousand = Cnf::constant(1000, 64);
        let scale = |k: Option<u64>, div: bool| {
            let k = k? as u32 as i32 as i64;
            match div {
                false if k % 1000 == 0 => Some(k / 1000),
                true if k != 0 && 1000 % k == 0 => Some(1000 / k),
                _ => None,
            }
        };
        let exact = match op {
            IrInstr::MulFx { .. } => scale(konst(b), false)
                .map(|m| (&x, m))
                .or_else(|| scale(konst(a), false).map(|m| (&y, m))),
            IrInstr::DivFx { .. } => scale(konst(b), true).map(|m| (&x, m)),
            _ => None,
        };
        let (wide, pre, inexact) = match (op, exact) {
            (_, Some((v, m))) => {
                let m = Cnf::constant(m as u64, 64);
                (self.cnf.mul(v, &m, 64), TRUE, FALSE)
            }
            (IrInstr::AddFx { .. }, _) => (self.cnf.add(&x, &y, FALSE).0, TRUE, FALSE),
            (IrInstr::SubFx { .. }, _) => (self.cnf.sub(&x, &y).0, TRUE, FALSE),
            (IrInstr::MulFx { .. }, _) => {
                let p = if x <= y {
                    self.cnf.mul(&x, &y, 64)
                } else {
                    self.cnf.mul(&y, &x, 64)
                };
                let (q, r, def) = self.divmod(&p, &thousand, true);
                let rem = r.iter().fold(FALSE, |acc, l| self.cnf.or(acc, *l));
                (q, def, rem)
            }
            _ => {
                let p = if x <= thousand {
                    self.cnf.mul(&x, &thousand, 64)
                } else {
                    self.cnf.mul(&thousand, &x, 64)
                };
                let zero = self.cnf.eq(b, &Cnf::constant(0, 32));
                let (q, r, def) = self.divmod(&p, &y, true);
                let rem = r.iter().fold(FALSE, |acc, l| self.cnf.or(acc, *l));
                (q, self.cnf.and(not(zero), def), rem)
            }
        };
        let fit = fits(&mut self.cnf, &wide, 32, true);
        let ok = self.cnf.and(pre, fit);
        (wide[..32].to_vec(), ok, inexact)
    }

    /// SEP-W5T / RO-07-4: the order builtins on f64 (IEEE: false on NaN) and
    /// fx (raw i32 order), and f64 `abs` (clears the sign bit). `None`: not
    /// one of these. Host libm functions have no bit-exact portable result,
    /// so outside the abstraction they are an explicit limit, not a guess.
    /// A builtin with an exact encoding: its value and the literals that name
    /// why a failure through it happened (NaN operand, rounding).
    fn real_call(&mut self, name: &str, args: &[u16], frame: &Frame) -> Step<Option<(Sv, Causes)>> {
        // A program function of that name wins over the builtin (as in the VM).
        if self.code.contains_key(name) {
            return Ok(None);
        }
        match name {
            "$real_lt" | "$real_le" => {
                let le = name == "$real_le";
                Ok(Some(match (get(frame, args[0])?, get(frame, args[1])?) {
                    (Sv::F(a), Sv::F(b)) => {
                        let nan = crate::fp::unordered(&mut self.cnf, &a, &b);
                        (Sv::B(crate::fp::lt(&mut self.cnf, &a, &b, le)), vec![(nan, UNORDERED)])
                    }
                    (Sv::X(a), Sv::X(b)) if le => (Sv::B(not(self.cnf.slt(&b, &a))), vec![]),
                    (Sv::X(a), Sv::X(b)) => (Sv::B(self.cnf.slt(&a, &b)), vec![]),
                    _ if self.abs => (Sv::B(self.cnf.fresh()), vec![]),
                    (a, b) => {
                        return Err(format!("unsupported: {name} on {} and {}", kind(&a), kind(&b)))
                    }
                }))
            }
            "abs" => match get(frame, args[0])? {
                Sv::F(a) => Ok(Some((Sv::F(crate::fp::abs(&a)), vec![]))),
                _ => Ok(None),
            },
            "sqrt" => match get(frame, args[0])? {
                // Correctly rounded in IEEE 754 and Rust: exact, host-independent.
                Sv::F(a) => {
                    let (r, inexact) = crate::fp::sqrt(&mut self.cnf, &a);
                    let (nan, _) = crate::fp::exceptional(&mut self.cnf, &r);
                    Ok(Some((Sv::F(r), vec![(inexact, "f64 rounding"), (nan, "f64 NaN")])))
                }
                _ => Ok(None),
            },
            "sin" | "cos" | "tan" | "pow" if !self.abs => Err(format!(
                "unsupported: f64 '{name}' is the host's libm result, not a bit-exact portable operation; it has no proof semantics (sym-abs treats it as an arbitrary f64)"
            )),
            _ => Ok(None),
        }
    }

    fn quad_eq(&mut self, q: [Lit; 2], k: u8) -> Lit {
        let a = if k & 1 == 1 { q[0] } else { not(q[0]) };
        let b = if k & 2 == 2 { q[1] } else { not(q[1]) };
        self.cnf.and(a, b)
    }

    fn quad_op(&mut self, op: &'static str, a: [Lit; 2], b: [Lit; 2]) -> Step<[Lit; 2]> {
        let t = *self
            .tables
            .get(op)
            .ok_or_else(|| format!("unsupported-op quad {op}"))?;
        let mut out = [FALSE, FALSE];
        for i in 0..4u8 {
            for j in 0..4u8 {
                let r = t[usize::from(i)][usize::from(j)];
                if r == 0 {
                    continue;
                }
                let ai = self.quad_eq(a, i);
                let bj = self.quad_eq(b, j);
                let hit = self.cnf.and(ai, bj);
                for (k, o) in out.iter_mut().enumerate() {
                    if r >> k & 1 == 1 {
                        *o = self.cnf.or(*o, hit);
                    }
                }
            }
        }
        Ok(out)
    }

    fn equal(&mut self, a: &Sv, b: &Sv) -> Step<Lit> {
        let abstract_ = |v: &Sv| matches!(v, Sv::Seq { .. } | Sv::Map { .. } | Sv::Abs);
        if self.abs && (abstract_(a) || abstract_(b)) {
            // Equality of untracked contents: any answer (over-approximation).
            return Ok(self.cnf.fresh());
        }
        Ok(match (a, b) {
            (Sv::B(x), Sv::B(y)) => not(self.cnf.xor(*x, *y)),
            // RO-07-4: equal polynomials over Z/2^32 are equal words.
            (Sv::I(x, _), Sv::I(y, _)) if self.ring.same(x, y) => TRUE,
            (Sv::I(x, _), Sv::I(y, _)) if x.len() == y.len() => self.cnf.eq(x, y),
            (Sv::X(x), Sv::X(y)) => self.cnf.eq(x, y),
            (Sv::F(x), Sv::F(y)) => crate::fp::eq(&mut self.cnf, x, y),
            (Sv::Q(x), Sv::Q(y)) => self.cnf.eq(x, y),
            (Sv::Unit, Sv::Unit) => TRUE,
            (Sv::Tup(x), Sv::Tup(y)) | (Sv::Rec { fields: x, .. }, Sv::Rec { fields: y, .. })
                if x.len() == y.len() =>
            {
                let mut acc = TRUE;
                for (p, q) in x.iter().zip(y) {
                    let e = self.equal(p, q)?;
                    acc = self.cnf.and(acc, e);
                }
                acc
            }
            (
                Sv::Adt {
                    tag: t1,
                    fields: f1,
                    ..
                },
                Sv::Adt {
                    tag: t2,
                    fields: f2,
                    ..
                },
            ) => {
                if t1 != t2 || f1.len() != f2.len() {
                    FALSE
                } else {
                    let mut acc = TRUE;
                    for (p, q) in f1.iter().zip(f2) {
                        let e = self.equal(p, q)?;
                        acc = self.cnf.and(acc, e);
                    }
                    acc
                }
            }
            _ => return Err("unsupported-op structural comparison of unmodeled values".to_string()),
        })
    }
}

fn get(frame: &Frame, r: u16) -> Step<Sv> {
    frame
        .regs
        .get(&r)
        .cloned()
        .ok_or_else(|| format!("unsupported: register r{r} read before write"))
}

fn as_b(cnf: &mut Cnf, v: Sv) -> Step<Lit> {
    match v {
        Sv::B(l) => Ok(l),
        // sym-abs: a well-typed arbitrary value used as a bool.
        Sv::Abs => Ok(cnf.fresh()),
        other => Err(format!("unsupported: expected bool, got {}", kind(&other))),
    }
}

fn as_i(cnf: &mut Cnf, v: Sv) -> Step<Vec<Lit>> {
    match v {
        // Only 32-bit values: wide families go through the `$int_*` calls.
        Sv::I(b, _) if b.len() == 32 => Ok(b),
        Sv::Abs => Ok(cnf.fresh_bv(32)),
        other => Err(format!(
            "unsupported: expected integer, got {}",
            kind(&other)
        )),
    }
}

fn as_q(cnf: &mut Cnf, v: Sv) -> Step<[Lit; 2]> {
    match v {
        Sv::Q(q) => Ok(q),
        Sv::Abs => Ok([cnf.fresh(), cnf.fresh()]),
        other => Err(format!("unsupported: expected quad, got {}", kind(&other))),
    }
}

fn kind(v: &Sv) -> String {
    match v {
        Sv::Opaque(t) => format!("opaque value of type {t}"),
        Sv::B(_) => "bool".into(),
        Sv::I(..) => "integer".into(),
        Sv::X(_) => "fx".into(),
        Sv::F(_) => "f64".into(),
        Sv::Q(_) => "quad".into(),
        Sv::Tup(_) => "tuple".into(),
        Sv::Rec { .. } => "record".into(),
        Sv::Adt { .. } => "adt".into(),
        Sv::Unit => "unit".into(),
        Sv::Seq { .. } => "abstract sequence".into(),
        Sv::Map { .. } => "abstract map".into(),
        Sv::Abs => "abstract value".into(),
    }
}

fn op_name(i: &IrInstr) -> String {
    let s = format!("{i:?}");
    s.split([' ', '{', '(']).next().unwrap_or("?").to_string()
}

const I32_MIN: u64 = 0x8000_0000;
const MINUS_ONE: u64 = 0xFFFF_FFFF;

/// Explores `entry` with symbolic parameters of `params` types.
pub(crate) fn explore(
    ir: &[IrFunction],
    entry: &str,
    params: &[Type],
    decls: &Decls,
    oracle: &mut dyn Oracle,
    limits: SymLimits,
    abs: bool,
) -> Exploration {
    explore_reusing(
        ir,
        entry,
        params,
        decls,
        oracle,
        limits,
        abs,
        &Default::default(),
    )
}

/// `explore`, where a call to a helper in `reuse` (whose `ensures` the
/// caller has checked to be proved) assumes its `requires` and `ensures`
/// instead of running its body (S11, method `sym-ens`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn explore_reusing(
    ir: &[IrFunction],
    entry: &str,
    params: &[Type],
    decls: &Decls,
    oracle: &mut dyn Oracle,
    limits: SymLimits,
    abs: bool,
    reuse: &std::collections::BTreeSet<String>,
) -> Exploration {
    // RO-07-1b: each restart has strictly fewer candidates, so this ends.
    let mut inv = BTreeMap::new();
    loop {
        let (out, restart) = explore_round(
            ir, entry, params, decls, oracle, limits, abs, &mut inv, reuse,
        );
        if !restart {
            return out;
        }
    }
}

/// One exploration; `true`: an assumed candidate invariant failed (restart).
#[allow(clippy::too_many_arguments)]
fn explore_round(
    ir: &[IrFunction],
    entry: &str,
    params: &[Type],
    decls: &Decls,
    oracle: &mut dyn Oracle,
    limits: SymLimits,
    abs: bool,
    inv: &mut BTreeMap<(String, usize), Vec<Cand>>,
    reuse: &std::collections::BTreeSet<String>,
) -> (Exploration, bool) {
    let mut out = Exploration::default();
    let decls = &Decls {
        abs,
        ..decls.clone()
    };
    let mut code = BTreeMap::new();
    for f in ir {
        let mut labels = BTreeMap::new();
        let mut ordinal = BTreeMap::new();
        let mut k = 0;
        for (i, instr) in f.instrs.iter().enumerate() {
            match instr {
                IrInstr::Label { name } => {
                    labels.insert(name.as_str(), i);
                }
                IrInstr::Assert { .. } => {
                    ordinal.insert(i, k);
                    k += 1;
                }
                _ => {}
            }
        }
        let loops = if abs {
            loop_regions(f, &labels)
        } else {
            BTreeMap::new()
        };
        code.insert(
            f.name.as_str(),
            Code {
                f,
                labels,
                ordinal,
                loops,
            },
        );
    }
    let mut tables = BTreeMap::new();
    for op in [
        "and",
        "or",
        "implies",
        "truth_and",
        "truth_or",
        "truth_implies",
        "not",
        "truth_not",
    ] {
        if let Some(t) = sm_vm::quad_op_table(op) {
            tables.insert(op, t);
        }
    }
    let mut e = Engine {
        code,
        cnf: Cnf::new(),
        tables,
        entry: entry.to_string(),
        limits,
        queries: 0,
        abs,
        decls: decls.clone(),
        cur: (String::new(), 0),
        divs: BTreeMap::new(),
        params: params.to_vec(),
        pure: if limits.summaries {
            ir.iter()
                .map(|f| f.name.as_str())
                .filter(|n| *n != entry)
                .filter(|n| crate::contract_proof::hidden_state_reason(ir, n).is_none())
                .filter(|n| {
                    !ir.iter().any(|f| {
                        f.name == *n
                            && f.instrs.iter().any(|i| {
                                matches!(
                                    i,
                                    IrInstr::Assert {
                                        origin: AssertOrigin::Requires(_),
                                        ..
                                    }
                                )
                            })
                    })
                })
                .map(str::to_string)
                .collect()
        } else {
            Default::default()
        },
        ring: Default::default(),
        inv: std::mem::take(inv),
        assumed: Default::default(),
        ens: ir
            .iter()
            .filter(|f| f.name != entry && reuse.contains(&f.name))
            .filter(|f| decls.rets.contains_key(&f.name))
            .filter_map(|f| Some((f.name.clone(), ens_slice(ir, f)?)))
            .collect(),
        self_ens: if limits.induction {
            ir.iter()
                .find(|f| f.name == entry)
                .filter(|f| decls.rets.contains_key(&f.name))
                .and_then(|f| ens_slice(ir, f))
        } else {
            None
        },
        induct_param: if limits.induction {
            ir.iter()
                .find(|f| f.name == entry)
                .and_then(|f| pick_measure_param(f, params))
        } else {
            None
        },
    };
    if !e.code.contains_key(entry) {
        out.aborted = Some(format!("no IR function '{entry}'"));
        return (out, false);
    }
    // One initial path per combination of ADT variants of the parameters.
    let mut starts: Vec<Vec<Sv>> = vec![Vec::new()];
    for ty in params {
        let alts = param_alternatives(&mut e.cnf, ty, decls);
        starts = starts
            .into_iter()
            .flat_map(|prefix| {
                alts.iter().map(move |a| {
                    let mut p = prefix.clone();
                    p.push(a.clone());
                    p
                })
            })
            .collect();
    }
    let mut work: Vec<(Path, Vec<Sv>)> = starts
        .into_iter()
        .rev()
        .map(|args| {
            let regs = args
                .iter()
                .enumerate()
                .map(|(i, v)| (i as u16, v.clone()))
                .collect();
            let frame = Frame {
                func: entry.to_string(),
                ip: 0,
                regs,
                vars: BTreeMap::new(),
                ret_dst: None,
                headers: Default::default(),
                contract: None,
            };
            (
                Path {
                    frames: vec![frame],
                    pc: Vec::new(),
                    steps: 0,
                    abstracted: false,
                    causes: Vec::new(),
                    sqrts: Vec::new(),
                },
                args,
            )
        })
        .collect();
    while let Some((path, args)) = work.pop() {
        out.paths += 1;
        if out.paths > e.limits.max_paths {
            out.aborted = Some(format!(
                "limit-paths: more than {} paths",
                e.limits.max_paths
            ));
            return (out, false);
        }
        if e.cnf.vars > e.limits.max_vars {
            out.aborted = Some(format!(
                "limit-encoding: more than {} variables",
                e.limits.max_vars
            ));
            return (out, false);
        }
        match run_path(&mut e, path, &args, oracle, &mut out) {
            Ok(forks) => work.extend(forks.into_iter().rev().map(|p| (p, args.clone()))),
            Err(reason) if reason == HOUDINI => {
                *inv = std::mem::take(&mut e.inv);
                return (out, true);
            }
            Err(reason) => {
                out.aborted = Some(if e.abs {
                    format!("{reason} [at {}@{}]", e.cur.0, e.cur.1)
                } else {
                    reason
                });
                return (out, false);
            }
        }
    }
    (out, false)
}

/// Runs one path until it ends (`Ok(vec![])`) or forks.
fn run_path(
    e: &mut Engine<'_>,
    mut path: Path,
    args: &[Sv],
    oracle: &mut dyn Oracle,
    out: &mut Exploration,
) -> Step<Vec<Path>> {
    loop {
        path.steps += 1;
        if path.steps > e.limits.max_steps_per_path {
            return Err(format!(
                "limit-unroll: a path exceeded {} instructions",
                e.limits.max_steps_per_path
            ));
        }
        let depth = path.frames.len();
        let fi = depth - 1;
        let func = path.frames[fi].func.clone();
        let ip = path.frames[fi].ip;
        if let Some(sl) = path.frames[fi].contract {
            if ip == sl.req_end {
                // sym-ens: the requires held (else the callee traps and the
                // path ends); the body is replaced by an arbitrary result of
                // the return type, constrained by the ensures below.
                let alts = param_alternatives(&mut e.cnf, &e.decls.rets[&func].clone(), &e.decls);
                let mut forks: Vec<Path> = alts
                    .into_iter()
                    .map(|a| {
                        let mut p = path.clone();
                        p.frames[fi].ip = sl.ens_start;
                        p.frames[fi].regs.insert(sl.result_reg, a);
                        p
                    })
                    .collect();
                if forks.len() != 1 {
                    return Ok(forks);
                }
                path = forks.pop().expect("one result");
                continue;
            }
        }
        let (instr, ordinal) = {
            let c = &e.code[func.as_str()];
            let instr =
                c.f.instrs
                    .get(ip)
                    .cloned()
                    .ok_or_else(|| format!("unsupported: fell off the end of '{func}'"))?;
            (instr, c.ordinal.get(&ip).copied())
        };
        if e.abs {
            let region = e.code[func.as_str()].loops.get(&ip).cloned();
            if let Some(region) = region {
                // RO-07-1b: every arrival (entry or back edge) must satisfy
                // the header's candidate invariants.
                let key = (func.clone(), ip);
                if e.limits.invariants {
                    if !e.inv.contains_key(&key) {
                        let f = e.code[func.as_str()].f;
                        let c = loop_candidates(
                            &path.frames[fi],
                            &region,
                            f,
                            ip,
                            e.limits.affine_invariants,
                        );
                        e.inv.insert(key.clone(), c);
                    }
                    check_invariants(e, oracle, &path, fi, &key)?;
                }
                // Inductive loop rule (invariant: type-preserving havoc). A
                // generalized value stands for every value of its type, so a
                // later arrival is covered by the generalized state: the path
                // ends.
                if !path.frames[fi].headers.insert(ip) {
                    return Ok(Vec::new());
                }
                path.abstracted = true;
                for r in &region.regs {
                    path.frames[fi].regs.remove(r);
                }
                // One continuation per combination of enum variants of the
                // generalized variables.
                let mut forks = vec![path.clone()];
                for v in &region.vars {
                    let Some(old) = path.frames[fi].vars.get(v).cloned() else {
                        continue;
                    };
                    let alts = generalize_alts(&mut e.cnf, &e.decls, &old);
                    forks = forks
                        .into_iter()
                        .flat_map(|p| {
                            alts.iter().map(move |a| {
                                let mut q = p.clone();
                                q.frames[fi].vars.insert(v.clone(), a.clone());
                                q
                            })
                        })
                        .collect();
                }
                if e.limits.invariants {
                    // ...and the generalized state assumes them.
                    e.assumed.insert(key.clone());
                    let cands = e.inv[&key].clone();
                    for p in &mut forks {
                        for c in &cands {
                            if let Some(l) = cand_lit(&mut e.cnf, &p.frames[fi], c) {
                                p.pc.push(l);
                            }
                        }
                    }
                }
                if forks.len() > 1 {
                    for p in &mut forks {
                        p.frames[fi].ip = ip + 1;
                    }
                    return Ok(forks);
                }
                path = forks.pop().expect("one continuation");
            }
        }
        path.frames[fi].ip += 1;
        if e.abs {
            e.cur = (func.clone(), ip);
        }
        let frame = &path.frames[fi];
        macro_rules! set {
            ($dst:expr, $v:expr) => {{
                let v = $v;
                path.frames[fi].regs.insert($dst, v);
            }};
        }
        match instr {
            IrInstr::Label { .. } => {}
            IrInstr::LoadBool { dst, val } => set!(dst, Sv::B(if val { TRUE } else { FALSE })),
            IrInstr::LoadI32 { dst, val } => {
                set!(dst, Sv::I(Cnf::constant(u64::from(val as u32), 32), true))
            }
            IrInstr::LoadU32 { dst, val } => {
                set!(dst, Sv::I(Cnf::constant(u64::from(val), 32), false))
            }
            IrInstr::LoadQ { dst, val } => {
                let k = match format!("{val:?}").as_str() {
                    "N" => 0u64,
                    "F" => 1,
                    "T" => 2,
                    "S" => 3,
                    other => return Err(format!("unsupported: quad literal {other}")),
                };
                let c = Cnf::constant(k, 2);
                set!(dst, Sv::Q([c[0], c[1]]))
            }
            IrInstr::LoadVar { dst, name } => {
                let v =
                    frame.vars.get(&name).cloned().ok_or_else(|| {
                        format!("unsupported: variable '{name}' read before write")
                    })?;
                set!(dst, v)
            }
            IrInstr::StoreVar { name, src, .. } => {
                let v = get(frame, src)?;
                path.frames[fi].vars.insert(name, v);
            }
            IrInstr::BoolAnd { dst, lhs, rhs } | IrInstr::BoolOr { dst, lhs, rhs } => {
                let (a, b) = (
                    as_b(&mut e.cnf, get(frame, lhs)?)?,
                    as_b(&mut e.cnf, get(frame, rhs)?)?,
                );
                let r = if matches!(instr, IrInstr::BoolAnd { .. }) {
                    e.cnf.and(a, b)
                } else {
                    e.cnf.or(a, b)
                };
                set!(dst, Sv::B(r))
            }
            IrInstr::BoolNot { dst, src } => {
                set!(dst, Sv::B(not(as_b(&mut e.cnf, get(frame, src)?)?)))
            }
            IrInstr::QAnd { dst, lhs, rhs }
            | IrInstr::QOr { dst, lhs, rhs }
            | IrInstr::QImpl { dst, lhs, rhs }
            | IrInstr::QTruthAnd { dst, lhs, rhs }
            | IrInstr::QTruthOr { dst, lhs, rhs }
            | IrInstr::QTruthImpl { dst, lhs, rhs } => {
                let op = match instr {
                    IrInstr::QAnd { .. } => "and",
                    IrInstr::QOr { .. } => "or",
                    IrInstr::QImpl { .. } => "implies",
                    IrInstr::QTruthAnd { .. } => "truth_and",
                    IrInstr::QTruthOr { .. } => "truth_or",
                    _ => "truth_implies",
                };
                let (a, b) = (
                    as_q(&mut e.cnf, get(frame, lhs)?)?,
                    as_q(&mut e.cnf, get(frame, rhs)?)?,
                );
                let r = e.quad_op(op, a, b)?;
                set!(dst, Sv::Q(r))
            }
            IrInstr::QNot { dst, src } | IrInstr::QTruthNot { dst, src } => {
                let op = if matches!(instr, IrInstr::QNot { .. }) {
                    "not"
                } else {
                    "truth_not"
                };
                let a = as_q(&mut e.cnf, get(frame, src)?)?;
                let r = e.quad_op(op, a, a)?;
                set!(dst, Sv::Q(r))
            }
            IrInstr::CmpEq { dst, lhs, rhs } | IrInstr::CmpNe { dst, lhs, rhs } => {
                let (a, b) = (get(frame, lhs)?, get(frame, rhs)?);
                if let (Sv::F(x), Sv::F(y)) = (&a, &b) {
                    let nan = crate::fp::unordered(&mut e.cnf, x, y);
                    if nan != FALSE {
                        path.causes.push((nan, UNORDERED));
                    }
                }
                let eq = e.equal(&a, &b)?;
                set!(
                    dst,
                    Sv::B(if matches!(instr, IrInstr::CmpEq { .. }) {
                        eq
                    } else {
                        not(eq)
                    })
                )
            }
            IrInstr::CmpI32Lt { dst, lhs, rhs }
            | IrInstr::CmpI32Le { dst, lhs, rhs }
            | IrInstr::CmpU32Lt { dst, lhs, rhs }
            | IrInstr::CmpU32Le { dst, lhs, rhs } => {
                let (a, b) = (
                    as_i(&mut e.cnf, get(frame, lhs)?)?,
                    as_i(&mut e.cnf, get(frame, rhs)?)?,
                );
                let r = match instr {
                    IrInstr::CmpI32Lt { .. } => e.cnf.slt(&a, &b),
                    IrInstr::CmpI32Le { .. } => not(e.cnf.slt(&b, &a)),
                    IrInstr::CmpU32Lt { .. } => e.cnf.ult(&a, &b),
                    _ => not(e.cnf.ult(&b, &a)),
                };
                set!(dst, Sv::B(r))
            }
            IrInstr::AddI32 { dst, lhs, rhs }
            | IrInstr::SubI32 { dst, lhs, rhs }
            | IrInstr::MulI32 { dst, lhs, rhs } => {
                let (a, b) = (
                    as_i(&mut e.cnf, get(frame, lhs)?)?,
                    as_i(&mut e.cnf, get(frame, rhs)?)?,
                );
                let r = match instr {
                    IrInstr::AddI32 { .. } => e.cnf.add(&a, &b, FALSE).0,
                    IrInstr::SubI32 { .. } => e.cnf.sub(&a, &b).0,
                    // Commutativity: one circuit per operand pair (RO-07-3).
                    _ if a <= b => e.cnf.mul(&a, &b, 32),
                    _ => e.cnf.mul(&b, &a, 32),
                };
                e.ring.record(&r, ring_op(&instr), &a, &b);
                // RO-07-4b: the VM wraps; note when the exact result differs.
                let (x, y) = (ext(&a, true, 64), ext(&b, true, 64));
                let exact = match instr {
                    IrInstr::AddI32 { .. } => e.cnf.add(&x, &y, FALSE).0,
                    IrInstr::SubI32 { .. } => e.cnf.sub(&x, &y).0,
                    _ if x <= y => e.cnf.mul(&x, &y, 64),
                    _ => e.cnf.mul(&y, &x, 64),
                };
                let fit = fits(&mut e.cnf, &exact, 32, true);
                if fit != TRUE {
                    path.causes.push((not(fit), "i32 wrap-around"));
                }
                set!(dst, Sv::I(r, true))
            }
            IrInstr::DivI32 { dst, lhs, rhs } | IrInstr::ModI32 { dst, lhs, rhs } => {
                let (a, b) = (
                    as_i(&mut e.cnf, get(frame, lhs)?)?,
                    as_i(&mut e.cnf, get(frame, rhs)?)?,
                );
                let zero = e.cnf.eq(&b, &Cnf::constant(0, 32));
                let amin = e.cnf.eq(&a, &Cnf::constant(I32_MIN, 32));
                let bneg = e.cnf.eq(&b, &Cnf::constant(MINUS_ONE, 32));
                let ovf = e.cnf.and(amin, bneg);
                let trap = e.cnf.or(zero, ovf);
                path.pc.push(not(trap));
                let (q, r, def) = e.divmod(&a, &b, true);
                path.pc.push(def);
                set!(
                    dst,
                    Sv::I(
                        if matches!(instr, IrInstr::DivI32 { .. }) {
                            q
                        } else {
                            r
                        },
                        true
                    )
                )
            }
            IrInstr::AddU32 { dst, lhs, rhs }
            | IrInstr::SubU32 { dst, lhs, rhs }
            | IrInstr::MulU32 { dst, lhs, rhs } => {
                let (a, b) = (
                    as_i(&mut e.cnf, get(frame, lhs)?)?,
                    as_i(&mut e.cnf, get(frame, rhs)?)?,
                );
                let r = match instr {
                    IrInstr::AddU32 { .. } => {
                        let (s, carry) = e.cnf.add(&a, &b, FALSE);
                        path.pc.push(not(carry));
                        s
                    }
                    IrInstr::SubU32 { .. } => {
                        let (d, ge) = e.cnf.sub(&a, &b);
                        path.pc.push(ge);
                        d
                    }
                    _ => {
                        let wide = if a <= b {
                            e.cnf.mul(&a, &b, 64)
                        } else {
                            e.cnf.mul(&b, &a, 64)
                        };
                        let mut high = FALSE;
                        for l in &wide[32..] {
                            high = e.cnf.or(high, *l);
                        }
                        path.pc.push(not(high));
                        wide[..32].to_vec()
                    }
                };
                // The low word; an overflow trapped (the path ended) above.
                e.ring.record(&r, ring_op(&instr), &a, &b);
                set!(dst, Sv::I(r, false))
            }
            IrInstr::DivU32 { dst, lhs, rhs } | IrInstr::ModU32 { dst, lhs, rhs } => {
                let (a, b) = (
                    as_i(&mut e.cnf, get(frame, lhs)?)?,
                    as_i(&mut e.cnf, get(frame, rhs)?)?,
                );
                let zero = e.cnf.eq(&b, &Cnf::constant(0, 32));
                path.pc.push(not(zero));
                let (q, r, def) = e.divmod(&a, &b, false);
                path.pc.push(def);
                set!(
                    dst,
                    Sv::I(
                        if matches!(instr, IrInstr::DivU32 { .. }) {
                            q
                        } else {
                            r
                        },
                        false
                    )
                )
            }
            IrInstr::MakeTuple { dst, items } => {
                let v = items.iter().map(|r| get(frame, *r)).collect::<Step<_>>()?;
                set!(dst, Sv::Tup(v))
            }
            IrInstr::TupleGet { dst, src, index } => match get(frame, src)? {
                Sv::Tup(items) => {
                    let v = items
                        .get(usize::from(index))
                        .cloned()
                        .ok_or("unsupported: tuple index")?;
                    set!(dst, v)
                }
                Sv::Abs if e.abs => set!(dst, Sv::Abs),
                other => return Err(format!("unsupported: tuple access on {}", kind(&other))),
            },
            IrInstr::MakeRecord {
                dst, name, items, ..
            } => {
                let v = items.iter().map(|r| get(frame, *r)).collect::<Step<_>>()?;
                set!(dst, Sv::Rec { name, fields: v })
            }
            IrInstr::RecordGet {
                dst, src, index, ..
            } => match get(frame, src)? {
                Sv::Rec { fields: items, .. } => {
                    let v = items
                        .get(usize::from(index))
                        .cloned()
                        .ok_or("unsupported: record index")?;
                    set!(dst, v)
                }
                // sym-abs: a field of an arbitrary (well-typed) value is arbitrary.
                Sv::Abs if e.abs => set!(dst, Sv::Abs),
                other => return Err(format!("unsupported: field access on {}", kind(&other))),
            },
            IrInstr::MakeAdt {
                dst,
                adt_name,
                variant_name,
                tag,
                items,
            } => {
                let fields = items.iter().map(|r| get(frame, *r)).collect::<Step<_>>()?;
                set!(
                    dst,
                    Sv::Adt {
                        name: adt_name,
                        variant: variant_name,
                        tag,
                        fields
                    }
                )
            }
            IrInstr::AdtTag { dst, src, adt_name } => match get(frame, src)? {
                Sv::Adt { tag, .. } => set!(dst, Sv::I(Cnf::constant(u64::from(tag), 32), true)),
                // sym-abs: any tag (impossible ones only weaken the result).
                Sv::Abs if e.abs => {
                    // Any declared variant of `adt_name` (a well-typed value).
                    let n = match adt_name.as_str() {
                        "Option" | "Result" => Some(2),
                        other => e.decls.adts.get(other).map(Vec::len),
                    };
                    let t = e.cnf.fresh_bv(32);
                    if let Some(n) = n {
                        let lt = e.cnf.ult(&t, &Cnf::constant(n as u64, 32));
                        path.pc.push(lt);
                    }
                    set!(dst, Sv::I(t, true))
                }
                other => return Err(format!("unsupported: tag of {}", kind(&other))),
            },
            IrInstr::AdtGet {
                dst, src, index, ..
            } => match get(frame, src)? {
                Sv::Adt { fields, .. } => {
                    let v = fields
                        .get(usize::from(index))
                        .cloned()
                        .ok_or("unsupported: payload index")?;
                    set!(dst, v)
                }
                Sv::Abs if e.abs => set!(dst, Sv::Abs),
                other => return Err(format!("unsupported: payload of {}", kind(&other))),
            },
            IrInstr::Jmp { label } => {
                let target = e.code[func.as_str()].labels.get(label.as_str()).copied();
                path.frames[fi].ip =
                    target.ok_or_else(|| format!("unsupported: unknown label {label}"))?;
            }
            IrInstr::JmpIf { cond, label } => {
                let c = as_b(&mut e.cnf, get(frame, cond)?)?;
                let target = e.code[func.as_str()]
                    .labels
                    .get(label.as_str())
                    .copied()
                    .ok_or_else(|| format!("unsupported: unknown label {label}"))?;
                if c == TRUE {
                    path.frames[fi].ip = target;
                } else if c != FALSE {
                    let mut forks = Vec::new();
                    for (lit, jump) in [(c, true), (not(c), false)] {
                        let mut assume = path.pc.clone();
                        assume.push(lit);
                        if e.ask(oracle, &assume)?.is_some() {
                            let mut p = path.clone();
                            p.pc.push(lit);
                            if jump {
                                p.frames[fi].ip = target;
                            }
                            forks.push(p);
                        }
                    }
                    return Ok(forks);
                }
            }
            IrInstr::Assert { cond, origin } => {
                let c = as_b(&mut e.cnf, get(frame, cond)?)?;
                let root = depth == 1 && func == e.entry;
                if frame.contract.is_some() || (root && matches!(origin, AssertOrigin::Requires(_)))
                {
                    path.pc.push(c);
                } else {
                    let site = (func.clone(), ordinal.expect("assert ordinal"));
                    *out.reached.entry(site.clone()).or_insert(0) += 1;
                    if c != TRUE {
                        let mut assume = path.pc.clone();
                        assume.push(not(c));
                        if let Some(model) = e.ask(oracle, &assume)? {
                            let w: Option<Vec<Value>> = if path.abstracted {
                                None
                            } else {
                                args.iter().map(|a| witness(&model, a)).collect()
                            };
                            if w.is_none() {
                                let cand: Option<Vec<Value>> = args
                                    .iter()
                                    .zip(&e.params)
                                    .map(|(a, t)| concretize(&model, a, t, &e.decls, 0))
                                    .collect();
                                if let Some(c) = cand {
                                    out.candidates.entry(site.clone()).or_insert(c);
                                }
                            }
                            let mut why: Vec<&'static str> = path
                                .causes
                                .iter()
                                .filter(|(l, _)| bit(&model, *l))
                                .map(|(_, w)| *w)
                                .collect();
                            why.dedup();
                            out.causes.entry(site.clone()).or_insert(why);
                            out.failing.entry(site).or_insert(w);
                        }
                    }
                    path.pc.push(c);
                }
                if c == FALSE {
                    return Ok(Vec::new());
                }
            }
            IrInstr::Call {
                dst,
                name,
                args: call_args,
            } => {
                if let Some((r, causes)) = e.real_call(&name, &call_args, frame)? {
                    // SEP-W5T / RO-07-4: f64/fx order, f64 abs and sqrt, exact.
                    // S12 / P2: across 2+ genuine unshadowed `sqrt` calls on a
                    // path, assert the IEEE-754 monotonicity implication
                    // `(0.0 <= x && x <= y) => (sqrt(x) <= sqrt(y))` only (no
                    // strictness, no converse, never for shadowed `sqrt`).
                    if name == "sqrt" {
                        if let Some(&arg0) = call_args.first() {
                            if let (Ok(Sv::F(arg_bits)), Sv::F(res_bits)) = (get(frame, arg0), &r) {
                                if !path.sqrts.is_empty() {
                                    let zero = Cnf::constant(0.0f64.to_bits(), 64);
                                    for (pa, pr) in &path.sqrts {
                                        let pa_ge_0 = crate::fp::lt(&mut e.cnf, &zero, pa, true);
                                        let pa_le_a =
                                            crate::fp::lt(&mut e.cnf, pa, &arg_bits, true);
                                        let pr_le_r = crate::fp::lt(&mut e.cnf, pr, res_bits, true);
                                        let prem1 = e.cnf.and(pa_ge_0, pa_le_a);
                                        let imp1 = e.cnf.or(not(prem1), pr_le_r);
                                        path.pc.push(imp1);
                                        let a_ge_0 =
                                            crate::fp::lt(&mut e.cnf, &zero, &arg_bits, true);
                                        let a_le_pa =
                                            crate::fp::lt(&mut e.cnf, &arg_bits, pa, true);
                                        let r_le_pr = crate::fp::lt(&mut e.cnf, res_bits, pr, true);
                                        let prem2 = e.cnf.and(a_ge_0, a_le_pa);
                                        let imp2 = e.cnf.or(not(prem2), r_le_pr);
                                        path.pc.push(imp2);
                                    }
                                }
                                if path.sqrts.len() < 8 {
                                    path.sqrts.push((arg_bits, res_bits.clone()));
                                }
                            }
                        }
                    }
                    for (l, why) in causes {
                        if l != FALSE {
                            path.causes.push((l, why));
                        }
                    }
                    if let Some(d) = dst {
                        set!(d, r);
                    }
                    continue;
                }
                if name.starts_with("$int_") {
                    // RO-07-4: wide integer families, bit-precise (exact mode too).
                    let vals = call_args
                        .iter()
                        .map(|r| get(frame, *r))
                        .collect::<Step<Vec<_>>>()?;
                    let mut alts = e.int_call(&name, &vals)?;
                    let Some(d) = dst else {
                        let (_, ok) = alts.remove(0);
                        path.pc.push(ok);
                        continue;
                    };
                    if alts.len() == 1 {
                        let (v, ok) = alts.remove(0);
                        path.pc.push(ok);
                        set!(d, v);
                        continue;
                    }
                    return Ok(alts
                        .into_iter()
                        .map(|(v, ok)| {
                            let mut p = path.clone();
                            p.pc.push(ok);
                            p.frames[fi].regs.insert(d, v);
                            p
                        })
                        .collect());
                }
                if e.abs && !e.code.contains_key(name.as_str()) {
                    // A builtin: pure on the modelled state (PRNG, clock and
                    // state are separate instructions); its result is an
                    // arbitrary value of its declared return type, and a trap
                    // would only end the path.
                    path.abstracted = true;
                    let Some(d) = dst else {
                        continue;
                    };
                    let alts = match sm_front::builtin_sig(&name) {
                        Some(sig) if sig.type_params.is_empty() => {
                            param_alternatives(&mut e.cnf, &sig.ret, &e.decls)
                        }
                        _ => vec![Sv::Abs],
                    };
                    return Ok(fork_with(&path, fi, d, alts));
                }
                if !e.code.contains_key(name.as_str()) {
                    return Err(format!("unsupported-op call {name}"));
                }
                if e.limits.induction && e.abs && name == e.entry && fi == 0 && e.self_ens.is_some()
                {
                    let sl = e.self_ens.expect("self_ens");
                    let Some(m) = e.induct_param else {
                        return Err("sym-ind: no well-founded measure parameter".into());
                    };
                    let Some(&call_reg) = call_args.get(m) else {
                        return Err("sym-ind: missing measure argument".into());
                    };
                    let call_val = get(frame, call_reg)?;
                    let Some(dec) = measure_decreases(&mut e.cnf, &args[m], &call_val) else {
                        return Err("sym-ind: unsupported measure shape".into());
                    };
                    let mut assume = path.pc.clone();
                    assume.push(not(dec));
                    if e.ask(oracle, &assume)?.is_some() {
                        return Err(
                            "sym-ind: recursive call does not strictly decrease measure".into()
                        );
                    }
                    if depth >= e.limits.max_depth {
                        return Err(format!(
                            "limit-depth: call depth {} exceeded",
                            e.limits.max_depth
                        ));
                    }
                    path.abstracted = true;
                    let regs = call_args
                        .iter()
                        .enumerate()
                        .map(|(i, r)| Ok((i as u16, get(frame, *r)?)))
                        .collect::<Step<_>>()?;
                    path.frames.push(Frame {
                        func: name,
                        ip: 0,
                        regs,
                        vars: BTreeMap::new(),
                        ret_dst: dst,
                        headers: Default::default(),
                        contract: Some(sl),
                    });
                    continue;
                }
                if e.abs && name == e.entry && path.frames.iter().any(|f| f.func == name) && {
                    // Only for the scope's own function and only without
                    // `requires`: a deeper frame then has no assumption the
                    // root frame lacks, so its sites are covered by the root's
                    // exploration over all arguments. Otherwise the call is
                    // inlined (and the depth limit gives unknown).
                    let root = &e.code[e.entry.as_str()].f;
                    !root.instrs.iter().any(|i| {
                        matches!(
                            i,
                            IrInstr::Assert {
                                origin: AssertOrigin::Requires(_),
                                ..
                            }
                        )
                    })
                } {
                    // Recursion rule (induction on call depth): the recursive
                    // frame's own obligations are those of this scope, explored
                    // for all arguments; its result is an arbitrary value of the
                    // declared return type.
                    path.abstracted = true;
                    let Some(d) = dst else {
                        continue;
                    };
                    let alts = match e.decls.rets.get(&name).cloned() {
                        Some(t) => param_alternatives(&mut e.cnf, &t, &e.decls),
                        None => vec![Sv::Abs],
                    };
                    return Ok(fork_with(&path, fi, d, alts));
                }
                if let Some(sl) = e.ens.get(name.as_str()).copied() {
                    // sym-ens: the call assumes the callee's proved contract.
                    if depth >= e.limits.max_depth {
                        return Err(format!(
                            "limit-depth: call depth {} exceeded",
                            e.limits.max_depth
                        ));
                    }
                    path.abstracted = true;
                    out.summarized.insert(name.clone());
                    let regs = call_args
                        .iter()
                        .enumerate()
                        .map(|(i, r)| Ok((i as u16, get(frame, *r)?)))
                        .collect::<Step<_>>()?;
                    path.frames.push(Frame {
                        func: name,
                        ip: 0,
                        regs,
                        vars: BTreeMap::new(),
                        ret_dst: dst,
                        headers: Default::default(),
                        contract: Some(sl),
                    });
                    continue;
                }
                if e.pure.contains(name.as_str()) {
                    // sym-sum: a pure helper's result is an arbitrary value of
                    // its declared return type; its own sites are its scope's.
                    path.abstracted = true;
                    out.summarized.insert(name.clone());
                    let Some(d) = dst else {
                        continue;
                    };
                    let alts = match e.decls.rets.get(&name).cloned() {
                        Some(t) => param_alternatives(&mut e.cnf, &t, &e.decls),
                        None => vec![Sv::Abs],
                    };
                    return Ok(fork_with(&path, fi, d, alts));
                }
                if depth >= e.limits.max_depth {
                    return Err(format!(
                        "limit-depth: call depth {} exceeded",
                        e.limits.max_depth
                    ));
                }
                let regs = call_args
                    .iter()
                    .enumerate()
                    .map(|(i, r)| Ok((i as u16, get(frame, *r)?)))
                    .collect::<Step<_>>()?;
                path.frames.push(Frame {
                    func: name,
                    ip: 0,
                    regs,
                    vars: BTreeMap::new(),
                    ret_dst: dst,
                    headers: Default::default(),
                    contract: None,
                });
            }
            IrInstr::Ret { src } => {
                let v = match src {
                    Some(r) => get(frame, r)?,
                    None => Sv::Unit,
                };
                let done = path.frames.pop().expect("frame");
                match path.frames.last_mut() {
                    None => return Ok(Vec::new()),
                    Some(caller) => {
                        if let Some(d) = done.ret_dst {
                            caller.regs.insert(d, v);
                        }
                    }
                }
            }
            IrInstr::SequenceLen { dst, src } if e.abs => {
                path.abstracted = true;
                let v = match get(frame, src)? {
                    Sv::Seq { len, .. } => len,
                    _ => e.cnf.fresh_bv(32),
                };
                set!(dst, Sv::I(v, true))
            }
            IrInstr::SequenceIsEmpty { dst, src } if e.abs => {
                path.abstracted = true;
                let b = match get(frame, src)? {
                    Sv::Seq { len, .. } => e.cnf.eq(&len, &Cnf::constant(0, 32)),
                    _ => e.cnf.fresh(),
                };
                set!(dst, Sv::B(b))
            }
            IrInstr::SequenceGet { dst, src, index } if e.abs => {
                path.abstracted = true;
                let (s, i) = (get(frame, src)?, get(frame, index)?);
                let (item, shape) = match s {
                    Sv::Seq { len, item, shape } => {
                        // The VM traps unless 0 <= index < len.
                        if let Sv::I(ib, _) = &i {
                            let neg = e.cnf.slt(ib, &Cnf::constant(0, 32));
                            let lt = e.cnf.slt(ib, &len);
                            let ok = e.cnf.and(not(neg), lt);
                            path.pc.push(ok);
                        }
                        (item, shape)
                    }
                    _ => (None, None),
                };
                let alts = match (item, shape) {
                    (Some(t), _) => param_alternatives(&mut e.cnf, &t, &e.decls),
                    (None, Some(s)) => vec![generalize(&mut e.cnf, &s)],
                    (None, None) => vec![Sv::Abs],
                };
                return Ok(fork_with(&path, fi, dst, alts));
            }
            IrInstr::SequencePush { dst, seq, val }
            | IrInstr::SequencePrepend { dst, seq, val }
                if e.abs =>
            {
                path.abstracted = true;
                let pushed = get(frame, val)?;
                let v = match get(frame, seq)? {
                    Sv::Seq { len, item, shape } => Sv::Seq {
                        len: e.cnf.add(&len, &Cnf::constant(1, 32), FALSE).0,
                        shape: if item.is_none() && shape.is_none() {
                            Some(Box::new(generalize(&mut e.cnf, &pushed)))
                        } else {
                            shape
                        },
                        item,
                    },
                    _ => Sv::Abs,
                };
                set!(dst, v)
            }
            IrInstr::MakeSequence { dst, items } if e.abs => {
                let shape = match items.first() {
                    Some(r) => Some(Box::new(generalize(&mut e.cnf, &get(frame, *r)?))),
                    None => None,
                };
                set!(
                    dst,
                    Sv::Seq {
                        len: Cnf::constant(items.len() as u64, 32),
                        item: None,
                        shape,
                    }
                )
            }
            IrInstr::SequenceContains { dst, .. } | IrInstr::MapContains { dst, .. } if e.abs => {
                path.abstracted = true;
                set!(dst, Sv::B(e.cnf.fresh()))
            }
            IrInstr::SequencePop { dst, .. }
            | IrInstr::LoadText { dst, .. }
            | IrInstr::ConcatText { dst, .. }
                if e.abs =>
            {
                path.abstracted = true;
                set!(dst, Sv::Abs)
            }
            IrInstr::MapEmpty { dst } if e.abs => set!(dst, Sv::Map { val: None }),
            IrInstr::MapSet { dst, map, .. } if e.abs => {
                path.abstracted = true;
                let v = match get(frame, map)? {
                    Sv::Map { val } => Sv::Map { val },
                    _ => Sv::Map { val: None },
                };
                set!(dst, v)
            }
            IrInstr::MapGet {
                dst,
                map,
                default_val,
                ..
            } if e.abs => {
                path.abstracted = true;
                // Either the default or some stored value of the value type.
                let mut alts = vec![get(frame, default_val)?];
                match get(frame, map)? {
                    Sv::Map { val: Some(t) } => {
                        alts.extend(param_alternatives(&mut e.cnf, &t, &e.decls))
                    }
                    _ => alts.push(Sv::Abs),
                }
                return Ok(fork_with(&path, fi, dst, alts));
            }
            IrInstr::LoadFx { dst, val } => {
                set!(dst, Sv::X(Cnf::constant(u64::from(val as u32), 32)))
            }
            IrInstr::AddFx { dst, lhs, rhs }
            | IrInstr::SubFx { dst, lhs, rhs }
            | IrInstr::MulFx { dst, lhs, rhs }
            | IrInstr::DivFx { dst, lhs, rhs } => {
                let (Sv::X(a), Sv::X(b)) = (get(frame, lhs)?, get(frame, rhs)?) else {
                    return Err("unsupported: fx operands".into());
                };
                let (r, ok, inexact) = e.fx_op(&instr, &a, &b);
                path.pc.push(ok);
                if inexact != FALSE {
                    path.causes
                        .push((inexact, "fx rounding (truncation toward zero)"));
                }
                set!(dst, Sv::X(r))
            }
            IrInstr::LoadF64 { dst, val } => {
                set!(dst, Sv::F(Cnf::constant(val.to_bits(), 64)))
            }
            IrInstr::AddF64 { dst, lhs, rhs }
            | IrInstr::SubF64 { dst, lhs, rhs }
            | IrInstr::MulF64 { dst, lhs, rhs }
            | IrInstr::DivF64 { dst, lhs, rhs } => {
                // SEP-W5T / RO-07-4: bit-precise binary64; the VM never traps.
                let (Sv::F(a), Sv::F(b)) = (get(frame, lhs)?, get(frame, rhs)?) else {
                    return Err("unsupported: f64 operands".into());
                };
                let c = &mut e.cnf;
                let (r, inexact) = match instr {
                    IrInstr::AddF64 { .. } => crate::fp::add(c, &a, &b, false),
                    IrInstr::SubF64 { .. } => crate::fp::add(c, &a, &b, true),
                    IrInstr::MulF64 { .. } => crate::fp::mul(c, &a, &b),
                    _ => crate::fp::div(c, &a, &b),
                };
                if inexact != FALSE {
                    path.causes.push((inexact, "f64 rounding"));
                }
                let (nan, inf) = crate::fp::exceptional(c, &r);
                for (l, why) in [(nan, "f64 NaN"), (inf, "f64 infinity")] {
                    if l != FALSE {
                        path.causes.push((l, why));
                    }
                }
                set!(dst, Sv::F(r))
            }
            IrInstr::MakeClosure { dst, .. } if e.abs => {
                // No closure identity: an arbitrary value.
                path.abstracted = true;
                set!(dst, Sv::Abs)
            }
            IrInstr::ClosureCall { dst, .. } if e.abs => {
                // An immutable-capture closure: its result is arbitrary and a
                // trap only ends the path (its own sites are not this scope's).
                path.abstracted = true;
                if let Some(d) = dst {
                    set!(d, Sv::Abs)
                }
            }
            other => return Err(format!("unsupported-op {}", op_name(&other))),
        }
        if path.pc.last() == Some(&FALSE) {
            return Ok(Vec::new());
        }
    }
}

/// RO-07-3: a deterministic, bounded grid of edge values for scalar
/// parameters (fixed order, at most 4096 points; reproducible), or `None`
/// when a parameter is not scalar or the grid would be larger. It only ever
/// supports refutations: each hit is replayed in the VM.
pub(crate) fn edge_grid(types: &[Type]) -> Option<Vec<Vec<Value>>> {
    let axes: Vec<Vec<Value>> = types
        .iter()
        .map(|t| match t {
            Type::Bool => Some(vec![Value::Bool(false), Value::Bool(true)]),
            Type::I32 => Some(
                [
                    0,
                    1,
                    -1,
                    2,
                    -2,
                    3,
                    -3,
                    7,
                    -7,
                    16,
                    -16,
                    1 << 16,
                    -(1 << 16),
                    i32::MAX,
                    i32::MIN,
                    i32::MAX - 1,
                    i32::MIN + 1,
                ]
                .map(Value::I32)
                .to_vec(),
            ),
            Type::U32 => Some(
                [0, 1, 2, 3, 7, 16, 1 << 16, 1 << 31, u32::MAX, u32::MAX - 1]
                    .map(Value::U32)
                    .to_vec(),
            ),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let mut points = vec![Vec::new()];
    for axis in axes {
        points = points
            .into_iter()
            .flat_map(|p: Vec<Value>| {
                axis.iter().map(move |v| {
                    let mut q = p.clone();
                    q.push(v.clone());
                    q
                })
            })
            .collect();
        if points.len() > 4096 {
            return None;
        }
    }
    Some(points)
}

/// RO-07-4: (width, signed) of a portable integer width code.
fn int_width(code: u64) -> Option<(usize, bool)> {
    Some(match code {
        1 => (8, true),
        2 => (16, true),
        3 => (32, true),
        4 => (64, true),
        5 => (8, false),
        6 => (16, false),
        7 => (32, false),
        8 => (64, false),
        _ => return None,
    })
}

fn int_code(w: usize, signed: bool) -> u8 {
    match (w, signed) {
        (8, true) => 1,
        (16, true) => 2,
        (32, true) => 3,
        (64, true) => 4,
        (8, false) => 5,
        (16, false) => 6,
        (32, false) => 7,
        _ => 8,
    }
}

fn int_kind_code(k: sm_front::types::IntKind) -> u8 {
    use sm_front::types::IntKind as K;
    match k {
        K::I8 => 1,
        K::I16 => 2,
        K::I64 => 4,
        K::U8 => 5,
        K::U16 => 6,
        K::U64 => 8,
    }
}

fn int_suffix(code: u8) -> &'static str {
    match code {
        1 => "i8",
        2 => "i16",
        4 => "i64",
        5 => "u8",
        6 => "u16",
        _ => "u64",
    }
}

/// The constant a literal vector denotes, if every bit is constant.
fn konst(bits: &[Lit]) -> Option<u64> {
    bits.iter()
        .enumerate()
        .try_fold(0u64, |acc, (i, l)| match *l {
            TRUE => Some(acc | (1 << i)),
            FALSE => Some(acc),
            _ => None,
        })
}

/// Sign- or zero-extension (or truncation) to `w` bits.
fn ext(bits: &[Lit], signed: bool, w: usize) -> Vec<Lit> {
    let fill = if signed { bits[bits.len() - 1] } else { FALSE };
    bits.iter()
        .copied()
        .chain(std::iter::repeat(fill))
        .take(w)
        .collect()
}

/// TRUE iff the (wider, exact) value `v` is representable in `w` bits of the
/// given signedness.
fn fits(cnf: &mut Cnf, v: &[Lit], w: usize, signed: bool) -> Lit {
    let mut ok = TRUE;
    for l in &v[w..] {
        let bad = if signed { cnf.xor(*l, v[w - 1]) } else { *l };
        ok = cnf.and(ok, not(bad));
    }
    ok
}

/// sym-abs: one continuation per alternative value of register `dst`.
fn fork_with(path: &Path, fi: usize, dst: u16, alts: Vec<Sv>) -> Vec<Path> {
    alts.into_iter()
        .map(|v| {
            let mut p = path.clone();
            p.frames[fi].regs.insert(dst, v);
            p
        })
        .collect()
}

/// sym-abs: an arbitrary value of the same shape. Enum values become `Abs`
/// (their variant may change across iterations), so inspecting one after a
/// loop is undecided rather than assumed.
fn generalize(cnf: &mut Cnf, v: &Sv) -> Sv {
    match v {
        Sv::B(_) => Sv::B(cnf.fresh()),
        Sv::I(b, s) => Sv::I(cnf.fresh_bv(b.len() as _), *s),
        Sv::X(_) => Sv::X(cnf.fresh_bv(32)),
        Sv::F(_) => Sv::F(cnf.fresh_bv(64)),
        Sv::Q(_) => Sv::Q([cnf.fresh(), cnf.fresh()]),
        Sv::Tup(xs) => Sv::Tup(xs.iter().map(|x| generalize(cnf, x)).collect()),
        Sv::Rec { name, fields } => Sv::Rec {
            name: name.clone(),
            fields: fields.iter().map(|x| generalize(cnf, x)).collect(),
        },
        Sv::Seq { item, shape, .. } => Sv::Seq {
            len: cnf.fresh_bv(32),
            item: item.clone(),
            shape: shape.clone(),
        },
        Sv::Adt { .. } => Sv::Abs,
        Sv::Map { .. } | Sv::Abs | Sv::Opaque(_) | Sv::Unit => v.clone(),
    }
}

/// sym-abs: the generalizations of `v` at a loop header: an enum value may
/// take any declared variant (payloads arbitrary values of their types); any
/// other value keeps its shape (`generalize`).
fn generalize_alts(cnf: &mut Cnf, d: &Decls, v: &Sv) -> Vec<Sv> {
    let Sv::Adt {
        name,
        variant,
        fields,
        ..
    } = v
    else {
        return vec![generalize(cnf, v)];
    };
    let shape = |cnf: &mut Cnf| fields.first().map_or(Sv::Abs, |f| generalize(cnf, f));
    match name.as_str() {
        "Option" => vec![
            adt_sv("Option", "None", 0, vec![]),
            adt_sv(
                "Option",
                "Some",
                1,
                vec![if variant == "Some" {
                    shape(cnf)
                } else {
                    Sv::Abs
                }],
            ),
        ],
        "Result" => vec![
            adt_sv(
                "Result",
                "Ok",
                0,
                vec![if variant == "Ok" { shape(cnf) } else { Sv::Abs }],
            ),
            adt_sv(
                "Result",
                "Err",
                1,
                vec![if variant == "Err" {
                    shape(cnf)
                } else {
                    Sv::Abs
                }],
            ),
        ],
        _ => match d.adts.get(name) {
            Some(variants) => variants
                .iter()
                .enumerate()
                .map(|(tag, (vn, payload))| {
                    let fs = payload.iter().map(|t| field(cnf, t, d, 1)).collect();
                    adt_sv(name, vn, tag as u16, fs)
                })
                .collect(),
            None => vec![Sv::Abs],
        },
    }
}

/// RO-07-1b: an integer term of a loop frame.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Term {
    /// A 32-bit integer variable.
    Var(String),
    /// The length of a sequence variable (signed 32-bit).
    Len(String),
    /// Raw bits, of the other side's width and family.
    Const(u64),
}

/// RO-07-1b & S12 P2: a candidate loop invariant (`lo <= hi`, or modular
/// 32-bit affine equality `lhs == coeff * rhs + offset (mod 2^32)`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Cand {
    Le(Term, Term),
    AffineEq {
        lhs: Term,
        coeff: i32,
        rhs: Term,
        offset: u32,
    },
}

/// The restart signal of a failed assumed candidate (never an abort reason).
const HOUDINI: &str = "sym-inv: restart";

/// Per header at most this many base order candidates (the first in term order).
const MAX_CANDIDATES: usize = 96;

/// Per header at most this many modular affine candidates (appended only under
/// `sym-inv-aff` / `sym-sum-inv-aff`).
const MAX_AFFINE_CANDIDATES: usize = 64;

/// S12 `sym-ind`: deterministically pick a single well-founded measure
/// parameter (`i32`, `u32`, or `Sequence`) from the function's IR.
fn pick_measure_param(f: &IrFunction, params: &[Type]) -> Option<usize> {
    let eligible: Vec<usize> = params
        .iter()
        .enumerate()
        .filter_map(|(i, t)| match t {
            Type::I32 | Type::U32 | Type::Sequence(_) => Some(i),
            _ => None,
        })
        .collect();
    if eligible.is_empty() {
        return None;
    }
    let mut param_names: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, ins) in f.instrs.iter().take(params.len()).enumerate() {
        if let IrInstr::StoreVar { name, src, .. } = ins {
            if usize::from(*src) == i && eligible.contains(&i) {
                param_names.insert(name.as_str(), i);
            }
        }
    }
    // Prefer an eligible parameter whose value feeds a decreasing op (Sub/Div/Pop).
    let mut loaded: BTreeMap<u16, usize> = BTreeMap::new();
    let mut decreased = std::collections::BTreeSet::new();
    for ins in &f.instrs {
        match ins {
            IrInstr::LoadVar { dst, name } => {
                if let Some(&idx) = param_names.get(name.as_str()) {
                    loaded.insert(*dst, idx);
                }
            }
            IrInstr::SubI32 { lhs, .. }
            | IrInstr::SubU32 { lhs, .. }
            | IrInstr::DivI32 { lhs, .. }
            | IrInstr::DivU32 { lhs, .. } => {
                if let Some(&idx) = loaded.get(lhs) {
                    decreased.insert(idx);
                }
            }
            IrInstr::SequencePop { src, .. } => {
                if let Some(&idx) = loaded.get(src) {
                    decreased.insert(idx);
                }
            }
            _ => {}
        }
    }
    decreased
        .into_iter()
        .next()
        .or_else(|| eligible.first().copied())
}

/// S12 `sym-ind`: literal asserting strict well-founded decrease
/// (`0 <= next < init` for signed `i32` / `Sequence` length, `next < init`
/// for `u32`).
fn measure_decreases(cnf: &mut Cnf, init: &Sv, next: &Sv) -> Option<Lit> {
    match (init, next) {
        (Sv::I(a, true), Sv::I(b, true)) if a.len() == 32 && b.len() == 32 => {
            let neg = cnf.slt(b, &Cnf::constant(0, 32));
            let lt = cnf.slt(b, a);
            Some(cnf.and(not(neg), lt))
        }
        (Sv::I(a, false), Sv::I(b, false)) if a.len() == 32 && b.len() == 32 => Some(cnf.ult(b, a)),
        (Sv::Seq { len: a, .. }, Sv::Seq { len: b, .. }) => {
            let neg = cnf.slt(b, &Cnf::constant(0, 32));
            let lt = cnf.slt(b, a);
            Some(cnf.and(not(neg), lt))
        }
        _ => None,
    }
}

/// S12 `sym-ind`: whether `f` is eligible for well-founded self-recursion
/// induction (pure, has a valid `ens_slice`, directly calls itself, and has an
/// eligible measure parameter).
pub(crate) fn can_induct(ir: &[IrFunction], name: &str, params: &[Type]) -> bool {
    let Some(f) = ir.iter().find(|f| f.name == name) else {
        return false;
    };
    let self_call = f
        .instrs
        .iter()
        .any(|i| matches!(i, IrInstr::Call { name: c, .. } if c == name));
    self_call && ens_slice(ir, f).is_some() && pick_measure_param(f, params).is_some()
}

fn term(frame: &Frame, t: &Term) -> Option<(Vec<Lit>, bool)> {
    match (
        t,
        frame.vars.get(match t {
            Term::Var(n) | Term::Len(n) => n.as_str(),
            Term::Const(_) => return None,
        })?,
    ) {
        (Term::Var(_), Sv::I(b, s)) if b.len() == 32 => Some((b.clone(), *s)),
        (Term::Len(_), Sv::Seq { len, .. }) => Some((len.clone(), true)),
        _ => None,
    }
}

/// The literal of `c` in `frame`; `None` when a term is not there (the
/// candidate then fails).
fn cand_lit(cnf: &mut Cnf, frame: &Frame, cand: &Cand) -> Option<Lit> {
    match cand {
        Cand::Le(lo, hi) => {
            let (a, b, signed) = match (term(frame, lo), term(frame, hi)) {
                (Some((a, s)), Some((b, t))) if s == t => (a, b, s),
                (Some((a, s)), None) => match hi {
                    Term::Const(k) => (a, Cnf::constant(*k, 32), s),
                    _ => return None,
                },
                (None, Some((b, s))) => match lo {
                    Term::Const(k) => (Cnf::constant(*k, 32), b, s),
                    _ => return None,
                },
                _ => return None,
            };
            let gt = if signed {
                cnf.slt(&b, &a)
            } else {
                cnf.ult(&b, &a)
            };
            Some(not(gt))
        }
        Cand::AffineEq {
            lhs,
            coeff,
            rhs,
            offset,
        } => {
            let (Some((a, sa)), Some((b, sb))) = (term(frame, lhs), term(frame, rhs)) else {
                return None;
            };
            if sa != sb {
                return None;
            }
            let prod = match *coeff {
                1 => b,
                2 => {
                    let mut s = vec![FALSE];
                    s.extend_from_slice(&b[..31]);
                    s
                }
                4 => {
                    let mut s = vec![FALSE, FALSE];
                    s.extend_from_slice(&b[..30]);
                    s
                }
                -1 => {
                    cnf.add(
                        &b.iter().map(|l| not(*l)).collect::<Vec<_>>(),
                        &Cnf::constant(1, 32),
                        FALSE,
                    )
                    .0
                }
                c => cnf.mul(&b, &Cnf::constant(u64::from(c as u32), 32), 32),
            };
            let target = if *offset == 0 {
                prod
            } else {
                cnf.add(&prod, &Cnf::constant(u64::from(*offset), 32), FALSE)
                    .0
            };
            Some(cnf.eq(&a, &target))
        }
    }
}

/// The candidates of a header, from the frame at its first arrival: every
/// order between a term the loop writes and another term of its family, and
/// between such a term and 0 or its constant entry value. When `affine` is
/// true (`sym-inv-aff`), also appends modular 32-bit affine equalities
/// `lhs == coeff * rhs + offset (mod 2^32)`.
fn loop_candidates(
    frame: &Frame,
    region: &LoopRegion,
    f: &IrFunction,
    header: usize,
    affine: bool,
) -> Vec<Cand> {
    let mut terms = Vec::new();
    for (n, v) in &frame.vars {
        let written = region.vars.contains(n);
        match v {
            Sv::I(b, s) if b.len() == 32 => {
                terms.push((Term::Var(n.clone()), *s, written, konst(b)))
            }
            Sv::Seq { .. } => terms.push((Term::Len(n.clone()), true, written, None)),
            _ => {}
        }
    }
    let mut out = std::collections::BTreeSet::new();
    for (a, s, written, k) in &terms {
        if !written {
            continue;
        }
        for c in [Some(0), *k].into_iter().flatten() {
            out.insert(Cand::Le(a.clone(), Term::Const(c)));
            out.insert(Cand::Le(Term::Const(c), a.clone()));
        }
        for (b, t, _, _) in &terms {
            if b != a && s == t {
                out.insert(Cand::Le(a.clone(), b.clone()));
                out.insert(Cand::Le(b.clone(), a.clone()));
            }
        }
    }
    let mut cands: Vec<Cand> = out.into_iter().take(MAX_CANDIDATES).collect();
    if !affine {
        return cands;
    }
    let mut coeffs: std::collections::BTreeSet<i32> = [-2, -1, 2, 3, 4].into_iter().collect();
    let end = region.end.min(f.instrs.len().saturating_sub(1));
    for ins in &f.instrs[header..=end] {
        match ins {
            IrInstr::LoadI32 { val, .. } if (2..=16).contains(&val.saturating_abs()) => {
                coeffs.insert(*val);
            }
            IrInstr::LoadU32 { val, .. } if (2..=16).contains(val) => {
                coeffs.insert(*val as i32);
            }
            _ => {}
        }
    }
    let mut aff = std::collections::BTreeSet::new();
    for (a, sa, wa, ka) in &terms {
        if !wa {
            continue;
        }
        let Some(a0) = *ka else {
            continue;
        };
        for (b, sb, wb, kb) in &terms {
            if a == b || sa != sb || !wb {
                continue;
            }
            let Some(b0) = *kb else {
                continue;
            };
            let diff = (a0 as u32).wrapping_sub(b0 as u32);
            if diff != 0 {
                aff.insert(Cand::AffineEq {
                    lhs: a.clone(),
                    coeff: 1,
                    rhs: b.clone(),
                    offset: diff,
                });
            }
            for &coeff in &coeffs {
                let offset = (a0 as u32).wrapping_sub((coeff as u32).wrapping_mul(b0 as u32));
                aff.insert(Cand::AffineEq {
                    lhs: a.clone(),
                    coeff,
                    rhs: b.clone(),
                    offset,
                });
            }
        }
    }
    cands.extend(aff.into_iter().take(MAX_AFFINE_CANDIDATES));
    cands
}

/// Checks the candidates of `key` in this arrival's state, one query each
/// (a solver that gives up counts as a failure). Failing candidates are
/// dropped; if they were already assumed, the exploration restarts.
fn check_invariants(
    e: &mut Engine<'_>,
    oracle: &mut dyn Oracle,
    path: &Path,
    fi: usize,
    key: &(String, usize),
) -> Step<()> {
    let cands = e.inv[key].clone();
    let mut keep = vec![true; cands.len()];
    let mut live = Vec::new();
    for (k, c) in cands.iter().enumerate() {
        match cand_lit(&mut e.cnf, &path.frames[fi], c) {
            None => keep[k] = false,
            Some(l) if l != TRUE => live.push((k, l)),
            Some(_) => {}
        }
    }
    // Every sequence of the VM has a length in [0, 2^31): a fact of each
    // concrete state, assumed only by these checks.
    let mut base = path.pc.clone();
    for v in path.frames[fi].vars.values() {
        if let Sv::Seq { len, .. } = v {
            let neg = e.cnf.slt(len, &Cnf::constant(0, 32));
            base.push(not(neg));
        }
    }
    for (k, l) in &live {
        let mut assume = base.clone();
        assume.push(not(*l));
        if e.ask_lenient(oracle, &assume)?.is_some() {
            keep[*k] = false;
        }
    }
    if keep.iter().all(|k| *k) {
        return Ok(());
    }
    let kept = cands
        .into_iter()
        .zip(keep)
        .filter_map(|(c, k)| k.then_some(c))
        .collect();
    e.inv.insert(key.clone(), kept);
    if e.assumed.contains(key) {
        return Err(HOUDINI.to_string());
    }
    Ok(())
}

/// The register an instruction defines, if any (every defining IR
/// instruction names it `dst`, printed first).
fn def_reg(i: &IrInstr) -> Option<u16> {
    let s = format!("{i:?}");
    let rest = s.split_once("dst: ")?.1;
    let rest = rest.strip_prefix("Some(").unwrap_or(rest);
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// sym-abs: the natural loops of `f`: a label targeted by a jump at or after
/// it is a header; its region ends at the last such jump.
fn loop_regions(f: &IrFunction, labels: &BTreeMap<&str, usize>) -> BTreeMap<usize, LoopRegion> {
    let mut ends: BTreeMap<usize, usize> = BTreeMap::new();
    for (j, instr) in f.instrs.iter().enumerate() {
        if let IrInstr::Jmp { label } | IrInstr::JmpIf { label, .. } = instr {
            if let Some(&h) = labels.get(label.as_str()) {
                if h <= j {
                    let end = ends.entry(h).or_insert(j);
                    *end = (*end).max(j);
                }
            }
        }
    }
    ends.into_iter()
        .map(|(h, end)| {
            let mut r = LoopRegion {
                end,
                ..LoopRegion::default()
            };
            for instr in &f.instrs[h..=end] {
                if let IrInstr::StoreVar { name, .. } = instr {
                    r.vars.insert(name.clone());
                }
                r.regs.extend(def_reg(instr));
            }
            (h, r)
        })
        .collect()
}

/// The parameter types of `name` in `program`.
pub(crate) fn param_types(program: &Program, name: &str) -> Option<Vec<Type>> {
    program
        .functions
        .iter()
        .find(|f| program.arena.symbol_name(f.name) == name)
        .map(|f| f.params.iter().map(|(_, t)| t.clone()).collect())
}

/// Renders a witness value; [`parse_witness`] is its inverse.
pub(crate) fn render(v: &Value) -> String {
    let list = |xs: &[Value]| xs.iter().map(render).collect::<Vec<_>>().join(", ");
    match v {
        Value::Bool(b) => b.to_string(),
        Value::I32(x) => x.to_string(),
        Value::U32(x) => format!("{x}u32"),
        Value::Int(w) => format!("{}{}", w.value(), int_suffix(w.code)),
        Value::Fx(x) => format!("{x}fx"),
        // Shortest round-trip text (NaN, inf, -0.0 included).
        Value::F64(x) => format!("{x:?}"),
        Value::Quad(q) => format!("{q:?}"),
        Value::Unit => "()".to_string(),
        Value::Tuple(items) => format!("({})", list(items)),
        Value::Record(r) => format!("{} {{{}}}", r.type_name, list(&r.slots)),
        // SEP-W5T: synthesized candidates carry text and sequences.
        Value::Text(t) => format!("{t:?}"),
        Value::Sequence(xs) => format!("[{}]", list(xs)),
        // RO-07-1c: synthesized maps, `{key: value, ...}` in key order.
        Value::Map(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, v)| format!("{}: {}", render(&map_key_value(k)), render(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Adt(a) if a.payload.is_empty() => a.variant_name.clone(),
        Value::Adt(a) => format!("{}({})", a.variant_name, list(&a.payload)),
        // S11: a program lambda with its captured values.
        Value::Closure(c) => format!("closure {}({})", c.function_name, list(&c.captures)),
        other => format!("{other:?}"),
    }
}

pub(crate) fn render_args(args: &[Value]) -> String {
    format!(
        "({})",
        args.iter().map(render).collect::<Vec<_>>().join(", ")
    )
}

/// Parses `render_args` output back into values of `types`.
pub(crate) fn parse_witness(text: &str, types: &[Type], decls: &Decls) -> Option<Vec<Value>> {
    let inner = text.strip_prefix('(')?.strip_suffix(')')?;
    let parts = split_top(inner);
    if parts.len() != types.len() {
        return None;
    }
    parts
        .iter()
        .zip(types)
        .map(|(p, t)| parse_value(p.trim(), t, decls))
        .collect()
}

fn split_top(s: &str) -> Vec<&str> {
    if s.trim().is_empty() {
        return Vec::new();
    }
    let (mut depth, mut start, mut out) = (0i32, 0usize, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_value(s: &str, ty: &Type, d: &Decls) -> Option<Value> {
    let many = |inner: &str, ts: &[Type]| -> Option<Vec<Value>> {
        let parts = split_top(inner);
        if parts.len() != ts.len() {
            return None;
        }
        parts
            .iter()
            .zip(ts)
            .map(|(p, t)| parse_value(p.trim(), t, d))
            .collect()
    };
    Some(match ty {
        Type::Bool => Value::Bool(s.parse().ok()?),
        Type::I32 => Value::I32(s.parse().ok()?),
        Type::U32 => Value::U32(s.strip_suffix("u32")?.parse().ok()?),
        Type::Int(k) => {
            let code = int_kind_code(*k);
            let v: i128 = s.strip_suffix(int_suffix(code))?.parse().ok()?;
            let (w, signed) = int_width(u64::from(code))?;
            let (lo, hi) = if signed {
                (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
            } else {
                (0, (1i128 << w) - 1)
            };
            if v < lo || v > hi {
                return None;
            }
            Value::Int(WideInt {
                code,
                bits: v as u64,
            })
        }
        Type::Fx => Value::Fx(s.strip_suffix("fx")?.parse().ok()?),
        Type::F64 => Value::F64(s.parse().ok()?),
        // Text without quotes or escapes (what a candidate renders).
        Type::Text => {
            let t = s.strip_prefix('"')?.strip_suffix('"')?;
            if t.contains(['"', '\\']) {
                return None;
            }
            Value::Text(t.to_string())
        }
        Type::Sequence(q) => {
            let inner = s.strip_prefix('[')?.strip_suffix(']')?;
            Value::Sequence(std::sync::Arc::new(
                split_top(inner)
                    .iter()
                    .map(|p| parse_value(p.trim(), &q.item, d))
                    .collect::<Option<_>>()?,
            ))
        }
        // S11: only a lambda of exactly this type, with captures of its types.
        Type::Closure(_) => {
            let (name, inner) = s.strip_prefix("closure ")?.split_once('(')?;
            let inner = inner.strip_suffix(')')?;
            let (_, l, caps) = d.lambdas.iter().find(|(t, l, _)| t == ty && l == name)?;
            Value::Closure(sm_vm::ClosureValue {
                function_name: l.clone(),
                captures: many(inner, caps)?,
            })
        }
        Type::Map(m) => {
            let inner = s.strip_prefix('{')?.strip_suffix('}')?;
            let mut map = SemMap::new();
            for p in split_top(inner) {
                let (k, v) = p.split_once(": ")?;
                let key = value_map_key(parse_value(k.trim(), &m.key, d)?)?;
                if map.contains_key(&key) {
                    return None;
                }
                map.insert(key, parse_value(v.trim(), &m.val, d)?);
            }
            Value::Map(map)
        }
        Type::Quad => Value::Quad(match s {
            "N" => QuadVal::N,
            "F" => QuadVal::F,
            "T" => QuadVal::T,
            "S" => QuadVal::S,
            _ => return None,
        }),
        Type::Unit if s == "()" => Value::Unit,
        Type::Tuple(ts) => Value::Tuple(many(s.strip_prefix('(')?.strip_suffix(')')?, ts)?),
        Type::Option(t) => {
            if s == "None" {
                adt("Option", "None", 0, vec![])
            } else {
                let p = s.strip_prefix("Some(")?.strip_suffix(')')?;
                adt("Option", "Some", 1, vec![parse_value(p.trim(), t, d)?])
            }
        }
        Type::Result(t, er) => {
            if let Some(p) = s.strip_prefix("Ok(").and_then(|x| x.strip_suffix(')')) {
                adt("Result", "Ok", 0, vec![parse_value(p.trim(), t, d)?])
            } else {
                let p = s.strip_prefix("Err(")?.strip_suffix(')')?;
                adt("Result", "Err", 1, vec![parse_value(p.trim(), er, d)?])
            }
        }
        Type::Record(_) | Type::Adt(_) => match named(d, ty)? {
            (name, Named::Record(fields)) => {
                let inner = s.strip_prefix(name.as_str())?.trim_start();
                let inner = inner.strip_prefix('{')?.strip_suffix('}')?;
                Value::Record(RecordCarrier {
                    type_name: name.clone(),
                    slots: many(inner, fields)?,
                })
            }
            (name, Named::Adt(variants)) => {
                let (head, inner) = match s.split_once('(') {
                    Some((h, rest)) => (h, Some(rest.strip_suffix(')')?)),
                    None => (s, None),
                };
                let tag = variants.iter().position(|(v, _)| v == head)?;
                let payload = match inner {
                    Some(i) => many(i, &variants[tag].1)?,
                    None if variants[tag].1.is_empty() => Vec::new(),
                    None => return None,
                };
                adt(&name, head, tag as u16, payload)
            }
        },
        _ => return None,
    })
}

/// SEP-W5T / RO-07-1: a concrete candidate for `v` of type `ty` from a
/// model: scalars and sequence lengths from the model (at most 64 elements),
/// anything the abstraction does not track filled with `default_value`.
/// `None`: no candidate (a map, a closure, an over-long sequence).
fn concretize(model: &[bool], v: &Sv, ty: &Type, d: &Decls, depth: usize) -> Option<Value> {
    if depth > 8 {
        return None;
    }
    let payload_types = |variant: &str, tag: u16| -> Option<Vec<Type>> {
        Some(match ty {
            Type::Option(t) => vec![(**t).clone()],
            Type::Result(t, e) if variant == "Ok" => vec![(**t).clone()],
            Type::Result(_, e) => vec![(**e).clone()],
            _ => match named(d, ty)? {
                (_, Named::Adt(vs)) => vs.get(usize::from(tag))?.1.clone(),
                _ => return None,
            },
        })
    };
    match (v, ty) {
        (Sv::Abs | Sv::Opaque(_), t) => default_value(t, d, depth),
        (Sv::Seq { len, .. }, Type::Sequence(s)) => {
            let n = len
                .iter()
                .enumerate()
                .fold(0u64, |acc, (i, l)| acc | (u64::from(bit(model, *l)) << i));
            if n > 64 {
                return None;
            }
            let item = default_value(&s.item, d, depth + 1)?;
            Some(Value::Sequence(std::sync::Arc::new(vec![item; n as usize])))
        }
        (Sv::Tup(xs), Type::Tuple(ts)) if xs.len() == ts.len() => Some(Value::Tuple(
            xs.iter()
                .zip(ts)
                .map(|(x, t)| concretize(model, x, t, d, depth + 1))
                .collect::<Option<_>>()?,
        )),
        (Sv::Rec { name, fields }, _) => {
            let (_, Named::Record(ts)) = named(d, ty)? else {
                return None;
            };
            Some(Value::Record(RecordCarrier {
                type_name: name.clone(),
                slots: fields
                    .iter()
                    .zip(ts)
                    .map(|(x, t)| concretize(model, x, t, d, depth + 1))
                    .collect::<Option<_>>()?,
            }))
        }
        (
            Sv::Adt {
                name,
                variant,
                tag,
                fields,
            },
            _,
        ) => {
            let ts = payload_types(variant, *tag)?;
            Some(adt(
                name,
                variant,
                *tag,
                fields
                    .iter()
                    .zip(&ts)
                    .map(|(x, t)| concretize(model, x, t, d, depth + 1))
                    .collect::<Option<_>>()?,
            ))
        }
        (Sv::Map { .. }, t) => default_value(t, d, depth),
        (other, _) => witness(model, other),
    }
}

/// The simplest value of `ty` (zero, false, N, empty text and sequence,
/// None, the first variant that has one), or `None` (maps, closures, depth or
/// materialized node budget exceeded).
fn default_value(ty: &Type, d: &Decls, depth: usize) -> Option<Value> {
    let mut budget = 1024usize;
    default_value_bounded(ty, d, depth, &mut budget)
}

fn default_value_bounded(ty: &Type, d: &Decls, depth: usize, budget: &mut usize) -> Option<Value> {
    if depth > 8 {
        return None;
    }
    *budget = budget.checked_sub(1)?;
    let many = |ts: &[Type], budget: &mut usize| {
        ts.iter()
            .map(|t| default_value_bounded(t, d, depth + 1, budget))
            .collect::<Option<Vec<_>>>()
    };
    Some(match ty {
        Type::Bool => Value::Bool(false),
        Type::I32 => Value::I32(0),
        Type::U32 => Value::U32(0),
        Type::Int(k) => Value::Int(WideInt {
            code: int_kind_code(*k),
            bits: 0,
        }),
        Type::Fx => Value::Fx(0),
        Type::F64 => Value::F64(0.0),
        Type::Quad => Value::Quad(QuadVal::N),
        Type::Unit => Value::Unit,
        Type::Text => Value::Text(String::new()),
        Type::Sequence(_) => Value::Sequence(std::sync::Arc::new(Vec::new())),
        // SEP-W5T / RO-07-1c: the empty map (a candidate needs no key).
        Type::Map(_) => Value::Map(SemMap::new()),
        // S11: the first program lambda of this type, default captures.
        Type::Closure(_) => {
            let (_, l, caps) = d.lambdas.iter().find(|(t, _, _)| t == ty)?;
            Value::Closure(sm_vm::ClosureValue {
                function_name: l.clone(),
                captures: many(caps, budget)?,
            })
        }
        Type::Option(_) => adt("Option", "None", 0, vec![]),
        Type::Result(t, _) => adt("Result", "Ok", 0, many(&[(**t).clone()], budget)?),
        Type::Tuple(ts) => Value::Tuple(many(ts, budget)?),
        Type::Record(_) | Type::Adt(_) => match named(d, ty)? {
            (name, Named::Record(ts)) => Value::Record(RecordCarrier {
                type_name: name,
                slots: many(ts, budget)?,
            }),
            (name, Named::Adt(vs)) => vs.iter().enumerate().find_map(|(tag, (v, ts))| {
                let mut branch_budget = *budget;
                let payload = many(ts, &mut branch_budget)?;
                *budget = branch_budget;
                Some(adt(&name, v, tag as u16, payload))
            })?,
        },
        _ => return None,
    })
}

/// RO-07-1c: the map keys a synthesized map uses (scalars and text).
fn value_map_key(v: Value) -> Option<MapKey> {
    Some(match v {
        Value::I32(x) => MapKey::I32(x),
        Value::U32(x) => MapKey::U32(x),
        Value::Bool(b) => MapKey::Bool(b),
        Value::Text(t) => MapKey::Text(t),
        _ => return None,
    })
}

fn map_key_value(k: &MapKey) -> Value {
    match k {
        MapKey::I32(x) => Value::I32(*x),
        MapKey::U32(x) => Value::U32(*x),
        MapKey::Bool(b) => Value::Bool(*b),
        MapKey::Text(t) => Value::Text(t.clone()),
        other => Value::Text(format!("{other:?}")),
    }
}

/// SEP-W5T / RO-07-1c: a few non-default values of `ty` for the bounded
/// counterexample search: boundary and small integers, short text, short
/// sequences of default or sample elements, `Some` of those, and maps with
/// one entry. Each is only a candidate: a refutation needs the VM to fail at
/// the site.
fn sample_values(ty: &Type, d: &Decls, depth: usize) -> Vec<Value> {
    if depth > 2 {
        return Vec::new();
    }
    let firsts = |t: &Type| -> Vec<Value> {
        default_value(t, d, depth + 1)
            .into_iter()
            .chain(sample_values(t, d, depth + 1).into_iter().take(2))
            .collect()
    };
    match ty {
        Type::Bool => vec![Value::Bool(true)],
        Type::I32 => [1, -1, 2, 7, 10, 64, 1000, i32::MAX, i32::MIN]
            .map(Value::I32)
            .to_vec(),
        Type::U32 => [1u32, 2, 10, 64, u32::MAX].map(Value::U32).to_vec(),
        Type::Text => vec![Value::Text("a".into()), Value::Text("ab".into())],
        Type::Sequence(s) => {
            let mut out = Vec::new();
            for n in [1usize, 2, 8] {
                for item in firsts(&s.item) {
                    out.push(Value::Sequence(std::sync::Arc::new(vec![item; n])));
                }
            }
            out
        }
        Type::Option(t) => firsts(t)
            .into_iter()
            .map(|v| adt("Option", "Some", 1, vec![v]))
            .collect(),
        // S11: every program lambda of this type, with default captures and
        // each capture in turn taking its samples.
        Type::Closure(_) => {
            let mut out = Vec::new();
            for (_, l, caps) in d.lambdas.iter().filter(|(t, _, _)| t == ty) {
                let Some(base) = caps
                    .iter()
                    .map(|t| default_value(t, d, depth + 1))
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                let close = |captures| {
                    Value::Closure(sm_vm::ClosureValue {
                        function_name: l.clone(),
                        captures,
                    })
                };
                out.push(close(base.clone()));
                for (i, t) in caps.iter().enumerate() {
                    for v in sample_values(t, d, depth + 1) {
                        let mut c = base.clone();
                        c[i] = v;
                        out.push(close(c));
                    }
                }
            }
            out
        }
        Type::Map(m) => {
            let mut out = Vec::new();
            for k in firsts(&m.key) {
                let Some(key) = value_map_key(k) else {
                    continue;
                };
                for v in firsts(&m.val) {
                    let mut map = SemMap::new();
                    map.insert(key.clone(), v);
                    out.push(Value::Map(map));
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// RO-07-1c: the default value of every parameter (the search base when
/// the model gives no candidate).
pub(crate) fn default_args(types: &[Type], d: &Decls) -> Option<Vec<Value>> {
    types.iter().map(|t| default_value(t, d, 0)).collect()
}

/// Bound expansion *before* materializing a nominal product. A depth limit
/// alone permits huge records. Follow the same depth cut as default_value.
fn bounded_product(t: &Type, d: &Decls, left: &mut usize, depth: usize) -> bool {
    if depth > 8 {
        return true;
    }
    let Some(n) = left.checked_sub(1) else {
        return false;
    };
    *left = n;
    let mut child = |t| bounded_product(t, d, left, depth + 1);
    match t {
        Type::Record(_) | Type::Adt(_) => match named(d, t) {
            Some((_, Named::Record(fields))) => fields.iter().all(child),
            Some((_, Named::Adt(variants))) => {
                variants.iter().flat_map(|(_, fields)| fields).all(child)
            }
            None => false,
        },
        Type::Tuple(ts) => ts.iter().all(child),
        Type::Option(t) => child(t),
        Type::Result(t, u) => child(t) && child(u),
        Type::Sequence(s) => child(&s.item),
        Type::Map(m) => child(&m.key) && child(&m.val),
        _ => true,
    }
}

/// Finite, typed input box for construct-v1, without program lambdas.
pub(crate) fn construction_inputs(t: &Type, d: &Decls) -> Vec<Value> {
    if !bounded_product(t, d, &mut 64, 0) {
        return Vec::new();
    }
    let mut values: Vec<_> = default_value(t, d, 0).into_iter().collect();
    values.extend(sample_values(t, d, 0));
    match t {
        Type::I32 => values.extend([3, 6].map(Value::I32)),
        Type::F64 => values.extend([1.0, -1.0, -0.0, 0.5].map(Value::F64)),
        Type::Fx => values.extend([1, -1].map(Value::Fx)),
        Type::Quad => values.extend([QuadVal::T, QuadVal::F, QuadVal::S].map(Value::Quad)),
        _ => {}
    }
    values
        .into_iter()
        .filter_map(|v| {
            let text = render(&v);
            let reparsed = parse_value(&text, t, d)?;
            (render(&reparsed) == text).then_some(reparsed)
        })
        .collect()
}

/// At most this many extra candidates per site.
const MAX_VARIANTS: usize = 96;

/// S12 / P2: deterministic integer literal neighbours (`c-1, c, c+1`) from `func`
/// and its direct local callees, used only to guide bounded VM-replayed
/// counterexample search (never for proofs).
fn function_literal_hints(ir: &[IrFunction], func: &str) -> (Vec<i32>, Vec<u32>) {
    let mut i32s = std::collections::BTreeSet::new();
    let mut u32s = std::collections::BTreeSet::new();
    let mut funcs = vec![func];
    if let Some(f) = ir.iter().find(|f| f.name == func) {
        for ins in &f.instrs {
            if let IrInstr::Call { name, .. } = ins {
                if name != func && !funcs.contains(&name.as_str()) {
                    funcs.push(name.as_str());
                }
            }
        }
    }
    for fname in funcs.into_iter().take(8) {
        let Some(f) = ir.iter().find(|f| f.name == fname) else {
            continue;
        };
        for ins in &f.instrs {
            match ins {
                IrInstr::LoadI32 { val, .. } if i32s.len() < 36 => {
                    for v in [val.saturating_sub(1), *val, val.saturating_add(1)] {
                        i32s.insert(v);
                    }
                }
                IrInstr::LoadU32 { val, .. } if u32s.len() < 36 => {
                    for v in [val.saturating_sub(1), *val, val.saturating_add(1)] {
                        u32s.insert(v);
                    }
                }
                _ => {}
            }
        }
    }
    (i32s.into_iter().collect(), u32s.into_iter().collect())
}

#[cfg(test)]
fn candidate_variants(base: &[Value], types: &[Type], d: &Decls) -> Vec<Vec<Value>> {
    candidate_variants_with_hints(base, types, d, &[], "")
}

/// SEP-W5T / RO-07-1c & S12 P2: candidates beyond the one synthesized from the
/// model: function-literal ±1 neighbours, standard sample values per parameter,
/// lock-step combinations, and bounded 2-parameter mixed pairs.
pub(crate) fn candidate_variants_with_hints(
    base: &[Value],
    types: &[Type],
    d: &Decls,
    ir: &[IrFunction],
    func: &str,
) -> Vec<Vec<Value>> {
    let (i32_hints, u32_hints) = function_literal_hints(ir, func);
    let samples: Vec<Vec<Value>> = types
        .iter()
        .map(|t| {
            let mut vs = sample_values(t, d, 0);
            match t {
                Type::I32 => vs.extend(i32_hints.iter().copied().map(Value::I32)),
                Type::U32 => vs.extend(u32_hints.iter().copied().map(Value::U32)),
                _ => {}
            }
            vs
        })
        .collect();
    let mut out: Vec<Vec<Value>> = Vec::new();
    let mut seen = std::collections::BTreeSet::from([render_args(base)]);
    let mut push = |c: Vec<Value>, out: &mut Vec<Vec<Value>>| {
        if out.len() < MAX_VARIANTS && seen.insert(render_args(&c)) {
            out.push(c);
        }
    };
    for (i, vs) in samples.iter().enumerate() {
        for v in vs {
            if out.len() >= MAX_VARIANTS {
                break;
            }
            let mut c = base.to_vec();
            c[i] = v.clone();
            push(c, &mut out);
        }
        if out.len() >= MAX_VARIANTS {
            break;
        }
    }
    for j in 0..4 {
        if out.len() >= MAX_VARIANTS {
            break;
        }
        let c = base
            .iter()
            .zip(&samples)
            .map(|(b, vs)| vs.get(j).cloned().unwrap_or_else(|| b.clone()))
            .collect();
        push(c, &mut out);
    }
    // Bounded 2-parameter mixed pairs across distinct parameter positions.
    'pairs: for i in 0..samples.len() {
        for j in (i + 1)..samples.len() {
            for va in samples[i].iter().take(3) {
                for vb in samples[j].iter().take(3) {
                    if out.len() >= MAX_VARIANTS {
                        break 'pairs;
                    }
                    let mut c = base.to_vec();
                    c[i] = va.clone();
                    c[j] = vb.clone();
                    push(c, &mut out);
                }
            }
        }
    }
    out.truncate(MAX_VARIANTS);
    out
}

fn adt(name: &str, variant: &str, tag: u16, payload: Vec<Value>) -> Value {
    Value::Adt(AdtCarrier {
        type_name: name.to_string(),
        variant_name: variant.to_string(),
        tag,
        payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sm_ir::{compile_program_to_semcode_and_ir, CompileProfile, OptLevel};
    use sm_runtime_core::{ExecutionConfig, ExecutionContext};
    use sm_verify::verify_semcode_token_with_quotas;
    use sm_vm::{run_verified_function_semcode_observing_asserts, semcode_assert_sites};

    const SRC: &str = r#"
record Pt { x: i32, y: i32 }

enum Shape {
    Dot,
    Seg(i32, i32),
}

fn manhattan(p: Pt) -> i32
    requires(p.x >= 0 && p.y >= 0)
    ensures(result >= 0)
{
    return p.x + p.y;
}

fn width(s: Shape) -> i32
    ensures(result >= 0)
{
    match s {
        Shape::Dot => { return 0; }
        Shape::Seg(a, b) => { if a < b { return b - a; } return a - b; }
    }
}

fn clamp(x: i32, lo: i32, hi: i32) -> i32
    requires(lo <= hi)
    ensures(result >= lo && result <= hi)
{
    if x < lo { return lo; }
    if x > hi { return hi; }
    return x;
}

fn pick(o: Option(i32)) -> i32
    ensures(result >= 0)
{
    match o {
        Option::Some(v) => { if v < 0 { return 0 - v; } return v; }
        Option::None => { return 0; }
    }
}

fn guarded(a: i32, b: i32) -> i32 {
    let q: i32 = a / b;
    assert(b != 0);
    return q;
}

fn uadd(a: u32, b: u32) -> u32
    ensures(result >= a)
{
    return a + b;
}

fn absdiff(a: i32, b: i32) -> i32
    ensures(result >= 0)
{
    if a < b { return b - a; }
    return a - b;
}

fn res(r: Result(i32, i32)) -> i32
    ensures(result != 7)
{
    match r {
        Result::Ok(v) => { return v; }
        Result::Err(e) => { return 0; }
    }
}

fn helper(k: i32) -> i32
    requires(k > 0)
{
    return k;
}

fn caller(k: i32) -> i32 {
    if k > -5 { return helper(k); }
    return 0;
}

fn quad_rank(a: quad) -> i32
    ensures(result > 0)
{
    if a == T { return 1; }
    if a == S { return 2; }
    return 3;
}

fn main() { return; }
"#;

    const NAMES: [&str; 10] = [
        "clamp",
        "pick",
        "guarded",
        "uadd",
        "absdiff",
        "res",
        "caller",
        "quad_rank",
        "manhattan",
        "width",
    ];

    fn adt_of(name: &str, variant: &str, tag: u16, payload: Vec<Value>) -> Value {
        adt(name, variant, tag, payload)
    }

    fn grid(ty: &Type, d: &Decls) -> Vec<Value> {
        match ty {
            Type::Bool => vec![Value::Bool(false), Value::Bool(true)],
            Type::I32 => [
                i32::MIN,
                i32::MIN + 1,
                -7,
                -1,
                0,
                1,
                2,
                7,
                i32::MAX - 1,
                i32::MAX,
            ]
            .into_iter()
            .map(Value::I32)
            .collect(),
            Type::U32 => [0, 1, 2, 0x8000_0000, u32::MAX - 1, u32::MAX]
                .into_iter()
                .map(Value::U32)
                .collect(),
            Type::Quad => [QuadVal::N, QuadVal::F, QuadVal::T, QuadVal::S]
                .into_iter()
                .map(Value::Quad)
                .collect(),
            Type::Option(t) => std::iter::once(adt_of("Option", "None", 0, vec![]))
                .chain(
                    grid(t, d)
                        .into_iter()
                        .map(|v| adt_of("Option", "Some", 1, vec![v])),
                )
                .collect(),
            Type::Result(t, e) => grid(t, d)
                .into_iter()
                .map(|v| adt_of("Result", "Ok", 0, vec![v]))
                .chain(
                    grid(e, d)
                        .into_iter()
                        .map(|v| adt_of("Result", "Err", 1, vec![v])),
                )
                .collect(),
            Type::Record(_) | Type::Adt(_) => match named(d, ty).expect("declared") {
                (n, Named::Record(fs)) => product(fs, d)
                    .into_iter()
                    .map(|slots| {
                        Value::Record(RecordCarrier {
                            type_name: n.clone(),
                            slots,
                        })
                    })
                    .collect(),
                (n, Named::Adt(vs)) => vs
                    .iter()
                    .enumerate()
                    .flat_map(|(tag, (v, ps))| {
                        product(ps, d)
                            .into_iter()
                            .map(|pl| adt_of(&n, v, tag as u16, pl))
                            .collect::<Vec<_>>()
                    })
                    .collect(),
            },
            other => panic!("no grid for {other:?}"),
        }
    }

    fn product(types: &[Type], d: &Decls) -> Vec<Vec<Value>> {
        types.iter().fold(vec![Vec::new()], |acc, t| {
            let g = grid(t, d);
            acc.into_iter()
                .flat_map(|p| {
                    g.iter().map(move |v| {
                        let mut q = p.clone();
                        q.push(v.clone());
                        q
                    })
                })
                .collect()
        })
    }

    fn is_requires(ir: &[IrFunction], f: &str, ordinal: usize) -> bool {
        ir.iter()
            .find(|g| g.name == f)
            .and_then(|g| {
                g.instrs
                    .iter()
                    .filter_map(|i| match i {
                        IrInstr::Assert { origin, .. } => Some(*origin),
                        _ => None,
                    })
                    .nth(ordinal)
            })
            .is_some_and(|o| matches!(o, AssertOrigin::Requires(_)))
    }

    /// S11 `sym-ens`: which helpers a call may replace by their contract. A
    /// reassigned parameter (the clause reads the final value) and a helper
    /// without `ensures` are never replaced; a replaced call assumes exactly
    /// requires and ensures, nothing more.
    #[test]
    fn contract_reuse_follows_the_frame_and_region_rules() {
        let src = r#"
fn sq(x: i32) -> i32
    requires(x >= 0 && x <= 1000)
    ensures(result >= x)
{
    if x < 2 { return x; }
    return x * x;
}
fn shift(x: i32) -> i32
    ensures(result == x)
{
    x = x + 1;
    return x;
}
fn plain(x: i32) -> i32 { return x; }
fn use_shift(a: i32) -> i32 {
    let r: i32 = shift(a);
    assert(r == a);
    return r;
}
fn use_sq(a: i32) -> i32 {
    let r: i32 = sq(a);
    assert(r >= a);
    return r;
}
fn use_sq_more(a: i32) -> i32 {
    let r: i32 = sq(a);
    assert(r >= a + 1);
    return r;
}
fn main() { return; }
"#;
        let program = sm_front::parse_program(src).expect("parse");
        let (_, ir) =
            compile_program_to_semcode_and_ir(src, CompileProfile::RustLike, OptLevel::O0)
                .expect("compile");
        let slice = |n: &str| ens_slice(&ir, ir.iter().find(|f| f.name == n).expect("fn"));
        assert!(slice("sq").is_some(), "requires + ensures helper");
        assert!(slice("shift").is_none(), "reassigned parameter");
        assert!(slice("plain").is_none(), "no ensures");
        let reuse: std::collections::BTreeSet<String> = ["sq", "shift", "plain"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let limits = SymLimits {
            summaries: true,
            ..SymLimits::default()
        };
        let run = |name: &str| {
            let types = param_types(&program, name).expect("types");
            let mut o = ProverOracle {
                log: String::new(),
                max_conflicts: limits.max_conflicts,
            };
            let x = explore_reusing(
                &ir,
                name,
                &types,
                &decls(&program),
                &mut o,
                limits,
                true,
                &reuse,
            );
            assert!(x.aborted.is_none(), "{name}: {:?}", x.aborted);
            x
        };
        // shift is inlined, so r == a + 1 and the assert fails.
        assert!(run("use_shift")
            .failing
            .contains_key(&("use_shift".to_string(), 0)));
        // requires and ensures of sq give r >= a ...
        assert!(run("use_sq").failing.is_empty());
        // ... and nothing more.
        assert!(run("use_sq_more")
            .failing
            .contains_key(&("use_sq_more".to_string(), 0)));
    }

    /// Soundness differential: an admissible grid point that fails a site in
    /// the VM must make `explore` report that site as failing (never proved);
    /// every symbolic counterexample must fail at its site in the VM; and the
    /// prover's log must re-check through the independent RUP checker.
    #[test]
    fn symbolic_verdicts_agree_with_the_vm_on_edge_grids() {
        let program = sm_front::parse_program(SRC).expect("parse");
        let (bytes, ir) =
            compile_program_to_semcode_and_ir(SRC, CompileProfile::RustLike, OptLevel::O0)
                .expect("compile");
        let sites = semcode_assert_sites(&bytes).expect("sites");
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas).expect("token");
        let ordinal_of = |f: &str, pc: usize| {
            sites
                .iter()
                .filter(|s| s.0 == f)
                .position(|s| s.1 == pc)
                .expect("site")
        };
        let mut refuted = BTreeMap::new();
        for name in NAMES {
            let types = param_types(&program, name).expect("types");
            let mut prover = ProverOracle {
                log: String::new(),
                max_conflicts: SymLimits::default().max_conflicts,
            };
            let x = explore(
                &ir,
                name,
                &types,
                &decls(&program),
                &mut prover,
                SymLimits::default(),
                false,
            );
            assert!(x.aborted.is_none(), "{name}: {:?}", x.aborted);
            let mut checker = CheckerOracle {
                lines: prover.log.lines(),
            };
            let y = explore(
                &ir,
                name,
                &types,
                &decls(&program),
                &mut checker,
                SymLimits::default(),
                false,
            );
            assert!(y.aborted.is_none(), "{name}: checker {:?}", y.aborted);
            assert!(
                y.failing.keys().eq(x.failing.keys()),
                "{name}: checker disagrees"
            );
            let entry = token.require_entry(name).expect("entry");
            for args in product(&types, &decls(&program)) {
                let (_, seen) =
                    run_verified_function_semcode_observing_asserts(&entry, args.clone(), config);
                if let Some((f, pc)) = seen.failed {
                    let k = ordinal_of(&f, pc);
                    if f == name && is_requires(&ir, &f, k) {
                        continue;
                    }
                    assert!(
                        x.failing.contains_key(&(f.clone(), k)),
                        "{name}{args:?} fails {f}#{k} in the VM but sym-sat would prove it"
                    );
                }
            }
            for (site, w) in &x.failing {
                let args = w.clone().expect("constructible witness");
                let (_, seen) =
                    run_verified_function_semcode_observing_asserts(&entry, args.clone(), config);
                let (f, pc) = seen.failed.expect("witness fails");
                assert_eq!(
                    (f.clone(), ordinal_of(&f, pc)),
                    site.clone(),
                    "{name}{args:?}"
                );
            }
            refuted.insert(name, x.failing.len());
        }
        // The expected verdicts, so a vacuous engine cannot pass.
        assert_eq!(refuted["clamp"], 0);
        assert_eq!(
            refuted["guarded"], 0,
            "a trap ends the path before the assert"
        );
        assert_eq!(refuted["uadd"], 0, "u32 overflow traps");
        assert_eq!(refuted["quad_rank"], 0);
        assert_eq!(refuted["pick"], 1, "0 - i32::MIN wraps");
        assert_eq!(refuted["absdiff"], 2, "both subtractions wrap");
        assert_eq!(refuted["res"], 1);
        assert_eq!(refuted["caller"], 1, "helper's requires for -4..=0");
        assert_eq!(refuted["manhattan"], 1, "record fields: i32::MAX + 1 wraps");
        assert_eq!(
            refuted["width"], 2,
            "user enum payload: both subtractions wrap"
        );
    }

    #[test]
    fn witnesses_round_trip_through_text() {
        let ty = [
            Type::Option(Box::new(Type::I32)),
            Type::Result(Box::new(Type::U32), Box::new(Type::Bool)),
            Type::Quad,
        ];
        for args in product(&ty, &Decls::default()) {
            let text = render_args(&args);
            assert_eq!(
                parse_witness(&text, &ty, &Decls::default()),
                Some(args),
                "{text}"
            );
        }
        // User records and enums, resolved through the program's declarations.
        let program = sm_front::parse_program(SRC).expect("parse");
        let d = decls(&program);
        for f in ["manhattan", "width"] {
            let ty = param_types(&program, f).expect("types");
            for args in product(&ty, &d) {
                let text = render_args(&args);
                assert_eq!(parse_witness(&text, &ty, &d), Some(args), "{text}");
            }
        }
    }

    #[test]
    fn bounded_search_candidates_round_trip_through_text() {
        // RO-07-1c: every candidate of the bounded search (non-default
        // elements, maps with an entry) must survive the certificate text.
        let src = "fn probe(a: Sequence(i32), m: Map(i32, text), o: Option(Sequence(i32)), t: text, u: u32) -> i32 { return 0; }\nfn main() { return; }\n";
        let program = sm_front::parse_program(src).expect("parse");
        let d = Decls {
            abs: true,
            ..decls(&program)
        };
        let ty = param_types(&program, "probe").expect("types");
        let base = default_args(&ty, &d).expect("defaults");
        let all = candidate_variants(&base, &ty, &d);
        assert!(all.len() > 8 && all.len() <= MAX_VARIANTS, "{}", all.len());
        assert!(all
            .iter()
            .any(|c| matches!(&c[1], Value::Map(m) if m.len() == 1)));
        for args in std::iter::once(base).chain(all) {
            let text = render_args(&args);
            assert_eq!(parse_witness(&text, &ty, &d), Some(args), "{text}");
        }
        // A map key may not repeat.
        assert_eq!(
            parse_witness("([], {0: \"\", 0: \"a\"}, None, \"\", 0u32)", &ty, &d),
            None
        );
    }

    #[test]
    fn a_tampered_proof_log_is_rejected() {
        let program = sm_front::parse_program(SRC).expect("parse");
        let (_, ir) =
            compile_program_to_semcode_and_ir(SRC, CompileProfile::RustLike, OptLevel::O0)
                .expect("compile");
        let types = param_types(&program, "clamp").expect("types");
        let mut prover = ProverOracle {
            log: String::new(),
            max_conflicts: SymLimits::default().max_conflicts,
        };
        let _ = explore(
            &ir,
            "clamp",
            &types,
            &decls(&program),
            &mut prover,
            SymLimits::default(),
            false,
        );
        // Claim every query UNSAT with an empty proof: the checker must refuse.
        let forged: String = prover
            .log
            .lines()
            .filter(|l| *l == "sat" || l.starts_with("unsat"))
            .map(|_| "unsat 0\n")
            .collect();
        let mut checker = CheckerOracle {
            lines: forged.lines(),
        };
        let y = explore(
            &ir,
            "clamp",
            &types,
            &decls(&program),
            &mut checker,
            SymLimits::default(),
            false,
        );
        assert!(y.aborted.is_some(), "forged proofs accepted");
    }

    /// RO-07-4: every wide-integer and fx operation, encoded with constant
    /// operands, agrees with the VM on an edge grid. Where the VM returns a
    /// value, the encoding is satisfiable and determines exactly that value
    /// (checked unique); where the VM traps, the encoding is unsatisfiable.
    #[test]
    fn wide_and_fx_encodings_agree_with_the_vm() {
        let fams: [(&str, u8, usize, bool); 6] = [
            ("i8", 1, 8, true),
            ("i16", 2, 16, true),
            ("i64", 4, 64, true),
            ("u8", 5, 8, false),
            ("u16", 6, 16, false),
            ("u64", 8, 64, false),
        ];
        let bin = [
            ("add", "+", "$int_add"),
            ("sub", "-", "$int_sub"),
            ("mul", "*", "$int_mul"),
            ("div", "/", "$int_div"),
            ("rem", "%", "$int_mod"),
            ("band", "&", "$int_and"),
            ("bor", "|", "$int_or"),
            ("bxor", "^", "$int_xor"),
            ("shl", "<<", "$int_shl"),
            ("shr", ">>", "$int_shr"),
        ];
        let mut src = String::new();
        for (t, ..) in fams {
            for (n, op, _) in bin {
                src += &format!("fn {n}_{t}(a: {t}, b: {t}) -> {t} {{ return a {op} b; }}\n");
            }
            src += &format!("fn lt_{t}(a: {t}, b: {t}) -> bool {{ return a < b; }}\n");
            src += &format!("fn le_{t}(a: {t}, b: {t}) -> bool {{ return a <= b; }}\n");
            src += &format!("fn not_{t}(a: {t}) -> {t} {{ return ~a; }}\n");
            for (u, ..) in fams {
                src += &format!("fn as_{t}_{u}(a: {t}) -> {u} {{ return a as {u}; }}\n");
                src += &format!("fn try_{t}_{u}(a: {t}) -> Option({u}) {{ return a as? {u}; }}\n");
            }
            src += &format!("fn as_{t}_i32(a: {t}) -> i32 {{ return a as i32; }}\n");
        }
        for (t, _, _, signed) in fams {
            if signed {
                src += &format!("fn neg_{t}(a: {t}) -> {t} {{ return -a; }}\n");
            }
        }
        for (n, op) in [("add", "+"), ("sub", "-"), ("mul", "*"), ("div", "/")] {
            src += &format!("fn fx{n}(a: fx, b: fx) -> fx {{ return a {op} b; }}\n");
        }
        src += "fn main() { return; }\n";
        let (bytes, _) =
            compile_program_to_semcode_and_ir(&src, CompileProfile::RustLike, OptLevel::O0)
                .expect("compile");
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas).expect("token");
        let entries = std::cell::RefCell::new(BTreeMap::new());
        let vm = |f: &str, args: Vec<Value>| {
            let mut cache = entries.borrow_mut();
            let entry = cache
                .entry(f.to_string())
                .or_insert_with(|| token.require_entry(f).expect("entry"));
            run_verified_function_semcode_observing_asserts(entry, args, config).0
        };
        let program = sm_front::parse_program("fn main() { return; }").expect("parse");
        let engine = || Engine {
            code: BTreeMap::new(),
            cnf: Cnf::new(),
            tables: BTreeMap::new(),
            entry: String::new(),
            limits: SymLimits::default(),
            queries: 0,
            abs: false,
            decls: decls(&program),
            cur: (String::new(), 0),
            divs: BTreeMap::new(),
            params: Vec::new(),
            pure: Default::default(),
            ring: Default::default(),
            inv: Default::default(),
            assumed: Default::default(),
            ens: Default::default(),
            self_ens: None,
            induct_param: None,
        };
        // The value the encoding determines under `ok`, or None if `ok` is
        // unsatisfiable; panics if more than one value is possible.
        let solve = |cnf: &Cnf, ok: Lit, bits: &[Lit]| -> Option<u64> {
            // Constant operands fold every gate: no search is needed.
            if ok == FALSE {
                return None;
            }
            if let (TRUE, Some(v)) = (ok, konst(bits)) {
                return Some(v);
            }
            let mut cl = cnf.clauses.clone();
            cl.push(vec![ok]);
            let m = match sat::solve(cnf.vars, &cl, 5_000_000) {
                Answer::Sat(m) => m,
                Answer::Unsat(_) => return None,
                Answer::Unknown => panic!("solver budget"),
            };
            let v = bits
                .iter()
                .enumerate()
                .fold(0u64, |acc, (i, l)| acc | (u64::from(bit(&m, *l)) << i));
            cl.push(
                bits.iter()
                    .enumerate()
                    .map(|(i, l)| if v >> i & 1 == 1 { not(*l) } else { *l })
                    .collect(),
            );
            assert!(
                matches!(sat::solve(cnf.vars, &cl, 5_000_000), Answer::Unsat(_)),
                "encoding admits two values"
            );
            Some(v)
        };
        let mask = |w: usize| if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
        let wide = |code: u8, w: usize, v: i128| match code {
            3 => Value::I32(v as i32),
            7 => Value::U32(v as u32),
            _ => Value::Int(WideInt {
                code,
                bits: if v < 0 {
                    v as i64 as u64
                } else {
                    v as u64 & mask(w)
                },
            }),
        };
        // The raw pattern of a VM integer result, or a bool as 0/1.
        let raw = |v: &Value| match v {
            Value::Int(x) => x.bits,
            Value::I32(x) => *x as u32 as u64,
            Value::U32(x) => u64::from(*x),
            Value::Bool(b) => u64::from(*b),
            Value::Fx(x) => *x as u32 as u64,
            other => panic!("unexpected {other:?}"),
        };
        let mut checked = 0;
        for (t, code, w, s) in fams {
            let (lo, hi): (i128, i128) = if s {
                (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
            } else {
                (0, (1i128 << w) - 1)
            };
            let grid: Vec<i128> = [0, 1, -1, 2, 7, w as i128 - 1, w as i128, lo, hi, hi - 1]
                .into_iter()
                .filter(|v| (lo..=hi).contains(v))
                .collect();
            let sv = |v: i128| Sv::I(Cnf::constant(v as u64 & mask(w), w), s);
            let check = |f: String, name: &str, args: Vec<i128>, extra: Option<u64>| {
                let mut e = engine();
                let mut svs: Vec<Sv> = args.iter().map(|a| sv(*a)).collect();
                if let Some(c) = extra {
                    svs.push(Sv::I(Cnf::constant(c, 32), false));
                }
                let alts = e.int_call(name, &svs).expect("encodes");
                let got = vm(&f, args.iter().map(|a| wide(code, w, *a)).collect());
                // try_cast: the Some alternative carries the value.
                let (v, ok) = alts.into_iter().next().unwrap();
                let bits = match &v {
                    Sv::I(b, _) => b.clone(),
                    Sv::B(l) => vec![*l],
                    Sv::Adt { fields, .. } => match &fields[0] {
                        Sv::I(b, _) => b.clone(),
                        _ => unreachable!(),
                    },
                    _ => unreachable!(),
                };
                let enc = solve(&e.cnf, ok, &bits);
                match got {
                    Ok(Value::Adt(a)) if a.variant_name == "None" => {
                        assert_eq!(enc, None, "{f}{args:?}: VM None")
                    }
                    Ok(Value::Adt(a)) => {
                        assert_eq!(
                            enc,
                            Some(raw(&a.payload[0]) & mask(bits.len())),
                            "{f}{args:?}"
                        )
                    }
                    Ok(v) => assert_eq!(enc, Some(raw(&v) & mask(bits.len())), "{f}{args:?}"),
                    Err(_) => assert_eq!(enc, None, "{f}{args:?}: VM traps"),
                }
            };
            for a in &grid {
                for b in &grid {
                    for (n, _, call) in bin {
                        check(format!("{n}_{t}"), call, vec![*a, *b], None);
                        checked += 1;
                    }
                    check(format!("lt_{t}"), "$int_lt", vec![*a, *b], None);
                    check(format!("le_{t}"), "$int_le", vec![*a, *b], None);
                }
                check(format!("not_{t}"), "$int_not", vec![*a], None);
                if s {
                    check(format!("neg_{t}"), "$int_neg", vec![*a], None);
                }
                for (u, ucode, ..) in fams {
                    check(
                        format!("as_{t}_{u}"),
                        "$int_cast",
                        vec![*a],
                        Some(u64::from(ucode)),
                    );
                    check(
                        format!("try_{t}_{u}"),
                        "$int_try_cast",
                        vec![*a],
                        Some(u64::from(ucode)),
                    );
                }
                check(format!("as_{t}_i32"), "$int_cast", vec![*a], Some(3));
            }
        }
        // fx: raw thousandths.
        let fxgrid = [0i32, -1, 999, 1000, -2500, 46341, i32::MAX, i32::MIN];
        for a in fxgrid {
            for b in fxgrid {
                for (n, op) in [
                    (
                        "add",
                        IrInstr::AddFx {
                            dst: 0,
                            lhs: 0,
                            rhs: 0,
                        },
                    ),
                    (
                        "sub",
                        IrInstr::SubFx {
                            dst: 0,
                            lhs: 0,
                            rhs: 0,
                        },
                    ),
                    (
                        "mul",
                        IrInstr::MulFx {
                            dst: 0,
                            lhs: 0,
                            rhs: 0,
                        },
                    ),
                    (
                        "div",
                        IrInstr::DivFx {
                            dst: 0,
                            lhs: 0,
                            rhs: 0,
                        },
                    ),
                ] {
                    let mut e = engine();
                    let (x, y) = (
                        Cnf::constant(u64::from(a as u32), 32),
                        Cnf::constant(u64::from(b as u32), 32),
                    );
                    let (r, ok, _) = e.fx_op(&op, &x, &y);
                    let enc = solve(&e.cnf, ok, &r);
                    match vm(&format!("fx{n}"), vec![Value::Fx(a), Value::Fx(b)]) {
                        Ok(v) => assert_eq!(enc, Some(raw(&v)), "fx{n}({a}, {b})"),
                        Err(_) => assert_eq!(enc, None, "fx{n}({a}, {b}): VM traps"),
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked > 5_000, "{checked}");
    }

    #[test]
    fn checker_oracle_rejects_untrusted_length_and_malformed_false_proof() {
        let cnf = Cnf::new();
        let mut huge = CheckerOracle {
            lines: "unsat 999999999999999999\n".lines(),
        };
        let err = huge.query(&cnf, &[FALSE]).unwrap_err();
        assert!(
            err.contains("exceeds bound") || err.contains("bad proof"),
            "{err}"
        );

        let mut bogus = CheckerOracle {
            lines: "unsat 1\n999999\n".lines(),
        };
        assert!(bogus.query(&cnf, &[FALSE]).is_err());

        let mut ok = CheckerOracle {
            lines: "unsat 1\n\n".lines(),
        };
        assert!(ok.query(&cnf, &[FALSE]).unwrap().is_none());
    }

    #[test]
    fn default_value_keeps_recursive_adt_and_bounds_wide_record_product() {
        let src = r#"
enum QuadTree {
    Leaf,
    Node(QuadTree, QuadTree, QuadTree, QuadTree),
}
record W1 { a: i32, b: i32, c: i32, d: i32 }
record W2 { a: W1, b: W1, c: W1, d: W1 }
record W3 { a: W2, b: W2, c: W2, d: W2 }
record W4 { a: W3, b: W3, c: W3, d: W3 }
record W5 { a: W4, b: W4, c: W4, d: W4 }
fn f(t: QuadTree, w: W5) -> i32 { return 0; }
fn main() { return; }
"#;
        let p = sm_front::parse_program(src).unwrap();
        let d = decls(&p);
        let ts = param_types(&p, "f").unwrap();
        assert!(
            default_value(&ts[0], &d, 0).is_some(),
            "recursive ADT base variant must succeed"
        );
        assert!(
            default_value(&ts[1], &d, 0).is_none(),
            "huge product record must fail closed"
        );
    }
}
