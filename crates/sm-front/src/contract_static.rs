//! SEP-W4 / GAP-07: bounded static verification of `requires` clauses.
//!
//! Static proofs are kept separate from run-time assertions: this pass only
//! *reports* a verdict per (call site, clause). It never removes or weakens the
//! run-time check, and it never rejects a program (a refuted call may sit in dead
//! code, so rejection would not be sound without reachability).
//!
//! Scope (bounded on purpose): a call to a non-generic user function whose
//! arguments are all positional constant expressions (i32/bool literals combined
//! with `- ! + - * / % & | ^`, comparisons, `&& || ==>`). Each `requires` clause is
//! evaluated with the parameters bound to those constants under the VM's
//! semantics: i32 arithmetic is checked, so overflow and division by zero (which
//! would trap at run time) give `Unknown`, as do shifts, calls and every other
//! expression form. `Unknown` means "keep the run-time check", never "proved".

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::types::{BinaryOp, Expr, ExprId, NumericLiteral, Program, SymbolId, UnaryOp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractVerdict {
    /// The clause holds at this call site for every execution that reaches it.
    Proved,
    /// The clause is false at this call site: reaching it fails the contract.
    Refuted,
    /// Outside the bounded fragment; only the run-time check applies.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractObligation {
    pub caller: String,
    pub callee: String,
    /// Index of the `requires` clause in the callee.
    pub clause: usize,
    pub verdict: ContractVerdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Val {
    I(i32),
    B(bool),
}

fn eval(p: &Program, e: ExprId, env: &[(SymbolId, Val)]) -> Option<Val> {
    use BinaryOp as B;
    Some(match p.arena.expr(e) {
        Expr::BoolLiteral(b) => Val::B(*b),
        Expr::NumericLiteral(NumericLiteral::I32(v)) => Val::I(*v),
        Expr::Var(s) => env.iter().find(|(k, _)| k == s)?.1,
        Expr::Unary(op, inner) => match (op, eval(p, *inner, env)?) {
            (UnaryOp::Not, Val::B(b)) => Val::B(!b),
            (UnaryOp::Pos, Val::I(v)) => Val::I(v),
            (UnaryOp::Neg, Val::I(v)) => Val::I(v.checked_neg()?),
            (UnaryOp::BitNot, Val::I(v)) => Val::I(!v),
            _ => return None,
        },
        Expr::Binary(l, op, r) => {
            // Both sides are evaluated (no short-circuit assumption): an
            // unknown side keeps the whole clause unknown.
            let (a, b) = (eval(p, *l, env)?, eval(p, *r, env)?);
            match (a, *op, b) {
                (Val::B(x), B::AndAnd, Val::B(y)) => Val::B(x && y),
                (Val::B(x), B::OrOr, Val::B(y)) => Val::B(x || y),
                (Val::B(x), B::Implies, Val::B(y)) => Val::B(!x || y),
                (x, B::Eq, y) => Val::B(x == y),
                (x, B::Ne, y) => Val::B(x != y),
                (Val::I(x), op, Val::I(y)) => match op {
                    B::Lt => Val::B(x < y),
                    B::Le => Val::B(x <= y),
                    B::Gt => Val::B(x > y),
                    B::Ge => Val::B(x >= y),
                    B::Add => Val::I(x.checked_add(y)?),
                    B::Sub => Val::I(x.checked_sub(y)?),
                    B::Mul => Val::I(x.checked_mul(y)?),
                    B::Div => Val::I(x.checked_div(y)?),
                    B::Mod => Val::I(x.checked_rem(y)?),
                    B::BitAnd => Val::I(x & y),
                    B::BitOr => Val::I(x | y),
                    B::BitXor => Val::I(x ^ y),
                    _ => return None,
                },
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// One obligation per (call site, `requires` clause) of a constant-argument
/// call to a non-generic user function that declares `requires`.
pub fn verify_requires_at_constant_call_sites(p: &Program) -> Vec<ContractObligation> {
    let mut out = Vec::new();
    for caller in &p.functions {
        for call in crate::calls::call_exprs(&p.arena, caller) {
            let Expr::Call(name, args) = p.arena.expr(call) else {
                continue;
            };
            let Some(callee) = p.functions.iter().find(|f| f.name == *name) else {
                continue;
            };
            if callee.requires.is_empty() {
                continue;
            }
            let env: Option<Vec<(SymbolId, Val)>> = (callee.type_params.is_empty()
                && args.len() == callee.params.len()
                && args.iter().all(|a| a.name.is_none()))
            .then(|| {
                callee
                    .params
                    .iter()
                    .zip(args)
                    .map(|((sym, _), a)| Some((*sym, eval(p, a.value, &[])?)))
                    .collect()
            })
            .flatten();
            for (clause, expr) in callee.requires.iter().enumerate() {
                let verdict = match env.as_deref().and_then(|env| eval(p, *expr, env)) {
                    Some(Val::B(true)) => ContractVerdict::Proved,
                    Some(Val::B(false)) => ContractVerdict::Refuted,
                    _ => ContractVerdict::Unknown,
                };
                out.push(ContractObligation {
                    caller: p.arena.symbol_name(caller.name).to_string(),
                    callee: p.arena.symbol_name(callee.name).to_string(),
                    clause,
                    verdict,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::ContractVerdict::*;
    use super::*;

    fn verdicts(src: &str) -> Vec<(String, usize, ContractVerdict)> {
        let p = crate::parse_program(src).expect("parses");
        verify_requires_at_constant_call_sites(&p)
            .into_iter()
            .map(|o| (o.callee, o.clause, o.verdict))
            .collect()
    }

    #[test]
    fn constant_call_sites_are_proved_or_refuted() {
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
            verdicts(src),
            vec![
                ("div".into(), 0, Proved),
                ("div".into(), 1, Proved),
                ("div".into(), 0, Refuted),
                ("div".into(), 1, Proved),
                ("div".into(), 0, Proved),
                ("div".into(), 1, Refuted),
                // a variable argument is outside the bounded fragment
                ("div".into(), 0, Unknown),
                ("div".into(), 1, Unknown),
            ]
        );
    }

    #[test]
    fn traps_and_unsupported_forms_stay_unknown() {
        let src = "fn pos(a: i32) -> i32 requires(a + 1 > a) requires(a / 0 == 0) requires(a << 1 > 0) { return a; }
fn main() {
    let a = pos(2147483647);
    let b = pos(3);
    return;
}
";
        assert_eq!(
            verdicts(src),
            vec![
                // overflow traps at run time: not proved, not refuted
                ("pos".into(), 0, Unknown),
                ("pos".into(), 1, Unknown),
                ("pos".into(), 2, Unknown),
                ("pos".into(), 0, Proved),
                ("pos".into(), 1, Unknown),
                ("pos".into(), 2, Unknown),
            ]
        );
    }
}
