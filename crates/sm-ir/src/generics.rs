use crate::semcode_decode::MAX_STRING_LEN;
use sm_front::types::substitute_generic_type;
use sm_front::{
    resolve_symbol_name, substitute_type_variables, validate_generic_argument, AdtDecl, AstArena,
    ExprId, FnSig, FnTable, FrontendError, InferredGenericCall, Program, SequenceCollectionFamily,
    SymbolId, Type,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

const MAX_INSTANCES: usize = 64;
pub(super) const MAX_INSTANCE_INSTRUCTIONS: usize = 65_536;

type Substitution = BTreeMap<SymbolId, Type>;
type CallSites = BTreeMap<ExprId, InferredGenericCall>;
/// NRF-6B: the generic record and enum instances lowered so far, by SemCode
/// name, with their declaration.
pub(super) type NominalInstances = BTreeMap<String, SymbolId>;

pub(super) struct Instance {
    pub function: SymbolId,
    pub symbol: String,
    pub substitution: Substitution,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct GenericContext<'a> {
    pub calls: Option<&'a CallSites>,
    pub substitution: Option<&'a Substitution>,
    pub nominals: Option<&'a RefCell<NominalInstances>>,
}

impl GenericContext<'_> {
    /// `ty` with the current instance's type parameter substituted.
    pub fn concrete(&self, ty: &Type, arena: &AstArena) -> Result<Type, FrontendError> {
        match self.substitution {
            Some(substitution) => substitute_generic_type(ty, substitution, arena),
            None => Ok(ty.clone()),
        }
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
        let argument = specialize_argument(site, self.substitution, arena)?;
        let symbol = instance_symbol(name, &argument, arena, expr)?;
        let substitution = substitution_for(&signature, argument);
        for parameter in &mut signature.params {
            *parameter = substitute_generic_type(parameter, &substitution, arena)?;
        }
        signature.ret = substitute_generic_type(&signature.ret, &substitution, arena)?;
        Ok((symbol, signature))
    }

    /// NRF-6B: the checked instance type of the generic record literal or
    /// enum constructor `expr` of `base`, concrete in the current instance.
    pub fn construction_type(
        &self,
        expr: ExprId,
        base: SymbolId,
        arena: &AstArena,
    ) -> Result<Type, FrontendError> {
        let site = self
            .calls
            .and_then(|calls| calls.get(&expr))
            .filter(|site| site.callee == base)
            .ok_or_else(|| {
                diagnostic(
                    arena,
                    expr,
                    "generic construction has no checked type argument".into(),
                )
            })?;
        Ok(Type::Applied(
            base,
            Box::new(specialize_argument(site, self.substitution, arena)?),
        ))
    }

    /// NRF-6B: the SemCode name of a record or enum type. A generic instance
    /// is the concrete nominal `__generic::<Name>::<argument>` and is recorded.
    pub fn nominal_name(&self, ty: &Type, arena: &AstArena) -> Result<String, FrontendError> {
        let (base, argument) = ty.nominal_parts().ok_or_else(|| FrontendError {
            detail: None,
            pos: 0,
            message: format!("expected a record or enum type in lowering, got {ty:?}"),
        })?;
        let name = resolve_symbol_name(arena, base)?;
        let Some(argument) = argument else {
            return Ok(name.to_string());
        };
        let mut symbol = format!("__generic::{name}::");
        validate_generic_argument(argument)
            .and_then(|()| encode_type(argument, arena, &mut symbol))
            .map_err(|reason| FrontendError {
                detail: None,
                pos: 0,
                message: format!("invalid type argument for generic type '{name}': {reason}"),
            })?;
        if symbol.len() > MAX_STRING_LEN {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "symbol for generic type '{name}' exceeds {MAX_STRING_LEN} UTF-8 bytes"
                ),
            });
        }
        if let Some(nominals) = self.nominals {
            nominals.borrow_mut().insert(symbol.clone(), base);
        }
        Ok(symbol)
    }
}

/// NRF-6B: declares each lowered generic enum instance as the concrete enum
/// it denotes, so the program's enum declarations stay the only ADT
/// descriptor authority. Descriptors need only names and payload arities.
pub(super) fn declare_enum_instances(program: &mut Program, nominals: &NominalInstances) {
    let instances: Vec<AdtDecl> = nominals
        .iter()
        .filter_map(|(name, base)| {
            let adt = program.adts.iter().find(|adt| adt.name == *base)?;
            Some((name, adt.variants.clone()))
        })
        .map(|(name, variants)| AdtDecl {
            name: program.arena.intern_symbol(name),
            type_params: Vec::new(),
            variants,
        })
        .collect();
    // The generic declarations themselves have no descriptor.
    program.adts.retain(|adt| adt.type_params.is_empty());
    program.adts.extend(instances);
}

fn specialize_argument(
    site: &InferredGenericCall,
    outer: Option<&Substitution>,
    arena: &AstArena,
) -> Result<Type, FrontendError> {
    match outer {
        Some(substitution) => substitute_generic_type(&site.type_argument, substitution, arena),
        None => Ok(site.type_argument.clone()),
    }
}

fn substitution_for(signature: &FnSig, argument: Type) -> Substitution {
    // The checked function table admits exactly one type parameter on a template.
    BTreeMap::from([(signature.type_params[0], argument)])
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
        if let [parameter] = function.type_params.as_slice() {
            let signature = &signatures[&function.name];
            let probe = BTreeMap::from([(*parameter, Type::Bool)]);
            if !signature
                .params
                .iter()
                .any(|ty| substitute_type_variables(ty, &probe) != *ty)
            {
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
    // Generic record literals and enum constructors share the checked site map;
    // they instantiate nominal types, not functions.
    for (&expr, site) in calls
        .iter()
        .filter(|(_, site)| signatures.contains_key(&site.callee))
    {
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
            let argument = specialize_argument(site, outer, self.arena)?;
            let symbol = instance_symbol(site.callee, &argument, self.arena, expr)?;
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
            let substitution = substitution_for(&self.signatures[&site.callee], argument);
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
    argument: &Type,
    arena: &AstArena,
    expr: ExprId,
) -> Result<String, FrontendError> {
    let name = resolve_symbol_name(arena, function)?;
    // Colon and parentheses cannot occur in a source function or record name.
    let mut symbol = format!("__generic::{name}::");
    validate_generic_argument(argument)
        .and_then(|()| encode_type(argument, arena, &mut symbol))
        .map_err(|reason| {
            diagnostic(
                arena,
                expr,
                format!("invalid executable type argument for generic function '{name}': {reason}"),
            )
        })?;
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
        Type::Bool => "bool",
        Type::Quad => "quad",
        Type::Text => "text",
        Type::Record(id) => {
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
        Type::Applied(base, argument) => {
            name.push_str("applied(");
            name.push_str(
                arena
                    .try_symbol_name(*base)
                    .ok_or("unresolved generic nominal")?,
            );
            name.push(',');
            encode_type(argument, arena, name)?;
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
