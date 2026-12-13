//! SEP-W5 / GAP-07: bounded static contract verification (v1).
//!
//! Normative description: `docs/spec/static_contracts_v1.md`. In short:
//!
//! * Obligations are generated for `requires`, `ensures` and `invariant` clauses:
//!   per call site whose arguments are constant (`Call*` kinds), and universally per
//!   function whose parameter domain is finite (`Function*` kinds: bool, i8/u8,
//!   or integer parameters bounded by literal comparisons in `requires`).
//! * Clauses and bodies are evaluated by a bounded interpreter with the VM's
//!   deterministic semantics. It models only: bool/integer literals, locals,
//!   `let`/`const`/assignment, `if`, `guard`, `while`, `for` over integer ranges,
//!   `return`, block/if expressions, the unary and binary operators other than
//!   shifts, and calls to non-generic user functions (whose own contracts are
//!   checked, as at run time). Anything else - every builtin and effect - yields
//!   `Unknown`, so evaluation never performs an effect.
//! * Integer arithmetic is checked in the operand's width; overflow, division by
//!   zero and a failing nested contract are traps, and a trap is never `Proved`.
//! * Fuel and call depth bound evaluation; exhausting them yields `Unknown`.
//! * `Proved` / `Refuted` are claims about every execution that *reaches* the
//!   site; reachability is not analysed, so a refuted site in dead code is legal.
//!
//! This pass reports only. Run-time contract checks are always emitted; no
//! verifier-visible proof chain exists that would allow skipping them.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::types::{
    BinaryOp, Expr, ExprId, Function, IntKind, NumericLiteral, Program, Stmt, StmtId, SymbolId,
    Type, UnaryOp,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractVerdict {
    Proved,
    Refuted,
    Unknown,
}

impl ContractVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            ContractVerdict::Proved => "proved",
            ContractVerdict::Refuted => "refuted",
            ContractVerdict::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObligationKind {
    /// `requires` at a constant call site.
    CallRequires,
    /// Entry `invariant` (no `result`) at a constant call site.
    CallInvariantEntry,
    /// `ensures` after running the callee on the site's constant arguments.
    CallEnsures,
    /// Exit `invariant` after running the callee on the site's arguments.
    CallInvariantExit,
    /// `ensures` for every input of a finite domain satisfying `requires`.
    FunctionEnsures,
    /// Entry `invariant` for every such input.
    FunctionInvariantEntry,
    /// Exit `invariant` for every such input.
    FunctionInvariantExit,
}

impl ObligationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ObligationKind::CallRequires => "call-requires",
            ObligationKind::CallInvariantEntry => "call-invariant-entry",
            ObligationKind::CallEnsures => "call-ensures",
            ObligationKind::CallInvariantExit => "call-invariant-exit",
            ObligationKind::FunctionEnsures => "fn-ensures",
            ObligationKind::FunctionInvariantEntry => "fn-invariant-entry",
            ObligationKind::FunctionInvariantExit => "fn-invariant-exit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Obligation {
    pub kind: ObligationKind,
    /// The calling function (call-site kinds only).
    pub caller: Option<String>,
    pub callee: String,
    /// Index of the clause within its clause list (requires/ensures/invariants).
    pub clause: usize,
    /// Index of the call among the caller's calls, in traversal order.
    pub site: Option<usize>,
    /// Byte offset of the call (call-site kinds) when the parser recorded one.
    pub anchor: Option<usize>,
    pub verdict: ContractVerdict,
    /// Arguments, counterexample, enumerated domain, or the reason for Unknown.
    pub detail: String,
}

/// Evaluation bounds. Exceeding any of them yields `Unknown`, never a proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProverLimits {
    /// Evaluation steps per obligation (per domain point for universal ones).
    pub fuel: u64,
    pub max_call_depth: u32,
    /// Largest finite domain enumerated for a universal obligation.
    pub max_domain: u64,
}

impl Default for ProverLimits {
    fn default() -> Self {
        Self {
            fuel: 200_000,
            max_call_depth: 64,
            max_domain: 65_536,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fam {
    I32,
    U32,
    W(IntKind),
}

impl Fam {
    pub(crate) fn of(ty: &Type) -> Option<Fam> {
        match ty {
            Type::I32 => Some(Fam::I32),
            Type::U32 => Some(Fam::U32),
            Type::Int(k) => Some(Fam::W(*k)),
            _ => None,
        }
    }
    fn range(self) -> (i128, i128) {
        match self {
            Fam::I32 => (i32::MIN.into(), i32::MAX.into()),
            Fam::U32 => (0, u32::MAX.into()),
            Fam::W(k) => k.range(),
        }
    }
    fn fits(self, v: i128) -> bool {
        let (lo, hi) = self.range();
        lo <= v && v <= hi
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Val {
    B(bool),
    N(Fam, i128),
    Unit,
}

impl Val {
    fn render(self) -> String {
        match self {
            Val::B(b) => b.to_string(),
            Val::N(_, v) => v.to_string(),
            Val::Unit => "()".to_string(),
        }
    }
}

/// Why evaluation stopped without a value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stop {
    /// A run-time trap (overflow, division by zero, failed nested contract).
    Trap(&'static str),
    /// Outside the modeled fragment or out of fuel/depth.
    Unsupported(String),
}

type R<T> = Result<T, Stop>;

fn unsupported<T>(what: impl Into<String>) -> R<T> {
    Err(Stop::Unsupported(what.into()))
}

enum Flow {
    Normal,
    Return(Val),
    Break,
    Continue,
}

struct Interp<'p> {
    p: &'p Program,
    fuel: u64,
    depth: u32,
    limits: ProverLimits,
    result_sym: Option<SymbolId>,
}

impl<'p> Interp<'p> {
    fn new(p: &'p Program, limits: ProverLimits) -> Self {
        Self {
            p,
            fuel: limits.fuel,
            depth: 0,
            limits,
            result_sym: p.arena.symbol_to_id.get("result").copied(),
        }
    }

    fn tick(&mut self) -> R<()> {
        if self.fuel == 0 {
            return unsupported("fuel exhausted");
        }
        self.fuel -= 1;
        Ok(())
    }

    fn literal_fam(&self, e: ExprId) -> bool {
        match self.p.arena.expr(e) {
            Expr::NumericLiteral(NumericLiteral::I32(_) | NumericLiteral::Unsuffixed(_)) => true,
            Expr::Unary(UnaryOp::Neg | UnaryOp::Pos, inner) => self.literal_fam(*inner),
            _ => false,
        }
    }

    /// Re-types an unsuffixed literal operand to its peer's family, as the
    /// checker's literal adoption does.
    fn adopt(&self, v: Val, e: ExprId, peer: Val) -> R<Val> {
        match (v, peer) {
            (Val::N(f, x), Val::N(g, _)) if f != g && self.literal_fam(e) => {
                if g.fits(x) {
                    Ok(Val::N(g, x))
                } else {
                    unsupported("literal out of its adopted range")
                }
            }
            _ => Ok(v),
        }
    }

    fn coerce(v: Val, ty: &Type) -> R<Val> {
        match (v, Fam::of(ty)) {
            (Val::N(f, x), Some(g)) if f != g => {
                if g.fits(x) {
                    Ok(Val::N(g, x))
                } else {
                    unsupported("value does not fit the declared type")
                }
            }
            _ => Ok(v),
        }
    }

    fn eval(&mut self, e: ExprId, env: &mut Vec<(SymbolId, Val)>) -> R<Val> {
        self.tick()?;
        Ok(match self.p.arena.expr(e) {
            Expr::BoolLiteral(b) => Val::B(*b),
            Expr::NumericLiteral(NumericLiteral::I32(v)) => Val::N(Fam::I32, (*v).into()),
            Expr::NumericLiteral(NumericLiteral::U32(v)) => Val::N(Fam::U32, (*v).into()),
            Expr::NumericLiteral(NumericLiteral::Int(k, v)) => Val::N(Fam::W(*k), *v),
            Expr::NumericLiteral(NumericLiteral::Unsuffixed(v)) => Val::N(Fam::I32, *v),
            Expr::Var(s) => match env.iter().rev().find(|(k, _)| k == s) {
                Some((_, v)) => *v,
                None => return unsupported("unbound name (not a local or parameter)"),
            },
            Expr::Unary(op, inner) => {
                let v = self.eval(*inner, env)?;
                match (op, v) {
                    (UnaryOp::Not, Val::B(b)) => Val::B(!b),
                    (UnaryOp::Pos, Val::N(..)) => v,
                    // i32 negation lowers through SubI32 and wraps (frozen policy).
                    (UnaryOp::Neg, Val::N(Fam::I32, x)) => {
                        Val::N(Fam::I32, i128::from((x as i32).wrapping_neg()))
                    }
                    (UnaryOp::Neg, Val::N(f, x)) => {
                        // A negative literal is in range by construction.
                        if f.fits(-x) || self.literal_fam(*inner) {
                            Val::N(f, -x)
                        } else {
                            return Err(Stop::Trap("negation overflow"));
                        }
                    }
                    (UnaryOp::BitNot, Val::N(f, x)) => match f {
                        Fam::U32 | Fam::W(IntKind::U8 | IntKind::U16 | IntKind::U64) => {
                            Val::N(f, f.range().1 - x)
                        }
                        _ => Val::N(f, !x),
                    },
                    _ => return unsupported("operator/operand combination"),
                }
            }
            Expr::Binary(l, op, r) => {
                // The VM evaluates both operands (no implicit short-circuit).
                let a = self.eval(*l, env)?;
                let b = self.eval(*r, env)?;
                let a = self.adopt(a, *l, b)?;
                let b = self.adopt(b, *r, a)?;
                binary(a, *op, b)?
            }
            Expr::If(ife) => {
                let c = self.eval(ife.condition, env)?;
                let Val::B(c) = c else {
                    return unsupported("non-bool condition");
                };
                let block = if c { &ife.then_block } else { &ife.else_block };
                self.eval_block(&block.statements, block.tail, env)?
            }
            Expr::Block(b) => self.eval_block(&b.statements, b.tail, env)?,
            Expr::Call(name, args) => {
                let Some(f) = self.p.functions.iter().find(|f| f.name == *name) else {
                    return unsupported(format!(
                        "call to builtin or unknown '{}'",
                        self.p.arena.symbol_name(*name)
                    ));
                };
                if args.iter().any(|a| a.name.is_some()) {
                    return unsupported("named arguments");
                }
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(a.value, env)?);
                }
                self.call(f, vals)?
            }
            _ => return unsupported("expression form outside the fragment"),
        })
    }

    fn eval_block(
        &mut self,
        stmts: &[StmtId],
        tail: ExprId,
        env: &mut Vec<(SymbolId, Val)>,
    ) -> R<Val> {
        let mark = env.len();
        let flow = self.exec_stmts(stmts, env)?;
        let v = match flow {
            Flow::Normal => self.eval(tail, env),
            _ => unsupported("control transfer out of an expression block"),
        };
        env.truncate(mark);
        v
    }

    /// Runs a user function as the VM would: requires, entry invariants, body,
    /// ensures, exit invariants. A failing clause is a trap.
    fn call(&mut self, f: &Function, args: Vec<Val>) -> R<Val> {
        if !f.type_params.is_empty() {
            return unsupported("generic callee");
        }
        if args.len() != f.params.len() {
            return unsupported("parameter defaults");
        }
        if self.depth >= self.limits.max_call_depth {
            return unsupported("call depth limit");
        }
        self.depth += 1;
        let out = self.call_inner(f, args);
        self.depth -= 1;
        out
    }

    fn call_inner(&mut self, f: &Function, args: Vec<Val>) -> R<Val> {
        let mut env = Vec::with_capacity(args.len());
        for ((sym, ty), v) in f.params.iter().zip(args) {
            env.push((*sym, Self::coerce(v, ty)?));
        }
        for c in &f.requires {
            if self.eval(*c, &mut env)? != Val::B(true) {
                return Err(Stop::Trap("nested requires failed"));
            }
        }
        let entry: Vec<ExprId> = f
            .invariants
            .iter()
            .copied()
            .filter(|c| !self.mentions_result(*c))
            .collect();
        for c in &entry {
            if self.eval(*c, &mut env)? != Val::B(true) {
                return Err(Stop::Trap("nested invariant failed"));
            }
        }
        let result = match self.exec_stmts(&f.body, &mut env)? {
            Flow::Return(v) => Self::coerce(v, &f.ret)?,
            Flow::Normal if f.ret == Type::Unit => Val::Unit,
            _ => return unsupported("function body ends without return"),
        };
        if let Some(rs) = self.result_sym {
            env.push((rs, result));
        }
        for c in f.ensures.iter().chain(&f.invariants) {
            if self.eval(*c, &mut env)? != Val::B(true) {
                return Err(Stop::Trap("nested ensures/invariant failed"));
            }
        }
        Ok(result)
    }

    fn mentions_result(&self, e: ExprId) -> bool {
        let Some(rs) = self.result_sym else {
            return false;
        };
        let mut stack = vec![e];
        while let Some(id) = stack.pop() {
            match self.p.arena.expr(id) {
                Expr::Var(s) if *s == rs => return true,
                Expr::Unary(_, i) => stack.push(*i),
                Expr::Binary(a, _, b) => stack.extend([*a, *b]),
                Expr::Call(_, args) => stack.extend(args.iter().map(|a| a.value)),
                Expr::If(i) => stack.extend([i.condition, i.then_block.tail, i.else_block.tail]),
                Expr::Block(b) => stack.push(b.tail),
                _ => {}
            }
        }
        false
    }

    fn exec_stmts(&mut self, stmts: &[StmtId], env: &mut Vec<(SymbolId, Val)>) -> R<Flow> {
        let mark = env.len();
        for s in stmts {
            match self.exec(*s, env)? {
                Flow::Normal => {}
                other => {
                    env.truncate(mark);
                    return Ok(other);
                }
            }
        }
        env.truncate(mark);
        Ok(Flow::Normal)
    }

    fn exec(&mut self, s: StmtId, env: &mut Vec<(SymbolId, Val)>) -> R<Flow> {
        self.tick()?;
        Ok(match self.p.arena.stmt(s) {
            Stmt::Let {
                name, ty, value, ..
            }
            | Stmt::Const { name, ty, value } => {
                let mut v = self.eval(*value, env)?;
                if let Some(ty) = ty {
                    v = Self::coerce(v, ty)?;
                }
                env.push((*name, v));
                Flow::Normal
            }
            Stmt::Assign { name, value } => {
                let v = self.eval(*value, env)?;
                let Some(slot) = env.iter_mut().rev().find(|(k, _)| k == name) else {
                    return unsupported("assignment to a non-local");
                };
                slot.1 = match (slot.1, v) {
                    (Val::N(f, _), Val::N(g, x)) if f != g && f.fits(x) => Val::N(f, x),
                    _ => v,
                };
                Flow::Normal
            }
            Stmt::If {
                condition,
                then_block,
                else_block,
            } => match self.eval(*condition, env)? {
                Val::B(true) => self.exec_stmts(then_block, env)?,
                Val::B(false) => self.exec_stmts(else_block, env)?,
                _ => return unsupported("non-bool condition"),
            },
            Stmt::Guard {
                condition,
                else_return,
            } => match self.eval(*condition, env)? {
                Val::B(true) => Flow::Normal,
                Val::B(false) => match else_return {
                    Some(e) => Flow::Return(self.eval(*e, env)?),
                    None => Flow::Return(Val::Unit),
                },
                _ => return unsupported("non-bool condition"),
            },
            Stmt::While { condition, body } => loop {
                match self.eval(*condition, env)? {
                    Val::B(false) => break Flow::Normal,
                    Val::B(true) => {}
                    _ => return unsupported("non-bool condition"),
                }
                match self.exec_stmts(body, env)? {
                    Flow::Return(v) => break Flow::Return(v),
                    Flow::Break => break Flow::Normal,
                    Flow::Normal | Flow::Continue => {}
                }
            },
            Stmt::ForRange { name, range, body } => {
                let Expr::Range(r) = self.p.arena.expr(*range) else {
                    return unsupported("for over a non-literal range");
                };
                let (Val::N(f, lo), Val::N(_, hi)) =
                    (self.eval(r.start, env)?, self.eval(r.end, env)?)
                else {
                    return unsupported("non-integer range");
                };
                let hi = if r.inclusive { hi } else { hi - 1 };
                let mut i = lo;
                // `break`/`continue` in a for body target the enclosing while/loop
                // (#2045); that transfer is not modeled.
                while i <= hi {
                    env.push((*name, Val::N(f, i)));
                    let flow = self.exec_stmts(body, env)?;
                    env.pop();
                    match flow {
                        Flow::Normal => {}
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => return unsupported("break/continue inside for"),
                    }
                    i += 1;
                }
                Flow::Normal
            }
            Stmt::Return(Some(e)) => Flow::Return(self.eval(*e, env)?),
            Stmt::Return(None) => Flow::Return(Val::Unit),
            Stmt::Break(None) => Flow::Break,
            Stmt::Continue => Flow::Continue,
            Stmt::Expr(value) | Stmt::Discard { value, .. } => {
                self.eval(*value, env)?;
                Flow::Normal
            }
            _ => return unsupported("statement form outside the fragment"),
        })
    }
}

fn binary(a: Val, op: BinaryOp, b: Val) -> R<Val> {
    use BinaryOp as B;
    Ok(match (a, op, b) {
        (Val::B(x), B::AndAnd, Val::B(y)) => Val::B(x && y),
        (Val::B(x), B::OrOr, Val::B(y)) => Val::B(x || y),
        (Val::B(x), B::Implies, Val::B(y)) => Val::B(!x || y),
        (Val::B(x), B::Eq, Val::B(y)) => Val::B(x == y),
        (Val::B(x), B::Ne, Val::B(y)) => Val::B(x != y),
        (Val::N(f, x), op, Val::N(g, y)) if f == g => {
            let arith = |v: Option<i128>| match v {
                Some(v) if f.fits(v) => Ok(Val::N(f, v)),
                _ => Err(Stop::Trap("arithmetic overflow or division by zero")),
            };
            let signed_edge = f.range().0 < 0 && x == f.range().0 && y == -1;
            // Frozen i32 policy: + - * wrap in two's complement (no trap).
            let wrap = |v: i128| Val::N(f, i128::from(v as i32));
            match op {
                B::Add | B::Sub | B::Mul if f == Fam::I32 => wrap(match op {
                    B::Add => x + y,
                    B::Sub => x - y,
                    _ => x * y,
                }),
                // MIN / -1 and MIN % -1 trap in every signed width.
                B::Div | B::Mod if signed_edge => return Err(Stop::Trap("arithmetic overflow")),
                B::Eq => Val::B(x == y),
                B::Ne => Val::B(x != y),
                B::Lt => Val::B(x < y),
                B::Le => Val::B(x <= y),
                B::Gt => Val::B(x > y),
                B::Ge => Val::B(x >= y),
                B::Add => arith(x.checked_add(y))?,
                B::Sub => arith(x.checked_sub(y))?,
                B::Mul => arith(x.checked_mul(y))?,
                B::Div => arith(x.checked_div(y))?,
                B::Mod => arith(x.checked_rem(y))?,
                B::BitAnd => Val::N(f, x & y),
                B::BitOr => Val::N(f, x | y),
                B::BitXor => Val::N(f, x ^ y),
                _ => return unsupported("shift or other operator"),
            }
        }
        _ => return unsupported("operand families"),
    })
}

fn verdict_of(r: R<Val>) -> (ContractVerdict, String) {
    match r {
        Ok(Val::B(true)) => (ContractVerdict::Proved, String::new()),
        Ok(Val::B(false)) => (ContractVerdict::Refuted, String::new()),
        Ok(_) => (ContractVerdict::Unknown, "clause is not bool".into()),
        Err(Stop::Trap(t)) => (ContractVerdict::Unknown, format!("trap: {t}")),
        Err(Stop::Unsupported(s)) => (ContractVerdict::Unknown, s),
    }
}

/// Finite domain of one parameter: all values, or an interval from `requires`.
fn param_domain(p: &Program, f: &Function, sym: SymbolId, ty: &Type) -> Option<Vec<Val>> {
    if *ty == Type::Bool {
        return Some(vec![Val::B(false), Val::B(true)]);
    }
    let fam = Fam::of(ty)?;
    let (mut lo, mut hi) = fam.range();
    let mut atoms = Vec::new();
    let mut stack: Vec<ExprId> = f.requires.clone();
    while let Some(e) = stack.pop() {
        match p.arena.expr(e) {
            Expr::Binary(a, BinaryOp::AndAnd, b) => stack.extend([*a, *b]),
            _ => atoms.push(e),
        }
    }
    let lit = |e: ExprId| crate::types::int_literal_value(e, &p.arena).map(|(_, v)| v);
    for atom in atoms {
        let Expr::Binary(a, op, b) = p.arena.expr(atom) else {
            continue;
        };
        let (op, c) = match (p.arena.expr(*a), p.arena.expr(*b)) {
            (Expr::Var(s), _) if *s == sym => match lit(*b) {
                Some(c) => (*op, c),
                None => continue,
            },
            (_, Expr::Var(s)) if *s == sym => match (lit(*a), op) {
                (Some(c), BinaryOp::Lt) => (BinaryOp::Gt, c),
                (Some(c), BinaryOp::Le) => (BinaryOp::Ge, c),
                (Some(c), BinaryOp::Gt) => (BinaryOp::Lt, c),
                (Some(c), BinaryOp::Ge) => (BinaryOp::Le, c),
                (Some(c), BinaryOp::Eq) => (BinaryOp::Eq, c),
                _ => continue,
            },
            _ => continue,
        };
        match op {
            BinaryOp::Lt => hi = hi.min(c - 1),
            BinaryOp::Le => hi = hi.min(c),
            BinaryOp::Gt => lo = lo.max(c + 1),
            BinaryOp::Ge => lo = lo.max(c),
            BinaryOp::Eq => {
                lo = lo.max(c);
                hi = hi.min(c);
            }
            _ => {}
        }
    }
    // Enumerating the box is only an over-approximation; every point is
    // re-filtered through the real `requires`, so the bounds need not be tight.
    if hi < lo {
        return Some(Vec::new());
    }
    if hi - lo >= 1 << 20 {
        return None;
    }
    Some((lo..=hi).map(|v| Val::N(fam, v)).collect())
}

/// SEP-W5R / GAP-07 (scp-2): one candidate argument for exhaustive evaluation
/// of a function in the VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamPoint {
    Bool(bool),
    /// `0` N, `1` F, `2` T, `3` S.
    Quad(u8),
    /// An integer with the VM's portable width code
    /// (1 i8, 2 i16, 3 i32, 4 i64, 5 u8, 6 u16, 7 u32, 8 u64).
    Int {
        code: u8,
        value: i128,
    },
}

/// SEP-W5R / GAP-07 (scp-2): finite candidate values for every parameter of
/// `f`, or why a parameter has none.
///
/// `bool` and `quad` are enumerated completely. An integer parameter gets the
/// box read from literal comparisons in the top-level `&&` conjuncts of
/// `requires`, clipped to its type. Every admissible argument lies in that box,
/// because each conjunct must hold for it. The box may also contain
/// inadmissible points, so callers must still filter each point through the
/// real `requires`.
pub fn finite_param_points(p: &Program, f: &Function) -> Result<Vec<Vec<ParamPoint>>, String> {
    f.params
        .iter()
        .map(|(sym, ty)| {
            if *ty == Type::Quad {
                return Ok((0..4).map(ParamPoint::Quad).collect());
            }
            let values = param_domain(p, f, *sym, ty).ok_or_else(|| {
                format!(
                    "parameter '{}' of type {:?} has no finite domain",
                    p.arena.symbol_name(*sym),
                    ty
                )
            })?;
            Ok(values
                .into_iter()
                .map(|v| match v {
                    Val::B(b) => ParamPoint::Bool(b),
                    Val::N(fam, value) => ParamPoint::Int {
                        code: match fam {
                            Fam::I32 => 3,
                            Fam::U32 => 7,
                            Fam::W(IntKind::I8) => 1,
                            Fam::W(IntKind::I16) => 2,
                            Fam::W(IntKind::I64) => 4,
                            Fam::W(IntKind::U8) => 5,
                            Fam::W(IntKind::U16) => 6,
                            Fam::W(IntKind::U64) => 8,
                        },
                        value,
                    },
                    Val::Unit => ParamPoint::Bool(false),
                })
                .collect())
        })
        .collect()
}

fn universal(p: &Program, f: &Function, limits: ProverLimits, out: &mut Vec<Obligation>) {
    let probe = Interp::new(p, limits);
    let entry: Vec<(usize, ExprId)> = f
        .invariants
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, c)| !probe.mentions_result(*c))
        .collect();
    let exit: Vec<(usize, ExprId)> = f.invariants.iter().copied().enumerate().collect();
    if f.ensures.is_empty() && f.invariants.is_empty() {
        return;
    }
    let name = p.arena.symbol_name(f.name).to_string();
    let mut push = |kind, clause, verdict, detail: String| {
        out.push(Obligation {
            kind,
            caller: None,
            callee: name.clone(),
            clause,
            site: None,
            anchor: None,
            verdict,
            detail,
        })
    };
    let targets: Vec<(ObligationKind, usize, ExprId)> = f
        .ensures
        .iter()
        .enumerate()
        .map(|(i, c)| (ObligationKind::FunctionEnsures, i, *c))
        .chain(
            entry
                .iter()
                .map(|(i, c)| (ObligationKind::FunctionInvariantEntry, *i, *c)),
        )
        .chain(
            exit.iter()
                .map(|(i, c)| (ObligationKind::FunctionInvariantExit, *i, *c)),
        )
        .collect();
    let unknown_all = |push: &mut dyn FnMut(ObligationKind, usize, ContractVerdict, String),
                       why: &str| {
        for (k, i, _) in &targets {
            push(*k, *i, ContractVerdict::Unknown, why.to_string());
        }
    };
    if !f.type_params.is_empty() {
        return unknown_all(&mut push, "generic function");
    }
    let mut domains = Vec::new();
    let mut size: u64 = 1;
    for (sym, ty) in &f.params {
        match param_domain(p, f, *sym, ty) {
            Some(d) => {
                size = size.saturating_mul(d.len() as u64);
                domains.push((*sym, d));
            }
            None => return unknown_all(&mut push, "parameter domain is not finite"),
        }
    }
    if size > limits.max_domain {
        return unknown_all(
            &mut push,
            &format!("domain of {size} points exceeds the limit"),
        );
    }
    // verdict per target: None = still proved; Some(..) = first failure
    let mut fail: Vec<Option<(ContractVerdict, String)>> = vec![None; targets.len()];
    let mut admitted = 0u64;
    let mut idx = vec![0usize; domains.len()];
    'points: loop {
        if domains.iter().any(|(_, d)| d.is_empty()) {
            break;
        }
        let point: Vec<(SymbolId, Val)> = domains
            .iter()
            .zip(&idx)
            .map(|((s, d), i)| (*s, d[*i]))
            .collect();
        let render = || {
            point
                .iter()
                .map(|(s, v)| format!("{}={}", p.arena.symbol_name(*s), v.render()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut it = Interp::new(p, limits);
        let mut env = point.clone();
        let mut pre = true;
        for c in &f.requires {
            match it.eval(*c, &mut env) {
                Ok(Val::B(true)) => {}
                Ok(Val::B(false)) => {
                    pre = false;
                    break;
                }
                other => {
                    let (_, why) = verdict_of(other);
                    return unknown_all(
                        &mut push,
                        &format!("requires not decidable at {}: {why}", render()),
                    );
                }
            }
        }
        if pre {
            admitted += 1;
            for (t, (k, _, c)) in targets.iter().enumerate() {
                if fail[t].is_some() || *k != ObligationKind::FunctionInvariantEntry {
                    continue;
                }
                let (v, why) = verdict_of(Interp::new(p, limits).eval(*c, &mut env.clone()));
                if v != ContractVerdict::Proved {
                    fail[t] = Some((v, format!("at {}{}", render(), suffix(&why))));
                }
            }
            let args: Vec<Val> = point.iter().map(|(_, v)| *v).collect();
            let mut run = Interp::new(p, limits);
            // run the body only (its own clauses are the targets here)
            let body = run_body(&mut run, f, args);
            for (t, (k, _, c)) in targets.iter().enumerate() {
                if fail[t].is_some() || *k == ObligationKind::FunctionInvariantEntry {
                    continue;
                }
                let r = match &body {
                    Ok(result) => {
                        let mut env = point.clone();
                        if let Some(rs) = run.result_sym {
                            env.push((rs, *result));
                        }
                        Interp::new(p, limits).eval(*c, &mut env)
                    }
                    Err(e) => Err(e.clone()),
                };
                let (v, why) = verdict_of(r);
                if v != ContractVerdict::Proved {
                    fail[t] = Some((v, format!("at {}{}", render(), suffix(&why))));
                }
            }
            if fail.iter().all(|f| f.is_some()) {
                break 'points;
            }
        }
        // advance the mixed-radix counter
        let mut k = 0;
        loop {
            if k == idx.len() {
                break 'points;
            }
            idx[k] += 1;
            if idx[k] < domains[k].1.len() {
                break;
            }
            idx[k] = 0;
            k += 1;
        }
    }
    let dom = domains
        .iter()
        .map(|(s, d)| match (d.first(), d.last()) {
            (Some(a), Some(b)) => format!(
                "{}∈[{}..{}]",
                p.arena.symbol_name(*s),
                a.render(),
                b.render()
            ),
            _ => format!("{}∈∅", p.arena.symbol_name(*s)),
        })
        .collect::<Vec<_>>()
        .join(" ");
    for (t, (k, i, _)) in targets.iter().enumerate() {
        match &fail[t] {
            None => push(
                *k,
                *i,
                ContractVerdict::Proved,
                format!("exhaustive: {admitted} admitted of {size} points; {dom}"),
            ),
            Some((ContractVerdict::Refuted, d)) => push(
                *k,
                *i,
                ContractVerdict::Refuted,
                format!("counterexample {d}"),
            ),
            Some((v, d)) => push(*k, *i, *v, d.clone()),
        }
    }
}

fn suffix(why: &str) -> String {
    if why.is_empty() {
        String::new()
    } else {
        format!(": {why}")
    }
}

/// The body alone (the function's own clauses are evaluated by the caller).
fn run_body(it: &mut Interp<'_>, f: &Function, args: Vec<Val>) -> R<Val> {
    let mut env = Vec::new();
    for ((sym, ty), v) in f.params.iter().zip(args) {
        env.push((*sym, Interp::coerce(v, ty)?));
    }
    it.depth = 1;
    match it.exec_stmts(&f.body, &mut env)? {
        Flow::Return(v) => Interp::coerce(v, &f.ret),
        Flow::Normal if f.ret == Type::Unit => Ok(Val::Unit),
        _ => unsupported("function body ends without return"),
    }
}

fn call_sites(p: &Program, limits: ProverLimits, out: &mut Vec<Obligation>) {
    for caller in &p.functions {
        let caller_name = p.arena.symbol_name(caller.name).to_string();
        for (site, call) in crate::calls::call_exprs(&p.arena, caller)
            .into_iter()
            .enumerate()
        {
            let Expr::Call(name, args) = p.arena.expr(call) else {
                continue;
            };
            let Some(callee) = p.functions.iter().find(|f| f.name == *name) else {
                continue;
            };
            if callee.requires.is_empty()
                && callee.ensures.is_empty()
                && callee.invariants.is_empty()
            {
                continue;
            }
            let mut push = |kind, clause, verdict, detail: String| {
                out.push(Obligation {
                    kind,
                    caller: Some(caller_name.clone()),
                    callee: p.arena.symbol_name(callee.name).to_string(),
                    clause,
                    site: Some(site),
                    anchor: p.arena.expr_anchor(call),
                    verdict,
                    detail,
                })
            };
            let probe = Interp::new(p, limits);
            let entry_inv: Vec<(usize, ExprId)> = callee
                .invariants
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, c)| !probe.mentions_result(*c))
                .collect();
            // Constant arguments: evaluated with no locals in scope.
            let mut it = Interp::new(p, limits);
            let mut argv = Vec::new();
            let mut why = String::new();
            if !callee.type_params.is_empty() {
                why = "generic callee".into();
            } else if args.len() != callee.params.len() || args.iter().any(|a| a.name.is_some()) {
                why = "named or defaulted arguments".into();
            } else {
                for (a, (_, ty)) in args.iter().zip(&callee.params) {
                    match it
                        .eval(a.value, &mut Vec::new())
                        .and_then(|v| Interp::coerce(v, ty))
                    {
                        Ok(v) => argv.push(v),
                        Err(Stop::Unsupported(_)) => {
                            why = "non-constant argument".into();
                            break;
                        }
                        Err(Stop::Trap(t)) => {
                            why = format!("argument traps: {t}");
                            break;
                        }
                    }
                }
            }
            if !why.is_empty() {
                for i in 0..callee.requires.len() {
                    push(
                        ObligationKind::CallRequires,
                        i,
                        ContractVerdict::Unknown,
                        why.clone(),
                    );
                }
                for (i, _) in &entry_inv {
                    push(
                        ObligationKind::CallInvariantEntry,
                        *i,
                        ContractVerdict::Unknown,
                        why.clone(),
                    );
                }
                for i in 0..callee.ensures.len() {
                    push(
                        ObligationKind::CallEnsures,
                        i,
                        ContractVerdict::Unknown,
                        why.clone(),
                    );
                }
                for i in 0..callee.invariants.len() {
                    push(
                        ObligationKind::CallInvariantExit,
                        i,
                        ContractVerdict::Unknown,
                        why.clone(),
                    );
                }
                continue;
            }
            let rendered = format!(
                "args ({})",
                argv.iter()
                    .map(|v| v.render())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let base: Vec<(SymbolId, Val)> = callee
                .params
                .iter()
                .map(|(s, _)| *s)
                .zip(argv.iter().copied())
                .collect();
            let mut pre_ok = true;
            for (i, c) in callee.requires.iter().enumerate() {
                let (v, w) = verdict_of(Interp::new(p, limits).eval(*c, &mut base.clone()));
                pre_ok &= v == ContractVerdict::Proved;
                push(
                    ObligationKind::CallRequires,
                    i,
                    v,
                    format!("{rendered}{}", suffix(&w)),
                );
            }
            for (i, c) in &entry_inv {
                let (v, w) = verdict_of(Interp::new(p, limits).eval(*c, &mut base.clone()));
                pre_ok &= v == ContractVerdict::Proved;
                push(
                    ObligationKind::CallInvariantEntry,
                    *i,
                    v,
                    format!("{rendered}{}", suffix(&w)),
                );
            }
            if callee.ensures.is_empty() && callee.invariants.is_empty() {
                continue;
            }
            let mut run = Interp::new(p, limits);
            let body = if pre_ok {
                run_body(&mut run, callee, argv.clone())
            } else {
                unsupported("preconditions not proved")
            };
            let posts = callee
                .ensures
                .iter()
                .enumerate()
                .map(|(i, c)| (ObligationKind::CallEnsures, i, *c))
                .chain(
                    callee
                        .invariants
                        .iter()
                        .enumerate()
                        .map(|(i, c)| (ObligationKind::CallInvariantExit, i, *c)),
                );
            for (k, i, c) in posts {
                let r = match &body {
                    Ok(res) => {
                        let mut env = base.clone();
                        if let Some(rs) = run.result_sym {
                            env.push((rs, *res));
                        }
                        Interp::new(p, limits).eval(c, &mut env)
                    }
                    Err(e) => Err(e.clone()),
                };
                let (v, w) = verdict_of(r);
                let res = body
                    .as_ref()
                    .map(|v| format!(" -> {}", v.render()))
                    .unwrap_or_default();
                push(k, i, v, format!("{rendered}{res}{}", suffix(&w)));
            }
        }
    }
}

/// All obligations of a type-checked program, in a deterministic order:
/// call-site obligations (callers in declaration order, sites in traversal
/// order), then universal obligations (functions in declaration order).
pub fn analyze_contracts(p: &Program, limits: ProverLimits) -> Vec<Obligation> {
    let mut out = Vec::new();
    call_sites(p, limits, &mut out);
    for f in &p.functions {
        universal(p, f, limits, &mut out);
    }
    out
}

/// SEP-W5 / GAP-09: compile-time evaluation of a top-level `const` initializer
/// (bool or integer of type `ty`), with the earlier consts in `env`.
pub(crate) fn eval_const(
    p: &Program,
    e: ExprId,
    env: &[(SymbolId, Val)],
    ty: &Type,
) -> Result<Val, String> {
    let mut it = Interp::new(p, ProverLimits::default());
    let mut env = env.to_vec();
    match it.eval(e, &mut env).and_then(|v| Interp::coerce(v, ty)) {
        Ok(v @ Val::B(_)) if *ty == Type::Bool => Ok(v),
        Ok(v @ Val::N(f, _)) if Fam::of(ty) == Some(f) => Ok(v),
        Ok(_) => Err("v1 consts are bool or integer values of the declared type".into()),
        Err(Stop::Trap(t)) => Err(format!("evaluation traps: {t}")),
        Err(Stop::Unsupported(s)) => Err(s),
    }
}

/// One canonical text line per obligation (used by proof certificates).
pub fn obligation_line(o: &Obligation) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}",
        o.kind.as_str(),
        o.caller.as_deref().unwrap_or("-"),
        o.callee,
        o.clause,
        o.site.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
        o.verdict.as_str(),
        o.detail.replace(['\t', '\n'], " ")
    )
}

/// SEP-W4 compatibility: the `requires` verdicts at call sites only.
pub fn verify_requires_at_constant_call_sites(p: &Program) -> Vec<Obligation> {
    analyze_contracts(p, ProverLimits::default())
        .into_iter()
        .filter(|o| o.kind == ObligationKind::CallRequires)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::ContractVerdict::*;
    use super::ObligationKind::*;
    use super::*;

    fn run(src: &str) -> Vec<(ObligationKind, String, usize, ContractVerdict, String)> {
        let p = crate::parse_program(src).expect("parses");
        analyze_contracts(&p, ProverLimits::default())
            .into_iter()
            .map(|o| (o.kind, o.callee, o.clause, o.verdict, o.detail))
            .collect()
    }
    fn verdicts(src: &str, kind: ObligationKind) -> Vec<ContractVerdict> {
        run(src)
            .into_iter()
            .filter(|o| o.0 == kind)
            .map(|o| o.3)
            .collect()
    }

    #[test]
    fn call_site_requires_proved_refuted_unknown() {
        let src = "fn div(a: i32, b: i32) -> i32 requires(b != 0) requires(a >= 0 && a < 100) { return a / b; }
fn main() {
    let x = div(10, 2);
    let y = div(10, 0);
    let z = div(-1 * 5, 3);
    let n: i32 = 4;
    let w = div(n, 1);
    return;
}
";
        assert_eq!(
            verdicts(src, CallRequires),
            vec![Proved, Proved, Refuted, Proved, Proved, Refuted, Unknown, Unknown]
        );
    }

    #[test]
    fn i32_wraps_division_and_shift_traps_are_never_proved() {
        let src = "fn pos(a: i32) -> i32 requires(a + 1 > a) requires(a / 0 == 0) requires(a << 1 > 0) { return a; }
fn main() { let a = pos(2147483647); let b = pos(3); return; }
";
        assert_eq!(
            verdicts(src, CallRequires),
            vec![Refuted, Unknown, Unknown, Proved, Unknown, Unknown]
        );
    }

    #[test]
    fn ensures_at_call_site_runs_the_body() {
        let src = "fn bounded_add(a: i32, b: i32) -> i32 requires(a >= 0 && b >= 0) ensures(result >= a && result >= b) { return a + b; }
fn bad(a: i32) -> i32 ensures(result > a) { return a - 1; }
fn main() { let r = bounded_add(3, 4); let s = bad(5); let t = bounded_add(2147483647, 1); return; }
";
        let r = run(src);
        let calls: Vec<_> = r
            .iter()
            .filter(|o| o.0 == CallEnsures)
            .map(|o| (o.3, o.4.clone()))
            .collect();
        assert_eq!(calls[0], (Proved, "args (3, 4) -> 7".into()));
        assert_eq!(calls[1].0, Refuted);
        // i32 + wraps (frozen policy): MAX + 1 = MIN, so ensures is refuted
        assert_eq!(
            calls[2],
            (Refuted, "args (2147483647, 1) -> -2147483648".into())
        );
    }

    #[test]
    fn reusable_pure_predicates_are_interpreted() {
        let src = "fn is_pos(x: i32) -> bool { return x > 0; }
fn clamp(x: i32, lo: i32, hi: i32) -> i32 {
    if x < lo { return lo; }
    if x > hi { return hi; }
    return x;
}
fn f(x: i32) -> i32 requires(is_pos(x)) ensures(clamp(result, 0, 10) == result) { return x % 10; }
fn main() { let a = f(1); let b = f(0); return; }
";
        assert_eq!(verdicts(src, CallRequires), vec![Proved, Refuted]);
        assert_eq!(verdicts(src, CallEnsures), vec![Proved, Unknown]);
    }

    #[test]
    fn finite_domain_laws_exhaustive_proof_and_counterexample() {
        // min/max on {0,1,2}: commutativity proved over the whole domain;
        // NC3 and (x + 2y) % 3 is refuted with a concrete counterexample.
        let src = "fn mn(x: i32, y: i32) -> i32 { if x < y { return x; } return y; }
fn nc(x: i32, y: i32) -> i32 { return (x + 2 * y) % 3; }
fn law_min_comm(x: i32, y: i32) -> bool requires(x >= 0 && x < 3 && y >= 0 && y < 3) ensures(result) { return mn(x, y) == mn(y, x); }
fn law_nc_comm(x: i32, y: i32) -> bool requires(0 <= x && x <= 2 && 0 <= y && y <= 2) ensures(result) { return nc(x, y) == nc(y, x); }
fn law_bool(a: bool, b: bool) -> bool ensures(result == (b && a)) { return a && b; }
fn main() { return; }
";
        let r = run(src);
        let fe: Vec<_> = r.iter().filter(|o| o.0 == FunctionEnsures).collect();
        assert_eq!(fe[0].1, "law_min_comm");
        assert_eq!(fe[0].3, Proved);
        assert!(fe[0].4.contains("9 admitted of 9 points"), "{}", fe[0].4);
        assert_eq!(fe[1].3, Refuted);
        assert!(
            fe[1].4.contains("counterexample at x=1, y=0") || fe[1].4.contains("x=0, y=1"),
            "{}",
            fe[1].4
        );
        assert_eq!(fe[2].3, Proved);
    }

    #[test]
    fn unbounded_or_large_domains_stay_unknown() {
        let src = "fn id(x: i32) -> i32 ensures(result == x) { return x; }
fn big(x: i32) -> i32 requires(x >= 0 && x < 1000000) ensures(result == x) { return x; }
fn w(x: u8, y: u8) -> u8 ensures(result == x) { return x; }
fn main() { return; }
";
        let fe: Vec<_> = run(src)
            .into_iter()
            .filter(|o| o.0 == FunctionEnsures)
            .collect();
        assert_eq!(fe[0].3, Unknown);
        assert!(fe[0].4.contains("not finite"));
        assert_eq!(fe[1].3, Unknown);
        assert_eq!(fe[2].3, Proved, "{:?}", fe[2]); // 65536 points, exactly the limit
    }

    #[test]
    fn invariants_entry_and_exit() {
        let src = "fn g(x: i8) -> i8 invariant(x != 0) invariant(result != 0) { return x; }
fn main() { let a = g(3i8); let b = g(0i8); return; }
";
        let r = run(src);
        let k = |kind| {
            r.iter()
                .filter(|o| o.0 == kind)
                .map(|o| o.3)
                .collect::<Vec<_>>()
        };
        assert_eq!(k(CallInvariantEntry), vec![Proved, Refuted]);
        assert_eq!(k(FunctionInvariantEntry), vec![Refuted]);
        // exit invariants over all x with x != 0 hold (x is returned unchanged),
        // but entry invariant 0 is refuted at x = 0, so clause 0 at exit is
        // evaluated on every point including x = 0.
        assert_eq!(k(FunctionInvariantExit), vec![Refuted, Refuted]);
    }

    #[test]
    fn effects_and_builtins_are_never_evaluated() {
        let src = "fn noisy(x: i32) -> bool { print(\"side effect\"); return x > 0; }
fn f(x: i32) -> i32 requires(noisy(x)) { return x; }
fn main() { let a = f(1); return; }
";
        let r = run(src);
        assert_eq!(r[0].3, Unknown);
        assert!(r[0].4.contains("builtin"), "{}", r[0].4);
    }

    #[test]
    fn non_i32_widths_trap_and_signed_min_div_minus_one_traps() {
        let src = "fn a(x: i8) -> i8 requires(x + 1i8 > x) { return x; }
fn b(x: i32) -> i32 requires(x % -1 == 0) { return x; }
fn main() { let p = a(127i8); let q = b(-2147483647 - 1); let r = b(5); return; }
";
        let r = run(src);
        assert_eq!(
            r.iter().map(|o| o.3).collect::<Vec<_>>(),
            vec![Unknown, Unknown, Proved]
        );
        assert!(r[0].4.contains("trap") && r[1].4.contains("trap"), "{r:?}");
    }

    #[test]
    fn loops_are_bounded_by_fuel() {
        let src = "fn spin(x: i32) -> i32 { let mut i = 0; while true { i = i + 0; } return i; }
fn f(x: i32) -> i32 requires(spin(x) == 0) { return x; }
fn main() { let a = f(1); return; }
";
        let r = run(src);
        assert_eq!(r[0].3, Unknown);
        assert!(r[0].4.contains("fuel"), "{}", r[0].4);
    }
}
