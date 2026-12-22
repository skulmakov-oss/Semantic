//! SEP-W4 generic nominal types: materialization of applied record/enum
//! types (`Pair<i32, text>`) as ordinary nominal declarations.
//!
//! Every application is interned as its own symbol (see
//! [`AstArena::register_nominal_app`]). Materialization appends, for each
//! application, a copy of the template declaration with the template's
//! parameters substituted and the application symbol as its name. A symbolic
//! application (one that mentions a type variable, e.g. `Pair<?A>` inside a
//! generic function) is materialized the same way and keeps the type variables
//! it mentions as its own `type_params`. Instances that only become known
//! through generic-function inference are requested by
//! [`close_nominal_substitution`] and created by [`instantiate_program`].

use crate::typecheck::substitute_type_variables;
use crate::types::{
    AdtDecl, AdtVariant, AstArena, ClosureType, FrontendError, MapType, Program, RecordDecl,
    RecordField, SequenceType, SymbolId, Type,
};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::vec::Vec;

/// Upper bound on materialized instances (concrete and symbolic) per program.
pub const MAX_NOMINAL_INSTANCES: usize = 256;
const MAX_INSTANTIATION_ROUNDS: usize = 64;

/// A declaration with type parameters whose name is not an application: the
/// template `record Pair<A, B>` itself, which is never a value type.
pub fn is_nominal_template(arena: &AstArena, name: SymbolId, type_params: &[SymbolId]) -> bool {
    !type_params.is_empty() && arena.nominal_app(name).is_none()
}

/// The template symbol of an instance, or `name` itself.
pub fn nominal_base(arena: &AstArena, name: SymbolId) -> SymbolId {
    arena.nominal_app(name).map_or(name, |app| app.base)
}

fn type_vars_in(ty: &Type, out: &mut Vec<SymbolId>) {
    match ty {
        Type::TypeVar(id) => {
            if !out.contains(id) {
                out.push(*id);
            }
        }
        Type::Tuple(items) => items.iter().for_each(|t| type_vars_in(t, out)),
        Type::Sequence(s) => type_vars_in(&s.item, out),
        Type::Map(m) => {
            type_vars_in(&m.key, out);
            type_vars_in(&m.val, out);
        }
        Type::Closure(c) => {
            type_vars_in(&c.param, out);
            type_vars_in(&c.ret, out);
        }
        Type::Measured(b, _) | Type::Option(b) => type_vars_in(b, out),
        Type::Result(a, b) => {
            type_vars_in(a, out);
            type_vars_in(b, out);
        }
        _ => {}
    }
}

/// Substitutes template parameters in a declared type, interning (and
/// registering) every nested application it rewrites.
pub fn instantiate_type(ty: &Type, subst: &BTreeMap<SymbolId, Type>, arena: &mut AstArena) -> Type {
    match ty {
        Type::TypeVar(id) => subst.get(id).cloned().unwrap_or_else(|| ty.clone()),
        Type::Record(id) | Type::Adt(id) => {
            let Some(app) = arena.nominal_app(*id).cloned() else {
                return ty.clone();
            };
            let args: Vec<Type> = app
                .args
                .iter()
                .map(|arg| instantiate_type(arg, subst, arena))
                .collect();
            if args == app.args {
                return ty.clone();
            }
            let new = arena.register_nominal_app(app.base, args);
            if matches!(ty, Type::Adt(_)) {
                Type::Adt(new)
            } else {
                Type::Record(new)
            }
        }
        Type::Tuple(items) => Type::Tuple(
            items
                .iter()
                .map(|t| instantiate_type(t, subst, arena))
                .collect(),
        ),
        Type::Sequence(s) => Type::Sequence(SequenceType {
            family: s.family,
            item: Box::new(instantiate_type(&s.item, subst, arena)),
        }),
        Type::Map(m) => Type::Map(MapType {
            key: Box::new(instantiate_type(&m.key, subst, arena)),
            val: Box::new(instantiate_type(&m.val, subst, arena)),
        }),
        Type::Closure(c) => Type::Closure(ClosureType {
            family: c.family,
            capture: c.capture,
            param: Box::new(instantiate_type(&c.param, subst, arena)),
            ret: Box::new(instantiate_type(&c.ret, subst, arena)),
        }),
        Type::Measured(b, unit) => {
            Type::Measured(Box::new(instantiate_type(b, subst, arena)), *unit)
        }
        Type::Option(b) => Type::Option(Box::new(instantiate_type(b, subst, arena))),
        Type::Result(a, b) => Type::Result(
            Box::new(instantiate_type(a, subst, arena)),
            Box::new(instantiate_type(b, subst, arena)),
        ),
        _ => ty.clone(),
    }
}

/// Appends a declaration for every registered application that has none yet.
/// An application whose base is not a generic template of matching arity is
/// left alone: canonicalization reports it at its use.
pub fn materialize_nominal_instances(program: &mut Program) -> Result<(), FrontendError> {
    let mut done: BTreeSet<SymbolId> = program
        .records
        .iter()
        .map(|r| r.name)
        .chain(program.adts.iter().map(|a| a.name))
        .collect();
    loop {
        let pending: Vec<(SymbolId, SymbolId, Vec<Type>)> = program
            .arena
            .nominal_apps()
            .filter(|(id, _)| !done.contains(id))
            .map(|(id, app)| (id, app.base, app.args.clone()))
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        for (id, base, args) in pending {
            done.insert(id);
            let instances = program
                .arena
                .nominal_apps()
                .filter(|(_, app)| app.is_enum.is_some())
                .count();
            let record = program
                .records
                .iter()
                .find(|r| {
                    r.name == base && is_nominal_template(&program.arena, r.name, &r.type_params)
                })
                .cloned();
            let adt = program
                .adts
                .iter()
                .find(|a| {
                    a.name == base && is_nominal_template(&program.arena, a.name, &a.type_params)
                })
                .cloned();
            let params = match (&record, &adt) {
                (Some(r), None) => r.type_params.clone(),
                (None, Some(a)) => a.type_params.clone(),
                _ => continue,
            };
            if params.len() != args.len() {
                continue;
            }
            if instances >= MAX_NOMINAL_INSTANCES {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "generic type instantiation exceeds {MAX_NOMINAL_INSTANCES} nominal instances \
                         (while instantiating generic type '{}'); a type whose fields grow its own type \
                         arguments has no finite layout",
                        program.arena.symbol_name(base)
                    ),
                });
            }
            let subst: BTreeMap<SymbolId, Type> =
                params.iter().copied().zip(args.iter().cloned()).collect();
            let mut own_params = Vec::new();
            args.iter().for_each(|a| type_vars_in(a, &mut own_params));
            if let Some(r) = record {
                let fields = r
                    .fields
                    .iter()
                    .map(|f| RecordField {
                        name: f.name,
                        ty: instantiate_type(&f.ty, &subst, &mut program.arena),
                    })
                    .collect();
                program.arena.set_nominal_app_kind(id, false);
                program.records.push(RecordDecl {
                    name: id,
                    type_params: own_params,
                    fields,
                });
            } else if let Some(a) = adt {
                let variants = a
                    .variants
                    .iter()
                    .map(|v| AdtVariant {
                        name: v.name,
                        payload: v
                            .payload
                            .iter()
                            .map(|t| instantiate_type(t, &subst, &mut program.arena))
                            .collect(),
                    })
                    .collect();
                program.arena.set_nominal_app_kind(id, true);
                program.adts.push(AdtDecl {
                    name: id,
                    type_params: own_params,
                    variants,
                });
            }
        }
    }
}

/// Extends a type-parameter substitution with the application symbols it
/// rewrites: `Pair<?A>` maps to `Pair<i32>` under `A := i32`. A rewritten
/// application with no materialized instance is recorded on the arena as
/// missing (see [`instantiate_program`]) and left unmapped.
pub fn close_nominal_substitution(subst: &mut BTreeMap<SymbolId, Type>, arena: &AstArena) {
    if subst.is_empty() {
        return;
    }
    // Applications are interned inner-first, so ascending symbol order maps a
    // nested application before any application containing it.
    for (id, app) in arena.nominal_apps() {
        if !app.is_symbolic() || subst.contains_key(&id) {
            continue;
        }
        let args: Vec<Type> = app
            .args
            .iter()
            .map(|a| substitute_type_variables(a, subst))
            .collect();
        if args == app.args {
            continue;
        }
        match arena.lookup_nominal_app(app.base, &args) {
            Some(target) => {
                subst.insert(id, Type::Record(target));
            }
            None => arena.note_missing_nominal(app.base, args),
        }
    }
}

/// Runs `check` until it requests no further instances: each round
/// materializes what the previous round found missing. Returns the final
/// round's outcome.
pub fn instantiate_program<T>(
    program: &mut Program,
    mut check: impl FnMut(&Program) -> Result<T, FrontendError>,
) -> Result<T, FrontendError> {
    for _ in 0..MAX_INSTANTIATION_ROUNDS {
        materialize_nominal_instances(program)?;
        let _ = program.arena.take_missing_nominals();
        let outcome = check(program);
        let missing = program.arena.take_missing_nominals();
        let mut new = false;
        for (base, args) in missing {
            if program.arena.lookup_nominal_app(base, &args).is_none() {
                program.arena.register_nominal_app(base, args);
                new = true;
            }
        }
        if !new {
            return outcome;
        }
    }
    Err(FrontendError {
        detail: None,
        pos: 0,
        message: format!(
            "generic type instantiation did not converge within {MAX_INSTANTIATION_ROUNDS} rounds"
        ),
    })
}

/// Whether `ty` mentions type variable `param`, including inside the
/// arguments of a nominal application.
pub fn mentions_type_param(ty: &Type, param: SymbolId, arena: &AstArena) -> bool {
    match ty {
        Type::TypeVar(id) => *id == param,
        Type::Record(id) | Type::Adt(id) => arena.nominal_app(*id).is_some_and(|app| {
            app.args
                .iter()
                .any(|a| mentions_type_param(a, param, arena))
        }),
        Type::Tuple(items) => items.iter().any(|t| mentions_type_param(t, param, arena)),
        Type::Sequence(s) => mentions_type_param(&s.item, param, arena),
        Type::Map(m) => {
            mentions_type_param(&m.key, param, arena) || mentions_type_param(&m.val, param, arena)
        }
        Type::Closure(c) => {
            mentions_type_param(&c.param, param, arena) || mentions_type_param(&c.ret, param, arena)
        }
        Type::Measured(b, _) | Type::Option(b) => mentions_type_param(b, param, arena),
        Type::Result(a, b) => {
            mentions_type_param(a, param, arena) || mentions_type_param(b, param, arena)
        }
        _ => false,
    }
}

/// Whether the program uses generic nominal types at all.
pub fn program_has_generic_nominals(program: &Program) -> bool {
    program.arena.nominal_apps().next().is_some()
        || program.records.iter().any(|r| !r.type_params.is_empty())
        || program.adts.iter().any(|a| !a.type_params.is_empty())
}
