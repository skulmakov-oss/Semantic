//! Exhaustive collection of the callee names a function mentions (body,
//! parameter defaults and contract clauses), shared by the executable bundle
//! closure and the contract purity check (SEP-W2 / GAP-07). The matches are
//! exhaustive on purpose: a new `Expr`/`Stmt` variant fails to compile here
//! instead of silently hiding calls.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};

use crate::types::{AstArena, Expr, ExprId, Function, Stmt, StmtId};

/// Every name used in call position, user functions and builtins alike.
pub fn called_names(arena: &AstArena, func: &Function, out: &mut BTreeSet<String>) {
    visit_calls(arena, func, &mut |id| {
        if let Expr::Call(callee, _) = arena.expr(id) {
            out.insert(arena.symbol_name(*callee).to_string());
        }
    });
}

/// SEP-W4: every `Expr::Call` node a function contains (body, parameter
/// defaults and contract clauses), in source traversal order.
pub fn call_exprs(arena: &AstArena, func: &Function) -> alloc::vec::Vec<ExprId> {
    let mut out = alloc::vec::Vec::new();
    visit_calls(arena, func, &mut |id| out.push(id));
    out
}

fn visit_calls(arena: &AstArena, func: &Function, out: &mut dyn FnMut(ExprId)) {
    visit_exprs(arena, func, &mut |id| {
        if matches!(arena.expr(id), Expr::Call(..)) {
            out(id)
        }
    });
}

/// Every expression of `func` (defaults, clauses, body), pre-order.
pub(crate) fn visit_exprs(arena: &AstArena, func: &Function, out: &mut dyn FnMut(ExprId)) {
    for expr in func.param_defaults.iter().flatten() {
        calls_in_expr(arena, *expr, out);
    }
    for expr in &func.requires {
        calls_in_expr(arena, *expr, out);
    }
    for expr in &func.ensures {
        calls_in_expr(arena, *expr, out);
    }
    for expr in &func.invariants {
        calls_in_expr(arena, *expr, out);
    }
    for stmt in &func.body {
        calls_in_stmt(arena, *stmt, out);
    }
}

fn calls_in_stmt(arena: &AstArena, stmt_id: StmtId, out: &mut dyn FnMut(ExprId)) {
    match arena.stmt(stmt_id) {
        Stmt::Const { value, .. }
        | Stmt::Let { value, .. }
        | Stmt::Discard { value, .. }
        | Stmt::Assign { value, .. }
        | Stmt::AssignTuple { value, .. } => calls_in_expr(arena, *value, out),
        Stmt::Break(Some(value)) => calls_in_expr(arena, *value, out),
        Stmt::Break(None) | Stmt::Continue => {}
        Stmt::LetTuple { value, .. } | Stmt::LetRecord { value, .. } => {
            calls_in_expr(arena, *value, out);
        }
        Stmt::LetElseRecord {
            value, else_return, ..
        }
        | Stmt::LetElsePattern {
            value, else_return, ..
        }
        | Stmt::LetElseTuple {
            value, else_return, ..
        } => {
            calls_in_expr(arena, *value, out);
            if let Some(expr) = else_return {
                calls_in_expr(arena, *expr, out);
            }
        }
        Stmt::ForEach { iterable, body, .. } => {
            calls_in_expr(arena, *iterable, out);
            for stmt in body {
                calls_in_stmt(arena, *stmt, out);
            }
        }
        Stmt::ForRange { range, body, .. } => {
            calls_in_expr(arena, *range, out);
            for stmt in body {
                calls_in_stmt(arena, *stmt, out);
            }
        }
        Stmt::While { condition, body } => {
            calls_in_expr(arena, *condition, out);
            for stmt in body {
                calls_in_stmt(arena, *stmt, out);
            }
        }
        Stmt::Loop { body } => {
            for stmt in body {
                calls_in_stmt(arena, *stmt, out);
            }
        }
        Stmt::Guard {
            condition,
            else_return,
        } => {
            calls_in_expr(arena, *condition, out);
            if let Some(expr) = else_return {
                calls_in_expr(arena, *expr, out);
            }
        }
        Stmt::If {
            condition,
            then_block,
            else_block,
        } => {
            calls_in_expr(arena, *condition, out);
            for stmt in then_block {
                calls_in_stmt(arena, *stmt, out);
            }
            for stmt in else_block {
                calls_in_stmt(arena, *stmt, out);
            }
        }
        Stmt::Match {
            scrutinee,
            arms,
            default,
        } => {
            calls_in_expr(arena, *scrutinee, out);
            for arm in arms {
                if let Some(guard) = arm.guard {
                    calls_in_expr(arena, guard, out);
                }
                for stmt in &arm.block {
                    calls_in_stmt(arena, *stmt, out);
                }
            }
            for stmt in default.iter().flatten() {
                calls_in_stmt(arena, *stmt, out);
            }
        }
        Stmt::Return(expr) => {
            if let Some(expr) = expr {
                calls_in_expr(arena, *expr, out);
            }
        }
        Stmt::Expr(expr) => calls_in_expr(arena, *expr, out),
    }
}

pub(crate) fn calls_in_expr(arena: &AstArena, expr_id: ExprId, out: &mut dyn FnMut(ExprId)) {
    out(expr_id);
    match arena.expr(expr_id) {
        Expr::SequenceLiteral(sequence) => {
            for item in &sequence.items {
                calls_in_expr(arena, *item, out);
            }
        }
        Expr::Tuple(items) => {
            for item in items {
                calls_in_expr(arena, *item, out);
            }
        }
        Expr::RecordLiteral(record) => {
            for field in &record.fields {
                calls_in_expr(arena, field.value, out);
            }
        }
        Expr::RecordField(record) => {
            calls_in_expr(arena, record.base, out);
        }
        Expr::SequenceIndex(index) => {
            calls_in_expr(arena, index.base, out);
            calls_in_expr(arena, index.index, out);
        }
        Expr::Closure(closure) => {
            calls_in_expr(arena, closure.body, out);
        }
        Expr::RecordUpdate(update) => {
            calls_in_expr(arena, update.base, out);
            for field in &update.fields {
                calls_in_expr(arena, field.value, out);
            }
        }
        Expr::AdtCtor(ctor) => {
            for payload in &ctor.payload {
                calls_in_expr(arena, *payload, out);
            }
        }
        Expr::Call(_, args) => {
            for arg in args {
                calls_in_expr(arena, arg.value, out);
            }
        }
        Expr::Unary(_, inner) => calls_in_expr(arena, *inner, out),
        Expr::Binary(left, _, right) => {
            calls_in_expr(arena, *left, out);
            calls_in_expr(arena, *right, out);
        }
        Expr::Range(range) => {
            calls_in_expr(arena, range.start, out);
            calls_in_expr(arena, range.end, out);
        }
        Expr::Block(block) => {
            for stmt in &block.statements {
                calls_in_stmt(arena, *stmt, out);
            }
            calls_in_expr(arena, block.tail, out);
        }
        Expr::If(expr) => {
            calls_in_expr(arena, expr.condition, out);
            calls_in_block(arena, &expr.then_block, out);
            calls_in_block(arena, &expr.else_block, out);
        }
        Expr::IfLet(expr) => {
            calls_in_expr(arena, expr.value, out);
            calls_in_block(arena, &expr.then_block, out);
            calls_in_block(arena, &expr.else_block, out);
        }
        Expr::Match(expr) => {
            calls_in_expr(arena, expr.scrutinee, out);
            for arm in &expr.arms {
                if let Some(guard) = arm.guard {
                    calls_in_expr(arena, guard, out);
                }
                calls_in_block(arena, &arm.block, out);
            }
            if let Some(default) = &expr.default {
                calls_in_block(arena, default, out);
            }
        }
        Expr::Loop(loop_expr) => {
            for stmt in &loop_expr.body {
                calls_in_stmt(arena, *stmt, out);
            }
        }
        Expr::QuadLiteral(_)
        | Expr::BoolLiteral(_)
        | Expr::TextLiteral(_)
        | Expr::NumericLiteral(_)
        | Expr::Var(_) => {}
    }
}

fn calls_in_block(arena: &AstArena, block: &crate::types::BlockExpr, out: &mut dyn FnMut(ExprId)) {
    for stmt in &block.statements {
        calls_in_stmt(arena, *stmt, out);
    }
    calls_in_expr(arena, block.tail, out);
}
