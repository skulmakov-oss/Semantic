use crate::semcode_decode::MAX_STRING_LEN;
use sm_front::{
    resolve_symbol_name, substitute_type_variables, validate_generic_argument, AstArena, ExprId,
    FnSig, FnTable, FrontendError, InferredGenericCall, Program, SequenceCollectionFamily,
    SymbolId, Type,
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_INSTANCES: usize = 64;
pub(super) const MAX_INSTANCE_INSTRUCTIONS: usize = 65_536;

type Substitution = BTreeMap<SymbolId, Type>;
type CallSites = BTreeMap<ExprId, InferredGenericCall>;

pub(super) struct Instance {
    pub function: SymbolId,
    pub symbol: String,
    pub substitution: Substitution,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct GenericContext<'a> {
    pub calls: Option<&'a CallSites>,
    pub substitution: Option<&'a Substitution>,
    /// SEP-W4: checked nominal instance of each generic record literal /
    /// enum constructor (symbolic inside a template body).
    pub nominals: Option<&'a BTreeMap<ExprId, Type>>,
}

impl GenericContext<'_> {
    /// SEP-W4: the concrete nominal instance `expr` builds, if it is a literal
    /// or constructor of a generic template.
    pub fn nominal_type(&self, expr: ExprId) -> Option<Type> {
        let ty = self.nominals?.get(&expr)?;
        Some(match self.substitution {
            Some(substitution) => substitute_type_variables(ty, substitution),
            None => ty.clone(),
        })
    }

    pub fn call_signature(
        &self,
        expr: ExprId,
        name: SymbolId,
        mut signature: FnSig,
        arena: &AstArena,
    ) -> Result<(String, FnSig), FrontendError> {
        if signature.type_params.is_empty() {
            return Ok((resolve_symbol_name(arena, name)?.to_string(), signature));
        }
        let site = self
            .calls
            .and_then(|calls| calls.get(&expr))
            .filter(|site| site.callee == name)
            .ok_or_else(|| {
                diagnostic(
                    arena,
                    expr,
                    "generic call has no checked type argument".into(),
                )
            })?;
        let arguments = specialize_arguments(site, self.substitution);
        let symbol = instance_symbol(name, &arguments, arena, expr)?;
        let substitution = substitution_for(&signature, arguments, arena);
        for parameter in &mut signature.params {
            *parameter = substitute_type_variables(parameter, &substitution);
        }
        signature.ret = substitute_type_variables(&signature.ret, &substitution);
        Ok((symbol, signature))
    }
}

fn specialize_arguments(site: &InferredGenericCall, outer: Option<&Substitution>) -> Vec<Type> {
    site.type_arguments
        .iter()
        .map(|argument| match outer {
            Some(substitution) => substitute_type_variables(argument, substitution),
            None => argument.clone(),
        })
        .collect()
}

fn substitution_for(signature: &FnSig, arguments: Vec<Type>, arena: &AstArena) -> Substitution {
    // SEP-EVO-W1-E2: one or two type parameters, in declaration order; the
    // checker recorded exactly one argument per parameter.
    let mut substitution = signature
        .type_params
        .iter()
        .copied()
        .zip(arguments)
        .collect();
    // SEP-W4: applications of the parameters map to their concrete instances.
    sm_front::nominal_generics::close_nominal_substitution(&mut substitution, arena);
    substitution
}

fn diagnostic(arena: &AstArena, expr: ExprId, message: String) -> FrontendError {
    FrontendError {
        detail: None,
        pos: arena.expr_anchor(expr).unwrap_or(0),
        message,
    }
}

pub(super) fn plan_instances(
    program: &Program,
    signatures: &FnTable,
    calls: &CallSites,
) -> Result<Vec<Instance>, FrontendError> {
    for function in &program.functions {
        // Every type parameter must be constrained by some parameter type.
        for parameter in &function.type_params {
            let signature = &signatures[&function.name];
            if !signature.params.iter().any(|ty| {
                sm_front::nominal_generics::mentions_type_param(ty, *parameter, &program.arena)
            }) {
                let name = resolve_symbol_name(&program.arena, function.name)?;
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "generic function '{name}' cannot be specialized because no parameter type constrains its type parameter"
                    ),
                });
            }
        }
    }
    let mut dependencies = BTreeMap::<_, Vec<_>>::new();
    for (&expr, site) in calls {
        dependencies
            .entry(site.caller_template)
            .or_default()
            .push((expr, site));
    }
    let planner = Planner {
        arena: &program.arena,
        signatures,
        dependencies,
    };
    let mut state = InstanceState::default();
    planner.visit_calls(None, None, &mut state)?;
    Ok(state.instances)
}

struct Planner<'a> {
    arena: &'a AstArena,
    signatures: &'a FnTable,
    dependencies: BTreeMap<Option<SymbolId>, Vec<(ExprId, &'a InferredGenericCall)>>,
}

#[derive(Default)]
struct InstanceState {
    active: Vec<SymbolId>,
    names: BTreeSet<String>,
    instances: Vec<Instance>,
}

impl Planner<'_> {
    fn visit_calls(
        &self,
        caller: Option<SymbolId>,
        outer: Option<&Substitution>,
        state: &mut InstanceState,
    ) -> Result<(), FrontendError> {
        let Some(calls) = self.dependencies.get(&caller) else {
            return Ok(());
        };
        for &(expr, site) in calls {
            if state.active.contains(&site.callee) {
                let name = resolve_symbol_name(self.arena, site.callee)?;
                return Err(diagnostic(
                    self.arena,
                    expr,
                    format!(
                        "recursive executable generic expansion through '{name}' is not supported"
                    ),
                ));
            }
            let arguments = specialize_arguments(site, outer);
            let symbol = instance_symbol(site.callee, &arguments, self.arena, expr)?;
            if !state.names.insert(symbol.clone()) {
                continue;
            }
            if state.instances.len() == MAX_INSTANCES {
                return Err(diagnostic(
                    self.arena,
                    expr,
                    format!(
                    "executable generic specialization limit of {MAX_INSTANCES} instances exceeded"
                ),
                ));
            }
            let substitution =
                substitution_for(&self.signatures[&site.callee], arguments, self.arena);
            state.instances.push(Instance {
                function: site.callee,
                symbol,
                substitution: substitution.clone(),
            });
            state.active.push(site.callee);
            self.visit_calls(Some(site.callee), Some(&substitution), state)?;
            state.active.pop();
        }
        Ok(())
    }
}

fn instance_symbol(
    function: SymbolId,
    arguments: &[Type],
    arena: &AstArena,
    expr: ExprId,
) -> Result<String, FrontendError> {
    let name = resolve_symbol_name(arena, function)?;
    // Colon and parentheses cannot occur in a source function or record name.
    // SEP-EVO-W1-E2: a second argument follows a top-level ','; a single
    // argument never contains a top-level ',', so one-parameter names are
    // unchanged and two-parameter names cannot collide with them.
    let mut symbol = format!("__generic::{name}::");
    for (index, argument) in arguments.iter().enumerate() {
        if index > 0 {
            symbol.push(',');
        }
        validate_generic_argument(argument)
            .and_then(|()| encode_type(argument, arena, &mut symbol))
            .map_err(|reason| {
                diagnostic(
                    arena,
                    expr,
                    format!(
                        "invalid executable type argument for generic function '{name}': {reason}"
                    ),
                )
            })?;
    }
    if symbol.len() > MAX_STRING_LEN {
        return Err(diagnostic(
            arena,
            expr,
            format!("symbol for generic function '{name}' exceeds {MAX_STRING_LEN} UTF-8 bytes"),
        ));
    }
    Ok(symbol)
}

fn encode_type(ty: &Type, arena: &AstArena, name: &mut String) -> Result<(), &'static str> {
    let atom = match ty {
        Type::I32 => "i32",
        Type::U32 => "u32",
        Type::Int(kind) => kind.name(),
        Type::Bool => "bool",
        Type::Quad => "quad",
        Type::Text => "text",
        Type::Record(id) | Type::Adt(id) => {
            name.push_str("record(");
            let label = arena
                .try_symbol_name(*id)
                .ok_or("unresolved nominal record")?;
            if label.len() > MAX_STRING_LEN {
                return Err("nominal record name exceeds the SemCode symbol limit");
            }
            name.push_str(label);
            ")"
        }
        Type::Sequence(sequence)
            if sequence.family == SequenceCollectionFamily::OrderedSequence =>
        {
            name.push_str("sequence(");
            encode_type(&sequence.item, arena, name)?;
            ")"
        }
        Type::Option(item) => {
            name.push_str("option(");
            encode_type(item, arena, name)?;
            ")"
        }
        Type::Result(ok, err) => {
            name.push_str("result(");
            encode_type(ok, arena, name)?;
            name.push(',');
            encode_type(err, arena, name)?;
            ")"
        }
        Type::Tuple(items) => {
            name.push_str("tuple(");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    name.push(',');
                }
                encode_type(item, arena, name)?;
            }
            ")"
        }
        _ => return Err("type argument is not concrete"),
    };
    name.push_str(atom);
    Ok(())
}
