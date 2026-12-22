//! SEP-W5R / GAP-07: contract proof calculus `scp-2`.
//!
//! Normative description: `docs/spec/static_contracts_v2.md`. Obligations are
//! the `ASSERT` sites of the exact compiled artifact (every run-time check the
//! compiler emits is one). Verdicts come from deterministic execution of that
//! artifact in the trusted VM under a fixed execution profile:
//!
//! * scope `program`: the unique execution of a parameterless `main`
//!   (no host input is available, so any read of host input makes the
//!   verdict `unknown`);
//! * scope `fn F`: every admissible argument point of `F`, enumerated
//!   over a finite domain and filtered through `F`'s own `requires`.
//!
//! The checker (`check_certificate`) is written separately from the prover. It
//! shares only the compiler (for artifact identity), the domain box and the VM.

use std::collections::{BTreeMap, BTreeSet};

mod construct;

use crate::contract_symbolic::{
    can_induct, candidate_variants_with_hints, decls, decls_ir, default_args, edge_grid, explore,
    explore_reusing, param_types, parse_witness, render_args, CheckerOracle, ProverOracle,
    SymLimits,
};

use sm_front::contract_static::{finite_param_points, ParamPoint};
use sm_front::types::{Function, Program};
use sm_ir::{
    compile_program_to_semcode_and_ir, AssertOrigin, CompileProfile, IrFunction, IrInstr, OptLevel,
};
use sm_runtime_core::{ExecutionConfig, ExecutionContext, RuntimeTrap};
use sm_verify::verify_semcode_token_with_quotas;
use sm_vm::{
    run_verified_function_semcode_observing_asserts, semcode_assert_sites, AssertObservation,
    QuadVal, RuntimeError, Value, WideInt,
};

pub(crate) const CALCULUS: &str = "scp-2";
pub(crate) const PROOF_HEADER: &str = "SEMANTIC-CONTRACT-PROOF/2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Proved,
    Refuted,
    Unknown,
}

impl Verdict {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Proved => "proved",
            Self::Refuted => "refuted",
            Self::Unknown => "unknown",
        }
    }
}

/// One `ASSERT` of the artifact.
#[derive(Debug, Clone)]
pub(crate) struct Site {
    pub function: String,
    pub pc: usize,
    /// `None` when lowering and the artifact disagree on the function's
    /// assert count (then no attribution is claimed).
    pub origin: Option<AssertOrigin>,
    /// Byte offset of the construct in the bundled source (best effort).
    pub anchor: Option<usize>,
}

impl Site {
    pub(crate) fn kind(&self) -> &'static str {
        self.origin.map_or("unattributed", AssertOrigin::kind)
    }
    fn line(&self, index: usize) -> String {
        let clause = self
            .origin
            .and_then(AssertOrigin::clause)
            .map_or("-".to_string(), |c| c.to_string());
        format!(
            "s\t{index}\t{}\t{}\t{}\t{clause}",
            self.function,
            self.pc,
            self.kind()
        )
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Finding {
    /// `program` or `fn <name>`.
    pub scope: String,
    pub site: usize,
    pub verdict: Verdict,
    pub method: &'static str,
    /// The arguments of a function-scope counterexample, rendered.
    pub witness: Option<String>,
    pub detail: String,
}

impl Finding {
    fn line(&self) -> String {
        format!(
            "p\t{}\t{}\t{}\t{}\t{}\t{}",
            self.scope,
            self.site,
            self.verdict.as_str(),
            self.method,
            self.witness.as_deref().unwrap_or("-"),
            self.detail.replace(['\t', '\n'], " ")
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    /// Most argument points enumerated per function scope.
    pub max_points: u64,
    /// Most VM Steps spent over all points of one function scope.
    pub max_steps: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_points: 65_536,
            max_steps: 200_000_000,
        }
    }
}

pub(crate) struct Analysis {
    pub config: ExecutionConfig,
    /// Per scope, the oracle log of a `sym-sat` exploration (RUP proofs).
    pub sym_proofs: BTreeMap<String, String>,
    pub source: String,
    pub artifact: Vec<u8>,
    pub opt: OptLevel,
    pub limits: Limits,
    pub sites: Vec<Site>,
    pub findings: Vec<Finding>,
}

/// The verified-local profile of `smc run-smc`, optionally with an explicit
/// Step quota and a versioned cost model (the proof is about executions under
/// exactly this profile; SEP-W5S: the cost model is part of the certified
/// profile line, so a v3 claim never transfers to legacy-v1 runs or back).
pub(crate) fn exec_config(
    max_steps: Option<usize>,
    cost_model: sm_runtime_core::CostModel,
) -> ExecutionConfig {
    let mut c = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
    if let Some(n) = max_steps {
        c.quotas.max_steps = n;
    }
    c.cost_model = cost_model;
    c
}

/// One edge-grid point: argument values and the failing clause (if any).
type GridPoint = (Vec<Value>, Option<(String, usize)>);

fn profile_line(c: &ExecutionConfig) -> String {
    let q = &c.quotas;
    format!(
        "exec context=verified-local max_steps={} max_calls={} max_stack_depth={} max_frames={} max_effect_calls={} cost_model={}",
        q.max_steps, q.max_calls, q.max_stack_depth, q.max_frames, q.max_effect_calls, c.cost_model.name()
    )
}

fn opt_name(opt: OptLevel) -> &'static str {
    match opt {
        OptLevel::O0 => "O0",
        _ => "O1",
    }
}

/// Compiles `source` exactly as `smc compile` does and lists its sites.
/// The artifact bytes, its sites and the IR they were emitted from.
type Compiled = (Vec<u8>, Vec<Site>, Vec<IrFunction>);

fn compile_sites(source: &str, opt: OptLevel) -> Result<Compiled, String> {
    let (bytes, ir) = compile_program_to_semcode_and_ir(source, CompileProfile::RustLike, opt)
        .map_err(|e| e.to_string())?;
    let origins: Vec<(String, Vec<AssertOrigin>)> = ir
        .iter()
        .map(|f| {
            let list = f
                .instrs
                .iter()
                .filter_map(|i| match i {
                    IrInstr::Assert { origin, .. } => Some(*origin),
                    _ => None,
                })
                .collect();
            (f.name.clone(), list)
        })
        .collect();
    let raw = semcode_assert_sites(&bytes).map_err(|e| e.to_string())?;
    let by_fn: BTreeMap<&str, &Vec<AssertOrigin>> =
        origins.iter().map(|(n, o)| (n.as_str(), o)).collect();
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for (f, _) in &raw {
        *count.entry(f.as_str()).or_insert(0) += 1;
    }
    let mut ordinal: BTreeMap<String, usize> = BTreeMap::new();
    let mut sites = Vec::with_capacity(raw.len());
    for (function, pc) in &raw {
        let k = ordinal.entry(function.clone()).or_insert(0);
        let origin = by_fn
            .get(function.as_str())
            .filter(|o| o.len() == count[function.as_str()])
            .map(|o| o[*k]);
        *k += 1;
        sites.push(Site {
            function: function.clone(),
            pc: *pc,
            origin,
            anchor: None,
        });
    }
    attribute(source, &mut sites);
    Ok((bytes, sites, ir))
}

/// Runs `analysis` of `source` (the bundled, effective source).
pub(crate) fn analyze(
    source: &str,
    program: &Program,
    opt: OptLevel,
    limits: Limits,
    config: ExecutionConfig,
) -> Result<Analysis, String> {
    let (artifact, sites, ir) = compile_sites(source, opt)?;
    let mut findings = Vec::new();
    let mut sym_proofs = BTreeMap::new();
    if let Some(main) = find_fn(program, "main") {
        if main.params.is_empty() {
            program_scope(&artifact, &sites, config, &mut findings)?;
        }
    }
    for f in &program.functions {
        let name = program.arena.symbol_name(f.name).to_string();
        if name == "main" || f.params.is_empty() || !f.type_params.is_empty() {
            continue;
        }
        if !sites.iter().any(|s| s.function == name && !is_requires(s)) {
            continue;
        }
        let ctx = ScopeCtx {
            program,
            artifact: &artifact,
            sites: &sites,
            ir: &ir,
            config,
        };
        function_scope(&ctx, f, &name, limits, &mut findings, &mut sym_proofs)?;
        if f.params
            .iter()
            .any(|(_, t)| matches!(t, sm_front::types::Type::Closure(_)))
        {
            construct::search(&ctx, source, opt, &name, limits, &mut findings);
        }
    }
    // SEP-W5 S11 / RO-07-1: helper ensures reuse (method `sym-ens`), after
    // every scope has its own verdicts.
    let reuse = reusable_contracts(
        &sites,
        findings.iter().map(|f| {
            // An enumeration proof counts only if no point stopped by quota.
            let complete = f.method != "eval-enum" || !f.detail.contains("stopped by quota");
            (
                f.scope.as_str(),
                f.site,
                f.verdict.as_str(),
                f.method,
                complete,
            )
        }),
    );
    if !reuse.is_empty() {
        let ctx = ScopeCtx {
            program,
            artifact: &artifact,
            sites: &sites,
            ir: &ir,
            config,
        };
        for f in &program.functions {
            let name = program.arena.symbol_name(f.name).to_string();
            let scope = format!("fn {name}");
            // ponytail: direct calls only; a contract reached through an
            // inlined helper is not tried.
            let calls = ir.iter().find(|g| g.name == name).is_some_and(|g| {
                g.instrs.iter().any(
                    |i| matches!(i, IrInstr::Call { name: c, .. } if *c != name && reuse.contains(c)),
                )
            });
            if calls
                && findings.iter().any(|x| {
                    x.scope == scope
                        && x.verdict == Verdict::Unknown
                        && SYM_BASE.contains(&x.method)
                })
            {
                ens_scope(&ctx, &name, &reuse, &mut findings, &mut sym_proofs)?;
            }
        }
    }
    Ok(Analysis {
        config,
        sym_proofs,
        source: source.to_string(),
        artifact,
        opt,
        limits,
        sites,
        findings,
    })
}

fn find_fn<'p>(program: &'p Program, name: &str) -> Option<&'p Function> {
    program
        .functions
        .iter()
        .find(|f| program.arena.symbol_name(f.name) == name)
}

fn is_requires(s: &Site) -> bool {
    matches!(s.origin, Some(AssertOrigin::Requires(_)))
}

enum End {
    Normal,
    AssertFailed,
    Trap(String),
    Resource(String),
    Input(String),
    Other(String),
}

fn end_of(r: &Result<Value, RuntimeError>) -> End {
    match r {
        Ok(_) => End::Normal,
        Err(RuntimeError::Trap(RuntimeTrap::AssertionFailed)) => End::AssertFailed,
        Err(RuntimeError::Trap(t)) => End::Trap(format!("{t:?}")),
        Err(RuntimeError::QuotaExceeded(q)) => End::Resource(format!("{q:?}")),
        Err(e @ (RuntimeError::HostAbi(_) | RuntimeError::CapabilityDenied(_))) => {
            End::Input(e.to_string())
        }
        Err(e) => End::Other(e.to_string()),
    }
}

fn describe(end: &End) -> String {
    match end {
        End::Normal => "normal return".to_string(),
        End::AssertFailed => "assertion failure".to_string(),
        End::Trap(t) => format!("trap {t}"),
        End::Resource(q) => format!("quota {q}"),
        End::Input(e) => format!("host input unavailable: {e}"),
        End::Other(e) => format!("vm error: {e}"),
    }
}

fn run(
    artifact: &[u8],
    function: &str,
    args: Vec<Value>,
    config: ExecutionConfig,
) -> Result<(Result<Value, RuntimeError>, AssertObservation), String> {
    let token = verify_semcode_token_with_quotas(artifact, config.quotas)
        .map_err(|e| format!("artifact not admitted: {e:?}"))?;
    let entry = token
        .require_entry(function)
        .map_err(|e| format!("'{function}' is not an admissible entry: {e:?}"))?;
    Ok(run_verified_function_semcode_observing_asserts(
        &entry, args, config,
    ))
}

fn program_scope(
    artifact: &[u8],
    sites: &[Site],
    config: ExecutionConfig,
    out: &mut Vec<Finding>,
) -> Result<(), String> {
    let (result, seen) = run(artifact, "main", Vec::new(), config)?;
    let end = end_of(&result);
    for (index, s) in sites.iter().enumerate() {
        let key = (s.function.clone(), s.pc);
        let held = seen.held.get(&key).copied().unwrap_or(0);
        let (verdict, detail) = if seen.failed.as_ref() == Some(&key) {
            (
                Verdict::Refuted,
                format!(
                    "fails in the unique execution of main after {held} passing executions ({} steps)",
                    seen.steps
                ),
            )
        } else {
            match &end {
                End::Input(e) => (Verdict::Unknown, format!("input-dependent: {e}")),
                End::Other(e) => (Verdict::Unknown, format!("vm-error: {e}")),
                _ if held > 0 => (
                    Verdict::Proved,
                    format!(
                        "holds in all {held} executions of the unique run (run ends: {})",
                        describe(&end)
                    ),
                ),
                End::Normal => (
                    Verdict::Proved,
                    "unreachable: the unique run never executes it".to_string(),
                ),
                End::AssertFailed | End::Trap(_) => (
                    Verdict::Proved,
                    format!(
                        "unreachable: the unique run ends earlier ({})",
                        describe(&end)
                    ),
                ),
                End::Resource(q) => (
                    Verdict::Unknown,
                    format!("limit-quota: the run stopped ({q}) before reaching it"),
                ),
            }
        };
        out.push(Finding {
            scope: "program".to_string(),
            site: index,
            verdict,
            method: "eval-closed",
            witness: None,
            detail,
        });
    }
    Ok(())
}

fn point_value(p: ParamPoint) -> Value {
    match p {
        ParamPoint::Bool(b) => Value::Bool(b),
        ParamPoint::Quad(q) => Value::Quad(match q {
            0 => QuadVal::N,
            1 => QuadVal::F,
            2 => QuadVal::T,
            _ => QuadVal::S,
        }),
        ParamPoint::Int { code: 3, value } => Value::I32(value as i32),
        ParamPoint::Int { code: 7, value } => Value::U32(value as u32),
        ParamPoint::Int { code, value } => Value::Int(WideInt {
            code,
            bits: if matches!(code, 1 | 2 | 4) {
                value as i64 as u64
            } else {
                value as u64
            },
        }),
    }
}

fn render_point(p: ParamPoint) -> String {
    match p {
        ParamPoint::Bool(b) => b.to_string(),
        ParamPoint::Quad(q) => ["N", "F", "T", "S"][usize::from(q.min(3))].to_string(),
        ParamPoint::Int { value, .. } => value.to_string(),
    }
}

/// Every point of the product of `domains`, first parameter fastest.
fn for_each_point(domains: &[Vec<ParamPoint>], mut visit: impl FnMut(&[ParamPoint]) -> bool) {
    if domains.iter().any(Vec::is_empty) {
        return;
    }
    let mut idx = vec![0usize; domains.len()];
    loop {
        let point: Vec<ParamPoint> = idx.iter().zip(domains).map(|(i, d)| d[*i]).collect();
        if !visit(&point) {
            return;
        }
        let mut k = 0;
        loop {
            if k == idx.len() {
                return;
            }
            idx[k] += 1;
            if idx[k] < domains[k].len() {
                break;
            }
            idx[k] = 0;
            k += 1;
        }
    }
}

fn point_count(domains: &[Vec<ParamPoint>]) -> u64 {
    domains
        .iter()
        .fold(1u64, |acc, d| acc.saturating_mul(d.len() as u64))
}

struct ScopeCtx<'a> {
    program: &'a Program,
    artifact: &'a [u8],
    sites: &'a [Site],
    ir: &'a [IrFunction],
    config: ExecutionConfig,
}

/// `(function, assert ordinal)` -> site index.
fn site_index(sites: &[Site], function: &str, ordinal: usize) -> Option<usize> {
    sites
        .iter()
        .enumerate()
        .filter(|(_, s)| s.function == function)
        .nth(ordinal)
        .map(|(i, _)| i)
}

fn function_scope(
    ctx: &ScopeCtx<'_>,
    f: &Function,
    name: &str,
    limits: Limits,
    out: &mut Vec<Finding>,
    sym_proofs: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let (program, artifact, sites, config) = (ctx.program, ctx.artifact, ctx.sites, ctx.config);
    let scope = format!("fn {name}");
    let own: Vec<usize> = (0..sites.len())
        .filter(|&i| sites[i].function == name && !is_requires(&sites[i]))
        .collect();
    let pre: BTreeSet<(String, usize)> = sites
        .iter()
        .filter(|s| s.function == name && is_requires(s))
        .map(|s| (s.function.clone(), s.pc))
        .collect();
    let unknown_all = |out: &mut Vec<Finding>, detail: String| {
        for &i in &own {
            out.push(Finding {
                scope: scope.clone(),
                site: i,
                verdict: Verdict::Unknown,
                method: "eval-enum",
                witness: None,
                detail: detail.clone(),
            });
        }
    };
    let domains = match finite_param_points(program, f) {
        Ok(d) if point_count(&d) <= limits.max_points => d,
        Ok(d) => {
            let why = format!("{} points exceed {}", point_count(&d), limits.max_points);
            return symbolic_scope(ctx, name, &own, &pre, &why, out, sym_proofs);
        }
        Err(reason) => return symbolic_scope(ctx, name, &own, &pre, &reason, out, sym_proofs),
    };
    let total = point_count(&domains);
    let token = match verify_semcode_token_with_quotas(artifact, config.quotas) {
        Ok(t) => t,
        Err(e) => return Err(format!("artifact not admitted: {e:?}")),
    };
    let entry = match token.require_entry(name) {
        Ok(e) => e,
        Err(e) => {
            unknown_all(out, format!("not-an-entry: {e:?}"));
            return Ok(());
        }
    };
    let mut held: BTreeMap<(String, usize), u64> = BTreeMap::new();
    let mut failed: BTreeMap<(String, usize), String> = BTreeMap::new();
    let (mut admissible, mut resource_points, mut steps) = (0u64, 0u64, 0u64);
    let mut blocked: Option<String> = None;
    let mut exhausted = false;
    for_each_point(&domains, |point| {
        let args = point.iter().map(|p| point_value(*p)).collect();
        let (result, seen) = run_verified_function_semcode_observing_asserts(&entry, args, config);
        steps = steps.saturating_add(seen.steps as u64);
        if seen.failed.as_ref().is_some_and(|s| pre.contains(s)) {
            return steps <= limits.max_steps || {
                exhausted = true;
                false
            };
        }
        admissible += 1;
        for (k, n) in seen.held {
            *held.entry(k).or_insert(0) += n;
        }
        match end_of(&result) {
            End::Input(e) | End::Other(e) => {
                blocked = Some(e);
                return false;
            }
            End::Resource(_) => resource_points += 1,
            _ => {}
        }
        if let Some(site) = seen.failed {
            failed.entry(site).or_insert_with(|| {
                format!(
                    "({})",
                    point
                        .iter()
                        .map(|p| render_point(*p))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
        }
        if steps > limits.max_steps {
            exhausted = true;
            return false;
        }
        true
    });
    let mut report: BTreeSet<usize> = own.iter().copied().collect();
    for (i, s) in sites.iter().enumerate() {
        let key = (s.function.clone(), s.pc);
        if !pre.contains(&key) && (held.contains_key(&key) || failed.contains_key(&key)) {
            report.insert(i);
        }
    }
    let vacuous = if admissible == 0 {
        " (vacuous: requires admits no point of the domain)"
    } else {
        ""
    };
    for i in report {
        let key = (sites[i].function.clone(), sites[i].pc);
        let n = held.get(&key).copied().unwrap_or(0);
        let (verdict, witness, detail) = if let Some(args) = failed.get(&key) {
            (
                Verdict::Refuted,
                Some(args.clone()),
                format!("fails for admissible arguments {args}"),
            )
        } else if let Some(e) = &blocked {
            (Verdict::Unknown, None, format!("input-dependent: {e}"))
        } else if exhausted {
            (
                Verdict::Unknown,
                None,
                format!("limit-work: enumeration stopped after {steps} steps"),
            )
        } else if n > 0 {
            let note = if resource_points > 0 {
                format!(" ({resource_points} points stopped by quota)")
            } else {
                String::new()
            };
            (
                Verdict::Proved,
                None,
                format!("holds at all {n} executions over all {admissible} admissible points of {total}{note}"),
            )
        } else if resource_points > 0 {
            (
                Verdict::Unknown,
                None,
                format!(
                    "limit-quota: {resource_points} points stopped by quota before reaching it"
                ),
            )
        } else {
            (
                Verdict::Proved,
                None,
                format!("unreachable for all {admissible} admissible points of {total}{vacuous}"),
            )
        };
        out.push(Finding {
            scope: scope.clone(),
            site: i,
            verdict,
            method: "eval-enum",
            witness,
            detail,
        });
    }
    Ok(())
}

/// Method `sym-sat` for a scope without a finite domain (`why`).
fn symbolic_scope(
    ctx: &ScopeCtx<'_>,
    name: &str,
    own: &[usize],
    pre: &BTreeSet<(String, usize)>,
    why: &str,
    out: &mut Vec<Finding>,
    sym_proofs: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let scope = format!("fn {name}");
    let types = param_types(ctx.program, name).ok_or("no parameter types")?;
    let limits = SymLimits::default();
    let mut oracle = ProverOracle {
        log: String::new(),
        max_conflicts: limits.max_conflicts,
    };
    let mut x = explore(
        ctx.ir,
        name,
        &types,
        &decls(ctx.program),
        &mut oracle,
        limits,
        false,
    );
    // SEP-W5S / RO-07-1: when the exact method gives up (unbounded
    // collections, text, loops), the scope is re-explored under the sound
    // length/havoc abstraction (method `sym-abs`, docs/spec/static_contracts_v2.md §3c).
    let mut method = "sym-sat";
    let mut exact_reason = None;
    let mut tried_ind = false;
    // Abstraction cannot help a solver budget: only re-explore when the exact
    // method stopped on what it does not model or on a path/depth limit.
    if x.aborted
        .as_ref()
        .is_some_and(|r| !r.starts_with("limit-solver"))
    {
        let hit_limit = x.aborted.as_ref().is_some_and(|r| {
            ["limit-queries", "limit-paths", "limit-depth", "limit-steps"]
                .iter()
                .any(|l| r.starts_with(l))
        });
        if hit_limit && can_induct(ctx.ir, name, &types) {
            tried_ind = true;
            let ind_limits = SymLimits {
                induction: true,
                ..limits
            };
            let mut ind_oracle = ProverOracle {
                log: String::new(),
                max_conflicts: limits.max_conflicts,
            };
            let z = explore(
                ctx.ir,
                name,
                &types,
                &decls(ctx.program),
                &mut ind_oracle,
                ind_limits,
                true,
            );
            if z.aborted.is_none() {
                exact_reason = x.aborted.take();
                x = z;
                oracle = ind_oracle;
                method = "sym-ind";
            }
        }
    }
    if method == "sym-sat"
        && x.aborted
            .as_ref()
            .is_some_and(|r| !r.starts_with("limit-solver"))
    {
        let mut abs_oracle = ProverOracle {
            log: String::new(),
            max_conflicts: limits.max_conflicts,
        };
        let y = explore(
            ctx.ir,
            name,
            &types,
            &decls(ctx.program),
            &mut abs_oracle,
            limits,
            true,
        );
        exact_reason = x.aborted.take();
        x = y;
        oracle = abs_oracle;
        method = "sym-abs";
        // SEP-W5T / RO-07-1: when the abstraction itself runs out of queries,
        // paths, steps or depth by inlining helpers, pure helpers are
        // summarized by their declared return type (method `sym-sum`).
        if x.aborted.as_ref().is_some_and(|r| {
            ["limit-queries", "limit-paths", "limit-depth", "limit-steps"]
                .iter()
                .any(|l| r.starts_with(l))
        }) {
            let sum_limits = SymLimits {
                summaries: true,
                ..limits
            };
            let mut sum_oracle = ProverOracle {
                log: String::new(),
                max_conflicts: limits.max_conflicts,
            };
            let z = explore(
                ctx.ir,
                name,
                &types,
                &decls(ctx.program),
                &mut sum_oracle,
                sum_limits,
                true,
            );
            if z.aborted.is_none() {
                x = z;
                oracle = sum_oracle;
                method = "sym-sum";
            }
        }
    }
    let (mut found, mut any_proof) = judge(
        ctx,
        name,
        own,
        pre,
        why,
        &types,
        &x,
        method,
        exact_reason.as_deref(),
    )?;
    // SEP-W5T / RO-07-1b: an abstract failure may be an artefact of the havoc
    // losing a loop-carried fact. Re-explore with checked candidate
    // invariants (`sym-inv`) and keep that exploration only if it decides more
    // sites and changes no decided verdict.
    if (method == "sym-abs" || method == "sym-sum")
        && x.aborted.is_none()
        && found.iter().any(|f| f.verdict == Verdict::Unknown)
    {
        let inv_limits = SymLimits {
            invariants: true,
            summaries: method == "sym-sum",
            ..limits
        };
        let mut inv_oracle = ProverOracle {
            log: String::new(),
            max_conflicts: limits.max_conflicts,
        };
        let y = explore(
            ctx.ir,
            name,
            &types,
            &decls(ctx.program),
            &mut inv_oracle,
            inv_limits,
            true,
        );
        if y.aborted.is_none() {
            let m = if method == "sym-sum" {
                "sym-sum-inv"
            } else {
                "sym-inv"
            };
            let (g, g_proof) = judge(ctx, name, own, pre, why, &types, &y, m, None)?;
            let decided =
                |v: &[Finding]| v.iter().filter(|f| f.verdict != Verdict::Unknown).count();
            let keeps = found.len() == g.len()
                && found.iter().zip(&g).all(|(a, b)| {
                    a.site == b.site && (a.verdict == Verdict::Unknown || a.verdict == b.verdict)
                });
            if keeps && decided(&g) > decided(&found) {
                found = g;
                any_proof = g_proof;
                oracle = inv_oracle;
            } else {
                note_inv(&mut found, "decides no further site");
            }
        } else {
            let why = y.aborted.unwrap_or_default();
            note_inv(&mut found, &why);
        }
        // S12 / P2: if base order invariants still leave unknown sites, try
        // modular 32-bit affine equality invariants (`sym-inv-aff` /
        // `sym-sum-inv-aff`). Never alters old `sym-inv` proof streams.
        if found.iter().any(|f| f.verdict == Verdict::Unknown) {
            let aff_limits = SymLimits {
                invariants: true,
                affine_invariants: true,
                summaries: method == "sym-sum",
                ..limits
            };
            let mut aff_oracle = ProverOracle {
                log: String::new(),
                max_conflicts: limits.max_conflicts,
            };
            let z = explore(
                ctx.ir,
                name,
                &types,
                &decls(ctx.program),
                &mut aff_oracle,
                aff_limits,
                true,
            );
            if z.aborted.is_none() {
                let m = if method == "sym-sum" {
                    "sym-sum-inv-aff"
                } else {
                    "sym-inv-aff"
                };
                let (g, g_proof) = judge(ctx, name, own, pre, why, &types, &z, m, None)?;
                let decided =
                    |v: &[Finding]| v.iter().filter(|f| f.verdict != Verdict::Unknown).count();
                let keeps = found.len() == g.len()
                    && found.iter().zip(&g).all(|(a, b)| {
                        a.site == b.site
                            && (a.verdict == Verdict::Unknown || a.verdict == b.verdict)
                    });
                if keeps && decided(&g) > decided(&found) {
                    found = g;
                    any_proof = g_proof;
                    oracle = aff_oracle;
                }
            }
        }
    }
    // S12 / P2: well-founded recursive contract induction (`sym-ind`) for pure
    // self-recursive functions whose ensures remain undecided after earlier
    // symbolic passes (tried at most once per scope).
    if !tried_ind
        && found.iter().any(|f| f.verdict == Verdict::Unknown)
        && can_induct(ctx.ir, name, &types)
    {
        let ind_limits = SymLimits {
            induction: true,
            ..limits
        };
        let mut ind_oracle = ProverOracle {
            log: String::new(),
            max_conflicts: limits.max_conflicts,
        };
        let z = explore(
            ctx.ir,
            name,
            &types,
            &decls(ctx.program),
            &mut ind_oracle,
            ind_limits,
            true,
        );
        if z.aborted.is_none() {
            let (g, g_proof) = judge(ctx, name, own, pre, why, &types, &z, "sym-ind", None)?;
            let decided =
                |v: &[Finding]| v.iter().filter(|f| f.verdict != Verdict::Unknown).count();
            let keeps = found.len() == g.len()
                && found.iter().zip(&g).all(|(a, b)| {
                    a.site == b.site && (a.verdict == Verdict::Unknown || a.verdict == b.verdict)
                });
            if keeps && decided(&g) > decided(&found) {
                found = g;
                any_proof = g_proof;
                oracle = ind_oracle;
            }
        }
    }
    out.extend(found);
    if any_proof {
        sym_proofs.insert(scope, oracle.log);
    }
    Ok(())
}

/// Checked symbolic methods whose proofs never rest on another helper's
/// contract.
const SYM_BASE: &[&str] = &[
    "sym-sat",
    "sym-abs",
    "sym-sum",
    "sym-inv",
    "sym-sum-inv",
    "sym-inv-aff",
    "sym-sum-inv-aff",
    "sym-ind",
];

/// SEP-W5 S11 / RO-07-1 (`sym-ens`): the helpers whose every `ensures` site
/// is proved in the helper's own scope by a method of `SYM_BASE`, or by
/// `eval-enum` with no point stopped by quota (`complete`), so no reuse rests
/// on another reuse and there are no cycles. Prover and checker compute it
/// from the same claims `(scope, site, verdict, method, complete)`.
pub(crate) fn reusable_contracts<'a>(
    sites: &[Site],
    claims: impl IntoIterator<Item = (&'a str, usize, &'a str, &'a str, bool)>,
) -> BTreeSet<String> {
    let mut proved = BTreeSet::new();
    for (scope, i, verdict, method, complete) in claims {
        if verdict == "proved"
            && complete
            && (SYM_BASE.contains(&method) || method == "eval-enum")
            && sites
                .get(i)
                .is_some_and(|s| scope.strip_prefix("fn ") == Some(s.function.as_str()))
        {
            proved.insert(i);
        }
    }
    let mut all: BTreeMap<&str, bool> = BTreeMap::new();
    for (i, s) in sites.iter().enumerate() {
        if matches!(s.origin, Some(AssertOrigin::Ensures(_))) {
            *all.entry(s.function.as_str()).or_insert(true) &= proved.contains(&i);
        }
    }
    all.into_iter()
        .filter(|(_, ok)| *ok)
        .map(|(f, _)| f.to_string())
        .collect()
}

/// S11 / RO-07-1: re-explores scope `name` with calls to the helpers in
/// `reuse` replaced by their proved contracts (`sym-ens`). Only unknown
/// verdicts may change; the proofs go to the scope's `ens` section.
fn ens_scope(
    ctx: &ScopeCtx<'_>,
    name: &str,
    reuse: &BTreeSet<String>,
    findings: &mut [Finding],
    sym_proofs: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let scope = format!("fn {name}");
    let types = param_types(ctx.program, name).ok_or("no parameter types")?;
    let own: Vec<usize> = (0..ctx.sites.len())
        .filter(|&i| ctx.sites[i].function == name && !is_requires(&ctx.sites[i]))
        .collect();
    let pre: BTreeSet<(String, usize)> = ctx
        .sites
        .iter()
        .filter(|s| s.function == name && is_requires(s))
        .map(|s| (s.function.clone(), s.pc))
        .collect();
    let limits = SymLimits {
        summaries: true,
        ..SymLimits::default()
    };
    let mut oracle = ProverOracle {
        log: String::new(),
        max_conflicts: limits.max_conflicts,
    };
    let x = explore_reusing(
        ctx.ir,
        name,
        &types,
        &decls(ctx.program),
        &mut oracle,
        limits,
        true,
        reuse,
    );
    let mine = |f: &Finding| f.scope == scope && f.verdict == Verdict::Unknown;
    if let Some(why) = &x.aborted {
        for f in findings.iter_mut().filter(|f| mine(f)) {
            f.detail.push_str(&format!("; sym-ens: {why}"));
        }
        return Ok(());
    }
    let (g, _) = judge(ctx, name, &own, &pre, "", &types, &x, "sym-ens", None)?;
    let (mut changed, mut proved) = (false, false);
    for n in g.into_iter().filter(|n| n.verdict != Verdict::Unknown) {
        if let Some(f) = findings.iter_mut().find(|f| mine(f) && f.site == n.site) {
            proved |= n.verdict == Verdict::Proved;
            changed = true;
            *f = n;
        }
    }
    if !changed {
        for f in findings.iter_mut().filter(|f| mine(f)) {
            f.detail.push_str("; sym-ens: decides no further site");
        }
    }
    if proved {
        sym_proofs.insert(format!("{scope} ens"), oracle.log);
    }
    Ok(())
}

/// S11 / RO-07-1: why no closure witness exists (no program lambda of a
/// closure parameter's exact type, or one with a non-scalar capture).
fn closure_gap(types: &[sm_front::types::Type], d: &crate::contract_symbolic::Decls) -> String {
    types
        .iter()
        .filter(|t| matches!(t, sm_front::types::Type::Closure(_)) && !d.has_lambda(t))
        .map(|t| {
            format!(
                "; no program lambda of type {t:?} with scalar captures to build a closure witness"
            )
        })
        .collect()
}

/// RO-07-1b: why `sym-inv` did not replace an unknown verdict.
fn note_inv(found: &mut [Finding], why: &str) {
    for f in found.iter_mut().filter(|f| f.verdict == Verdict::Unknown) {
        f.detail.push_str(&format!("; sym-inv: {why}"));
    }
}

/// Every function directly summarized in `roots` plus every IR function
/// transitively reachable from them by direct calls.
fn summarized_reachable(ir: &[IrFunction], roots: &BTreeSet<String>) -> BTreeSet<String> {
    let mut reach: BTreeSet<String> = roots.clone();
    let mut todo: Vec<String> = roots.iter().cloned().collect();
    while let Some(f) = todo.pop() {
        if let Some(func) = ir.iter().find(|g| g.name == f) {
            for i in &func.instrs {
                if let IrInstr::Call { name: c, .. } = i {
                    if ir.iter().any(|g| &g.name == c) && reach.insert(c.clone()) {
                        todo.push(c.clone());
                    }
                }
            }
        }
    }
    reach
}

/// The verdicts of one exploration `x` of scope `name` by `method`, and
/// whether any is a proof (its oracle log is then the scope's proof stream).
#[allow(clippy::too_many_arguments)]
fn judge(
    ctx: &ScopeCtx<'_>,
    name: &str,
    own: &[usize],
    pre: &BTreeSet<(String, usize)>,
    why: &str,
    types: &[sm_front::types::Type],
    x: &crate::contract_symbolic::Exploration,
    method: &'static str,
    exact_reason: Option<&str>,
) -> Result<(Vec<Finding>, bool), String> {
    let scope = format!("fn {name}");
    let sum_reach = summarized_reachable(ctx.ir, &x.summarized);
    // S12 `sym-ind`: simultaneous induction requires EVERY `ensures` site of
    // `name` to remain unfailed before any `ensures` may be marked proved.
    let ind_all_ens_ok = x.aborted.is_none()
        && ctx.sites.iter().enumerate().all(|(idx, st)| {
            if st.function != name || !matches!(st.origin, Some(AssertOrigin::Ensures(_))) {
                return true;
            }
            let ord = ctx.sites[..idx]
                .iter()
                .filter(|t| t.function == name)
                .count();
            !x.failing.contains_key(&(name.to_string(), ord))
        });
    let mut report: BTreeSet<usize> = own.iter().copied().collect();
    for (f, k) in x.reached.keys().chain(x.failing.keys()) {
        if let Some(i) = site_index(ctx.sites, f, *k) {
            report.insert(i);
        }
    }
    let mut out = Vec::new();
    let token = verify_semcode_token_with_quotas(ctx.artifact, ctx.config.quotas)
        .map_err(|e| format!("artifact not admitted: {e:?}"))?;
    let entry = token
        .require_entry(name)
        .map_err(|e| format!("'{name}' is not an admissible entry: {e:?}"))?;
    let mut any_proof = false;
    let mut grid: Option<Vec<GridPoint>> = None;
    for i in report {
        let s = &ctx.sites[i];
        let key = (s.function.clone(), s.pc);
        if pre.contains(&key) {
            continue;
        }
        let ordinal = ctx.sites[..i]
            .iter()
            .filter(|t| t.function == s.function)
            .count();
        let skey = (s.function.clone(), ordinal);
        let mut fmethod = method;
        let from_model = x.candidates.contains_key(&skey);
        let synth = x
            .candidates
            .get(&skey)
            .cloned()
            .or_else(|| default_args(types, &decls_ir(ctx.program, ctx.ir)));
        let (verdict, witness, detail) = match x.failing.get(&skey) {
            Some(Some(args)) => {
                let (_, seen) = run_verified_function_semcode_observing_asserts(
                    &entry,
                    args.clone(),
                    ctx.config,
                );
                let w = render_args(args);
                if seen.failed.as_ref() == Some(&key) {
                    (
                        Verdict::Refuted,
                        Some(w.clone()),
                        format!(
                            "fails for admissible arguments {w} (solver model replayed in the VM; {})",
                            cause_text(x.causes.get(&skey))
                        ),
                    )
                } else {
                    (
                        Verdict::Unknown,
                        None,
                        format!("encoder-disagreement: model {w} does not fail here in the VM"),
                    )
                }
            }
            Some(None) if synth.is_some() => {
                // RO-07-1: a candidate synthesized from the abstract model is
                // a counterexample only if the VM fails at this very site.
                // RO-07-1c: then a bounded search over non-default values
                // (from the defaults when the model gives no candidate).
                let base = synth.as_ref().expect("candidate");
                let mut tries = vec![base.clone()];
                tries.extend(candidate_variants_with_hints(
                    base,
                    types,
                    &decls_ir(ctx.program, ctx.ir),
                    ctx.ir,
                    name,
                ));
                let n = tries.len();
                let hit = tries.into_iter().enumerate().find(|(_, args)| {
                    let (_, seen) = run_verified_function_semcode_observing_asserts(
                        &entry,
                        args.clone(),
                        ctx.config,
                    );
                    seen.failed.as_ref() == Some(&key)
                });
                match hit {
                    Some((0, args)) if from_model => {
                        let w = render_args(&args);
                        (
                            Verdict::Refuted,
                            Some(w.clone()),
                            format!("fails for admissible arguments {w} (abstract model concretized by bounded synthesis: lengths and scalars from the model, default elements; replayed in the VM)"),
                        )
                    }
                    Some((i, args)) => {
                        let w = render_args(&args);
                        (
                            Verdict::Refuted,
                            Some(w.clone()),
                            format!("fails for admissible arguments {w} (bounded candidate search, candidate {} of {n}; replayed in the VM)", i + 1),
                        )
                    }
                    None => (
                        Verdict::Unknown,
                        None,
                        format!("abstraction: the over-approximation admits a failing state; none of {n} bounded candidates (from {}) fails here in the VM", render_args(base)),
                    ),
                }
            }
            Some(None) if method != "sym-sat" => (
                Verdict::Unknown,
                None,
                format!(
                    "abstraction: the over-approximation admits a failing state; no concrete counterexample{}",
                    closure_gap(types, &decls_ir(ctx.program, ctx.ir))
                ),
            ),
            Some(None) => (
                Verdict::Unknown,
                None,
                "counterexample needs a value the engine does not model".to_string(),
            ),
            None => match &x.aborted {
                Some(reason) if grid_hit(&mut grid, types, &entry, ctx.config, &key).is_some() => {
                    let w = render_args(grid_hit(&mut grid, types, &entry, ctx.config, &key).unwrap());
                    fmethod = "edge-grid";
                    (
                        Verdict::Refuted,
                        Some(w.clone()),
                        format!("fails for admissible arguments {w} (deterministic edge-grid search after {reason}; replayed in the VM)"),
                    )
                }
                Some(reason) => (
                    Verdict::Unknown,
                    None,
                    match exact_reason {
                        Some(exact) => format!(
                            "{reason} (sym-abs); exact: {exact} (no finite domain: {why})"
                        ),
                        None => format!("{reason} (no finite domain: {why})"),
                    },
                ),
                None if method == "sym-ind" && s.function != name => (
                    Verdict::Unknown,
                    None,
                    "sym-ind: recursive induction proves own-function sites only".to_string(),
                ),
                None if method == "sym-ind" && !ind_all_ens_ok => (
                    Verdict::Unknown,
                    None,
                    "sym-ind: simultaneous induction requires all own ensures clauses to hold"
                        .to_string(),
                ),
                None if s.function != name
                    && (method == "sym-ens" || sum_reach.contains(&s.function)) =>
                {
                    (
                        Verdict::Unknown,
                        None,
                        "summarized helper: foreign site may also be reached through a summarized call"
                            .to_string(),
                    )
                }
                None => {
                    any_proof = true;
                    match x.reached.get(&skey) {
                        Some(n) if method == "sym-ind" => (
                            Verdict::Proved,
                            None,
                            format!("holds on all {n} abstract paths (well-founded recursive induction, RUP-checked)"),
                        ),
                        Some(n) if method != "sym-sat" => (
                            Verdict::Proved,
                            None,
                            format!(
                                "holds on all {n} abstract paths (length/havoc abstraction, inductive loop rule{}, RUP-checked)",
                                if method.ends_with("-inv-aff") {
                                    " with checked modular affine invariants"
                                } else if method.ends_with("-inv") {
                                    " with checked candidate invariants"
                                } else {
                                    ""
                                }
                            ),
                        ),
                        Some(n) => (
                            Verdict::Proved,
                            None,
                            format!("holds on all {n} feasible symbolic paths (bit-precise, RUP-checked)"),
                        ),
                        None => (
                            Verdict::Proved,
                            None,
                            "unreachable on every feasible symbolic path".to_string(),
                        ),
                    }
                }
            },
        };
        out.push(Finding {
            scope: scope.clone(),
            site: i,
            verdict,
            method: fmethod,
            witness,
            detail,
        });
    }
    Ok((out, any_proof))
}

/// The side file of a certificate: every `sym-sat` oracle log, by scope.
pub(crate) fn proof_stream(a: &Analysis) -> String {
    let mut s = String::new();
    for (scope, log) in &a.sym_proofs {
        s.push_str(&format!("scope {scope}\n{log}end\n"));
    }
    s
}

fn stream_section<'s>(stream: &'s str, scope: &str) -> Option<&'s str> {
    let head = format!("scope {scope}\n");
    let find_anchored = |s: &str| -> Option<usize> {
        let mut off = 0;
        while let Some(pos) = s[off..].find(&head) {
            let abs = off + pos;
            if abs == 0 || s.as_bytes()[abs - 1] == b'\n' {
                return Some(abs);
            }
            off = abs + 1;
        }
        None
    };
    let start = find_anchored(stream)? + head.len();
    let rest = &stream[start..];
    // Reject duplicate line-anchored scope headers for the same scope.
    if find_anchored(rest).is_some() {
        return None;
    }
    let end = rest.find("end\n")?;
    Some(&rest[..end])
}

fn sym_limits_line() -> String {
    let l = SymLimits::default();
    format!(
        "sym paths={} steps={} depth={} conflicts={} vars={} queries={}",
        l.max_paths, l.max_steps_per_path, l.max_depth, l.max_conflicts, l.max_vars, l.max_queries
    )
}

// ---------------------------------------------------------------- attribution

/// `src` with comments and string/char literal contents blanked (same length).
fn masked(src: &str) -> Vec<u8> {
    let b = src.as_bytes();
    let mut m = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                m[i] = b' ';
                i += 1;
            }
        } else if b[i] == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    m[i] = b' ';
                    i += 1;
                }
                if i < b.len() {
                    m[i] = b' ';
                    i += 1;
                }
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    m
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Occurrences of identifier `word` in `m[from..to]`; with `call`, only those
/// followed by `(`.
fn words(m: &[u8], from: usize, to: usize, word: &str, call: bool) -> Vec<usize> {
    let w = word.as_bytes();
    let mut found = Vec::new();
    let mut i = from;
    while i + w.len() <= to {
        if &m[i..i + w.len()] == w
            && (i == 0 || !is_ident(m[i - 1]))
            && m.get(i + w.len()).is_none_or(|c| !is_ident(*c))
        {
            let mut j = i + w.len();
            while j < to && m[j].is_ascii_whitespace() {
                j += 1;
            }
            if !call || m.get(j) == Some(&b'(') {
                found.push(i);
            }
        }
        i += 1;
    }
    found
}

/// `(start of fn, body open brace, end)` of function `name`.
fn fn_span(m: &[u8], name: &str) -> Option<(usize, usize, usize)> {
    for start in words(m, 0, m.len(), "fn", false) {
        let mut j = start + 2;
        while j < m.len() && m[j].is_ascii_whitespace() {
            j += 1;
        }
        let n = name.as_bytes();
        if m.len() < j + n.len()
            || &m[j..j + n.len()] != n
            || m.get(j + n.len()).is_some_and(|c| is_ident(*c))
        {
            continue;
        }
        let mut depth = 0i32;
        let mut k = j + n.len();
        while k < m.len() {
            match m[k] {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b'{' if depth == 0 => break,
                _ => {}
            }
            k += 1;
        }
        let open = k;
        let mut braces = 0i32;
        while k < m.len() {
            match m[k] {
                b'{' => braces += 1,
                b'}' => {
                    braces -= 1;
                    if braces == 0 {
                        return Some((start, open, k));
                    }
                }
                _ => {}
            }
            k += 1;
        }
        return Some((start, open, m.len()));
    }
    None
}

fn attribute(src: &str, sites: &mut [Site]) {
    let m = masked(src);
    let mut seen: BTreeMap<(String, &'static str), usize> = BTreeMap::new();
    for s in sites.iter_mut() {
        let Some(origin) = s.origin else { continue };
        let Some((start, open, end)) = fn_span(&m, &s.function) else {
            continue;
        };
        let k = seen.entry((s.function.clone(), origin.kind())).or_insert(0);
        let ordinal = *k;
        *k += 1;
        s.anchor = match origin {
            AssertOrigin::Assert => words(&m, open, end, "assert", true).get(ordinal).copied(),
            AssertOrigin::Panic => words(&m, open, end, "panic", true).get(ordinal).copied(),
            AssertOrigin::Requires(c) => words(&m, start, open, "requires", false)
                .get(usize::from(c))
                .copied(),
            AssertOrigin::Ensures(c) => words(&m, start, open, "ensures", false)
                .get(usize::from(c))
                .copied(),
            AssertOrigin::Invariant { clause, .. } => words(&m, start, open, "invariant", false)
                .get(usize::from(clause))
                .copied(),
            _ => Some(start),
        };
    }
}

// ---------------------------------------------------------------- certificate

pub(crate) fn proof_body(a: &Analysis) -> String {
    let mut body = format!(
        "{PROOF_HEADER}\ncalculus {CALCULUS}\nsource {}\nartifact {} opt={}\n{}\nlimits points={} steps={}\n",
        sm_format::sha256::sha256_prefixed_hex(a.source.as_bytes()),
        sm_format::sha256::sha256_prefixed_hex(&a.artifact),
        opt_name(a.opt),
        profile_line(&a.config),
        a.limits.max_points,
        a.limits.max_steps,
    );
    body.push_str(&sym_limits_line());
    body.push('\n');
    body.push_str(&format!(
        "proofs {}\n",
        sm_format::sha256::sha256_prefixed_hex(proof_stream(a).as_bytes())
    ));
    for (i, s) in a.sites.iter().enumerate() {
        body.push_str(&s.line(i));
        body.push('\n');
    }
    for f in &a.findings {
        body.push_str(&f.line());
        body.push('\n');
    }
    body
}

/// What an accepted certificate establishes.
pub(crate) struct CheckReport {
    pub sites: usize,
    pub proved: usize,
    pub refuted: usize,
    pub unknown: usize,
    /// Sites whose `ASSERT` may be elided under
    /// `sm_vm::ASSERT_ELISION_CONTRACT` for a run of `main` with `config`:
    /// re-checked program-scope proofs, and re-checked `sym-sat` proofs of a
    /// function's own non-`requires` sites (pure by construction). `eval-enum`
    /// proofs do not authorize elision.
    pub authorized: BTreeSet<(String, usize)>,
    /// The re-compiled, certified artifact and the certified profile.
    pub artifact: Vec<u8>,
    pub config: ExecutionConfig,
}

fn reject<T>(why: impl Into<String>) -> Result<T, String> {
    Err(format!("certificate REJECTED: {}", why.into()))
}

/// Independent checker for `SEMANTIC-CONTRACT-PROOF/2`. `cert` is the whole
/// certificate text, `source`/`program` the bundled input.
pub(crate) fn check_proof_document(
    proof_doc: &str,
    source: &str,
    program: &Program,
    proofs: &str,
) -> Result<CheckReport, String> {
    let proof_doc = proof_doc.replace("\r\n", "\n");
    let Some((body, digest)) = proof_doc.trim_end_matches('\n').rsplit_once('\n') else {
        return reject("truncated");
    };
    let body = format!("{body}\n");
    if digest
        != format!(
            "digest {}",
            sm_format::sha256::sha256_prefixed_hex(body.as_bytes())
        )
    {
        return reject("digest mismatch (tampered or truncated)");
    }
    let mut lines = body.lines();
    if lines.next() != Some(PROOF_HEADER) || lines.next() != Some(&format!("calculus {CALCULUS}")) {
        return reject("unknown format or calculus");
    }
    if lines.next()
        != Some(&format!(
            "source {}",
            sm_format::sha256::sha256_prefixed_hex(source.as_bytes())
        ))
    {
        return reject("it was issued for a different source");
    }
    let artifact_line = lines.next().unwrap_or("");
    let opt = match artifact_line.rsplit_once(" opt=") {
        Some((_, "O0")) => OptLevel::O0,
        Some((_, "O1")) => OptLevel::O1,
        _ => return reject("bad artifact line"),
    };
    let (artifact, sites, ir) =
        compile_sites(source, opt).map_err(|e| format!("certificate REJECTED: {e}"))?;
    let expected = format!(
        "artifact {} opt={}",
        sm_format::sha256::sha256_prefixed_hex(&artifact),
        opt_name(opt)
    );
    if artifact_line != expected {
        return reject("the source no longer compiles to the certified artifact");
    }
    // The only profile parameters a certificate may choose are the Step quota
    // and the versioned cost model; everything else must be the verified-local
    // profile.
    let profile = lines.next().unwrap_or("");
    let field = |k: &str| {
        profile
            .split(' ')
            .find_map(|p| p.strip_prefix(k).map(str::to_string))
    };
    let steps = field("max_steps=").and_then(|v| v.parse::<usize>().ok());
    let model = field("cost_model=").and_then(|v| sm_runtime_core::CostModel::parse(&v));
    let (Some(steps), Some(model)) = (steps, model) else {
        return reject("unsupported execution profile");
    };
    let config = exec_config(Some(steps), model);
    if profile != profile_line(&config) {
        return reject("unsupported execution profile");
    }
    let limits_line = lines.next().unwrap_or("");
    if !limits_line.starts_with("limits ") {
        return reject("bad limits line");
    }
    if lines.next() != Some(sym_limits_line().as_str()) {
        return reject("unsupported symbolic limits");
    }
    let proofs = proofs.replace("\r\n", "\n");
    if lines.next()
        != Some(&format!(
            "proofs {}",
            sm_format::sha256::sha256_prefixed_hex(proofs.as_bytes())
        ))
    {
        return reject("the proof side file is missing or does not match");
    }
    let mut listed = 0usize;
    let mut claims: Vec<Vec<&str>> = Vec::new();
    for line in lines {
        let cols: Vec<&str> = line.split('\t').collect();
        match cols.first() {
            Some(&"s") => {
                if sites.get(listed).map(|s| s.line(listed)) != Some(line.to_string()) {
                    return reject(format!("site line {listed} does not match the artifact"));
                }
                listed += 1;
            }
            Some(&"p") if cols.len() == 7 => claims.push(cols),
            _ => return reject(format!("malformed line: {line}")),
        }
    }
    if listed != sites.len() {
        return reject("the certificate does not list every site of the artifact");
    }
    let mut report = CheckReport {
        sites: sites.len(),
        proved: 0,
        refuted: 0,
        unknown: 0,
        authorized: BTreeSet::new(),
        artifact: artifact.clone(),
        config,
    };
    let mut main_run: Option<(Result<Value, RuntimeError>, AssertObservation)> = None;
    let mut enumerated: BTreeMap<String, Enumeration> = BTreeMap::new();
    let mut explored: BTreeMap<String, crate::contract_symbolic::Exploration> = BTreeMap::new();
    // S11 `sym-ens`: the reusable contracts, from the claims themselves (each
    // of which must re-check below, or the certificate is rejected).
    let mut complete: BTreeMap<String, bool> = BTreeMap::new();
    for c in claims
        .iter()
        .filter(|c| c[3] == "proved" && c[4] == "eval-enum")
    {
        let Some(name) = c[1].strip_prefix("fn ") else {
            continue;
        };
        if complete.contains_key(name) {
            continue;
        }
        let Some(f) = find_fn(program, name) else {
            return reject(format!("no function '{name}'"));
        };
        let e = enumerate(program, f, name, &artifact, &sites, config)
            .map_err(|e| format!("certificate REJECTED: {e}"))?;
        complete.insert(name.to_string(), !e.blocked && e.resource_points == 0);
        enumerated.insert(name.to_string(), e);
    }
    let reuse = reusable_contracts(
        &sites,
        claims.iter().filter_map(|c| {
            let ok = c[4] != "eval-enum"
                || c[1]
                    .strip_prefix("fn ")
                    .is_some_and(|n| complete.get(n) == Some(&true));
            Some((c[1], c[2].parse().ok()?, c[3], c[4], ok))
        }),
    );
    let mut contextual = BTreeSet::new();
    let mut seen_claims: BTreeSet<(&str, usize)> = BTreeSet::new();
    for cols in claims {
        let (scope, verdict) = (cols[1], cols[3]);
        let index: usize = cols[2]
            .parse()
            .map_err(|_| "certificate REJECTED: bad site index".to_string())?;
        let Some(site) = sites.get(index) else {
            return reject("site index out of range");
        };
        if !seen_claims.insert((scope, index)) {
            return reject(format!(
                "duplicate claim for site {index} in scope '{scope}'"
            ));
        }
        let key = (site.function.clone(), site.pc);
        if cols[4] == construct::METHOD || cols[5].starts_with("construct-v1|") {
            if verdict != "refuted"
                || cols[4] != construct::METHOD
                || scope.strip_prefix("fn ") != Some(site.function.as_str())
                || site.origin.is_none()
                || is_requires(site)
                || !contextual.insert(index)
                || !construct::check(source, program, opt, &artifact, config, site, cols[5])
            {
                return reject("invalid contextual closure witness");
            }
            report.refuted += 1;
            continue;
        }
        if verdict == "unknown" {
            report.unknown += 1;
            continue;
        }
        let ok = if scope == "program" {
            if cols[4] != "eval-closed" {
                return reject("unknown method");
            }
            if main_run.is_none() {
                main_run = Some(
                    run(&artifact, "main", Vec::new(), config)
                        .map_err(|e| format!("certificate REJECTED: {e}"))?,
                );
            }
            let (result, seen) = main_run.as_ref().expect("main run");
            let end = end_of(result);
            let failed_here = seen.failed.as_ref() == Some(&key);
            let reached = seen.held.contains_key(&key);
            match verdict {
                "refuted" => failed_here,
                "proved" => {
                    !failed_here
                        && !matches!(end, End::Input(_) | End::Other(_))
                        && (reached || !matches!(end, End::Resource(_)))
                }
                _ => false,
            }
        } else if let (
            Some(name),
            "sym-sat" | "sym-abs" | "sym-sum" | "sym-inv" | "sym-sum-inv" | "sym-inv-aff"
            | "sym-sum-inv-aff" | "sym-ind" | "sym-ens" | "edge-grid",
        ) = (scope.strip_prefix("fn "), cols[4])
        {
            let abs = matches!(
                cols[4],
                "sym-abs"
                    | "sym-sum"
                    | "sym-inv"
                    | "sym-sum-inv"
                    | "sym-inv-aff"
                    | "sym-sum-inv-aff"
                    | "sym-ind"
                    | "sym-ens"
            );
            let limits = SymLimits {
                summaries: matches!(
                    cols[4],
                    "sym-sum" | "sym-sum-inv" | "sym-sum-inv-aff" | "sym-ens"
                ),
                invariants: matches!(
                    cols[4],
                    "sym-inv" | "sym-sum-inv" | "sym-inv-aff" | "sym-sum-inv-aff"
                ),
                affine_invariants: matches!(cols[4], "sym-inv-aff" | "sym-sum-inv-aff"),
                induction: cols[4] == "sym-ind",
                ..SymLimits::default()
            };
            if cols[4] == "edge-grid" && verdict != "refuted" {
                return reject("edge-grid supports refutations only");
            }
            let types =
                param_types(program, name).ok_or("certificate REJECTED: no such function")?;
            let pre: BTreeSet<(String, usize)> = sites
                .iter()
                .filter(|s| s.function == name && is_requires(s))
                .map(|s| (s.function.clone(), s.pc))
                .collect();
            match verdict {
                "refuted" => {
                    let Some(args) = parse_witness(cols[5], &types, &decls_ir(program, &ir)) else {
                        return reject("unparsable witness");
                    };
                    let (_, seen) = run(&artifact, name, args, config)
                        .map_err(|e| format!("certificate REJECTED: {e}"))?;
                    seen.failed.as_ref() == Some(&key)
                        && !seen.failed.as_ref().is_some_and(|s| pre.contains(s))
                }
                "proved" => {
                    let xkey = format!("{name}/{}", cols[4]);
                    if !explored.contains_key(&xkey) {
                        let ens = cols[4] == "sym-ens";
                        let section_name = if ens {
                            format!("{scope} ens")
                        } else {
                            scope.to_string()
                        };
                        let Some(section) = stream_section(&proofs, &section_name) else {
                            return reject(format!("no proofs for scope '{section_name}'"));
                        };
                        let mut oracle = CheckerOracle {
                            lines: section.lines(),
                        };
                        let none = BTreeSet::new();
                        let x = explore_reusing(
                            &ir,
                            name,
                            &types,
                            &decls(program),
                            &mut oracle,
                            limits,
                            abs,
                            if ens { &reuse } else { &none },
                        );
                        if let Some(reason) = &x.aborted {
                            return reject(format!(
                                "{} proofs of '{scope}' do not check: {reason}",
                                cols[4]
                            ));
                        }
                        if oracle.lines.next().is_some() {
                            return reject(format!(
                                "trailing proof records in scope '{section_name}'"
                            ));
                        }
                        explored.insert(xkey.clone(), x);
                    }
                    let x = &explored[&xkey];
                    let sum_reach = summarized_reachable(&ir, &x.summarized);
                    let ordinal = sites[..index]
                        .iter()
                        .filter(|t| t.function == site.function)
                        .count();
                    let ind_all_ens_ok = cols[4] != "sym-ind"
                        || (can_induct(&ir, name, &types)
                            && sites.iter().enumerate().all(|(idx, st)| {
                                if st.function != name
                                    || !matches!(st.origin, Some(AssertOrigin::Ensures(_)))
                                {
                                    return true;
                                }
                                let ord =
                                    sites[..idx].iter().filter(|t| t.function == name).count();
                                !x.failing.contains_key(&(name.to_string(), ord))
                            }));
                    let valid_target = site.origin.is_some()
                        && ind_all_ens_ok
                        && if site.function == name {
                            !is_requires(site)
                        } else {
                            cols[4] != "sym-ens"
                                && cols[4] != "sym-ind"
                                && !sum_reach.contains(&site.function)
                                && x.reached.contains_key(&(site.function.clone(), ordinal))
                        };
                    valid_target
                        && x.aborted.is_none()
                        && !x.failing.contains_key(&(site.function.clone(), ordinal))
                }
                _ => false,
            }
        } else if let Some(name) = scope.strip_prefix("fn ") {
            if cols[4] != "eval-enum" {
                return reject("unknown method");
            }
            let Some(f) = find_fn(program, name) else {
                return reject(format!("no function '{name}'"));
            };
            if !enumerated.contains_key(name) {
                let e = enumerate(program, f, name, &artifact, &sites, config)
                    .map_err(|e| format!("certificate REJECTED: {e}"))?;
                enumerated.insert(name.to_string(), e);
            }
            let e = &enumerated[name];
            match verdict {
                "refuted" => e.failures.get(&key).is_some_and(|w| w == cols[5]),
                "proved" => {
                    site.origin.is_some()
                        && !(site.function == name && is_requires(site))
                        && !e.blocked
                        && !e.failures.contains_key(&key)
                        && (e.held.contains(&key) || e.resource_points == 0)
                }
                _ => false,
            }
        } else {
            return reject(format!("unknown scope '{scope}'"));
        };
        if !ok {
            return reject(format!(
                "claim '{verdict}' for site {index} in scope '{scope}' does not re-check"
            ));
        }
        if verdict == "proved" {
            report.proved += 1;
            let own_site =
                scope.strip_prefix("fn ") == Some(site.function.as_str()) && !is_requires(site);
            // RO-07-5: an eval-enum proof covers every admissible argument but
            // only the hidden state the enumeration started from, so it
            // authorizes elision only if no reachable code reads such state.
            let own_pure_site = own_site
                && match cols[4] {
                    "sym-sat" | "sym-abs" | "sym-sum" | "sym-inv" | "sym-sum-inv"
                    | "sym-inv-aff" | "sym-sum-inv-aff" | "sym-ind" | "sym-ens" => true,
                    "eval-enum" => hidden_state_reason(&ir, &site.function).is_none(),
                    _ => false,
                };
            if scope == "program" || own_pure_site {
                report.authorized.insert(key.clone());
            }
        } else {
            report.refuted += 1;
        }
    }
    Ok(report)
}

/// Builtins whose result depends only on their arguments and that change no
/// state (RO-07-5). Anything else, IO, time, PRNG and host state included, is
/// treated as hidden state.
const PURE_BUILTINS: &[&str] = &[
    "qtruth_and",
    "qtruth_or",
    "qtruth_not",
    "qtruth_impl",
    "len",
    "push",
    "prepend",
    "contains",
    "is_empty",
    "pop",
    "map_empty",
    "map_contains",
    "map_get",
    "map_set",
    "map_len",
    "map_keys",
    "map_remove",
    "to_text",
    "text_len",
    "text_byte_at",
    "text_slice",
    "text_starts_with",
    "text_ends_with",
    "text_find",
    "text_is_empty",
    "bytes_empty",
    "bytes_len",
    "bytes_push",
    "bytes_extend",
    "bytes_get",
    "bytes_slice",
    "write_u16_le",
    "write_u32_le",
    "write_i32_le",
    "read_u16_le",
    "read_u32_le",
    "read_i32_le",
    "sin",
    "cos",
    "tan",
    "sqrt",
    "abs",
    "pow",
];

/// RO-07-5: why code reachable from `name` may depend on or change state
/// outside its arguments (PRNG, clock, host state, events, IO, closures), or
/// `None` when it provably does not.
pub(crate) fn hidden_state_reason(ir: &[sm_ir::IrFunction], name: &str) -> Option<String> {
    use sm_ir::IrInstr as I;
    let mut seen = BTreeSet::new();
    let mut todo = vec![name.to_string()];
    while let Some(f) = todo.pop() {
        if !seen.insert(f.clone()) {
            continue;
        }
        let Some(func) = ir.iter().find(|g| g.name == f) else {
            return Some(format!("'{f}' has no IR"));
        };
        for i in &func.instrs {
            let why = match i {
                I::Call { name: c, .. } if ir.iter().any(|g| &g.name == c) => {
                    todo.push(c.clone());
                    continue;
                }
                I::Call { name: c, .. } if PURE_BUILTINS.contains(&c.as_str()) => continue,
                I::Call { name: c, .. } => format!("builtin '{c}'"),
                I::RngSeed { .. } | I::RngNextI32 { .. } => "PRNG".to_string(),
                I::ClockRead { .. } => "clock".to_string(),
                I::GateRead { .. }
                | I::GateWrite { .. }
                | I::PulseEmit { .. }
                | I::StateQuery { .. }
                | I::StateUpdate { .. }
                | I::EventPost { .. } => "host state".to_string(),
                I::MakeClosure { .. } | I::ClosureCall { .. } => "closure".to_string(),
                _ => continue,
            };
            return Some(format!("'{f}' uses {why}"));
        }
    }
    None
}

/// RO-07-3: the first point of the deterministic edge grid (`edge_grid`)
/// whose VM run fails at `key`. Each point is run once per scope.
fn grid_hit<'g>(
    grid: &'g mut Option<Vec<GridPoint>>,
    types: &[sm_front::types::Type],
    entry: &sm_verify::VerifiedEntrySemCode<'_, '_>,
    config: ExecutionConfig,
    key: &(String, usize),
) -> Option<&'g [Value]> {
    let runs = grid.get_or_insert_with(|| {
        edge_grid(types)
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                let (_, seen) =
                    run_verified_function_semcode_observing_asserts(entry, p.clone(), config);
                (p, seen.failed)
            })
            .collect()
    });
    runs.iter()
        .find(|(_, failed)| failed.as_ref() == Some(key))
        .map(|(p, _)| p.as_slice())
}

struct Enumeration {
    held: BTreeSet<(String, usize)>,
    /// Every failing site and the arguments of its first failure.
    failures: BTreeMap<(String, usize), String>,
    resource_points: u64,
    blocked: bool,
}

/// The checker's own enumeration: no step budget (a certificate whose prover
/// ran out of budget claims nothing it could not decide).
fn enumerate(
    program: &Program,
    f: &Function,
    name: &str,
    artifact: &[u8],
    sites: &[Site],
    config: ExecutionConfig,
) -> Result<Enumeration, String> {
    let pre: BTreeSet<(String, usize)> = sites
        .iter()
        .filter(|s| s.function == name && is_requires(s))
        .map(|s| (s.function.clone(), s.pc))
        .collect();
    let domains = finite_param_points(program, f)?;
    let token = verify_semcode_token_with_quotas(artifact, config.quotas)
        .map_err(|e| format!("artifact not admitted: {e:?}"))?;
    let entry = token
        .require_entry(name)
        .map_err(|e| format!("not an entry: {e:?}"))?;
    let mut e = Enumeration {
        held: BTreeSet::new(),
        failures: BTreeMap::new(),
        resource_points: 0,
        blocked: false,
    };
    for_each_point(&domains, |point| {
        let args = point.iter().map(|p| point_value(*p)).collect();
        let (result, seen) = run_verified_function_semcode_observing_asserts(&entry, args, config);
        if seen.failed.as_ref().is_some_and(|s| pre.contains(s)) {
            return true;
        }
        e.held.extend(seen.held.into_keys());
        match end_of(&result) {
            End::Input(_) | End::Other(_) => {
                e.blocked = true;
                return false;
            }
            End::Resource(_) => e.resource_points += 1,
            _ => {}
        }
        if let Some(site) = seen.failed {
            e.failures.entry(site).or_insert_with(|| {
                format!(
                    "({})",
                    point
                        .iter()
                        .map(|p| render_point(*p))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
        }
        true
    });
    Ok(e)
}

/// SEP-W5T / RO-07-4b: what made a solver counterexample fail, from the
/// cause literals that hold in its model: wrap-around, fx truncation, f64
/// rounding or an exceptional float; otherwise the failure is in exact
/// arithmetic. (A budget exhaustion is never a counterexample: it is Unknown.)
fn cause_text(causes: Option<&Vec<&'static str>>) -> String {
    match causes {
        Some(c) if !c.is_empty() => {
            let mut c = c.clone();
            c.sort_unstable();
            c.dedup();
            format!("cause: {}", c.join(", "))
        }
        _ => "cause: exact arithmetic (no wrap, rounding or exceptional value on the failing path)"
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
fn absdiff(a: i32, b: i32) -> i32
    ensures(result >= 0)
{
    if a < b { return b - a; }
    return a - b;
}

fn clamp(x: i32, lo: i32, hi: i32) -> i32
    requires(lo <= hi)
    ensures(result >= lo && result <= hi)
{
    if x < lo { return lo; }
    if x > hi { return hi; }
    return x;
}

fn nand(a: bool, b: bool) -> bool
    ensures(result == !(a && b))
{
    if a { if b { return false; } }
    return true;
}

fn main() {
    assert(clamp(9, 0, 3) == 3);
    assert(nand(true, true) == false);
    assert(absdiff(1, 4) == 3);
    return;
}
"#;

    fn proved_fixture() -> (Vec<Site>, CheckReport) {
        let program = sm_front::parse_program(SRC).expect("parse");
        let a = analyze(
            SRC,
            &program,
            OptLevel::O0,
            Limits::default(),
            exec_config(None, sm_runtime_core::CostModel::LegacyV1),
        )
        .expect("analyze");
        let body = proof_body(&a);
        let digest = sm_format::sha256::sha256_prefixed_hex(body.as_bytes());
        let proof_doc = format!("{body}digest {digest}\n");
        let report =
            check_proof_document(&proof_doc, SRC, &program, &proof_stream(&a)).expect("valid");
        let (_, sites, _) = compile_sites(SRC, OptLevel::O0).expect("compile");
        (sites, report)
    }

    #[test]
    fn elision_is_authorized_only_by_checked_proofs_of_the_contract_kinds() {
        let (sites, r) = proved_fixture();
        let key = |s: &Site| (s.function.clone(), s.pc);
        for s in &sites {
            let authorized = r.authorized.contains(&key(s));
            match (s.function.as_str(), is_requires(s)) {
                // Program scope: main's run proves every executed site.
                ("main", _) => assert!(authorized, "{s:?}"),
                // clamp: its requires is proved on main's run (program scope).
                ("clamp", true) => assert!(authorized),
                _ => {}
            }
        }
        // absdiff's ensures sites are refuted in fn scope but hold on main's
        // run: only the program-scope proof authorizes them, for that run.
        assert!(sites
            .iter()
            .filter(|s| s.function == "absdiff")
            .any(|s| r.authorized.contains(&key(s))));
        assert!(r.refuted >= 2, "absdiff is refuted in fn scope");
    }

    #[test]
    fn eliding_authorized_sites_preserves_result_traps_and_steps() {
        let (_, r) = proved_fixture();
        let token = verify_semcode_token_with_quotas(&r.artifact, r.config.quotas).expect("token");
        let entry = token.require_entry("main").expect("main");
        let (plain, seen) =
            run_verified_function_semcode_observing_asserts(&entry, Vec::new(), r.config);
        let mut elision = sm_vm::AssertElision {
            sites: r.authorized.clone(),
            ..Default::default()
        };
        let elided = sm_vm::run_verified_function_semcode_eliding_asserts(
            &entry,
            Vec::new(),
            r.config,
            &mut elision,
        );
        assert_eq!(format!("{plain:?}"), format!("{elided:?}"));
        assert_eq!(
            seen.steps, elision.steps,
            "an elided ASSERT is still charged"
        );
        assert!(elision.elided > 0);
        // An unauthorized elision of a failing site changes the outcome: the
        // authorization is what makes elision sound.
        let bad = "fn main() { assert(1 == 2); return; }";
        let (bytes, sites, _) = compile_sites(bad, OptLevel::O0).expect("compile");
        let token = verify_semcode_token_with_quotas(&bytes, r.config.quotas).expect("token");
        let entry = token.require_entry("main").expect("main");
        let mut forced = sm_vm::AssertElision {
            sites: sites.iter().map(|s| (s.function.clone(), s.pc)).collect(),
            ..Default::default()
        };
        let out = sm_vm::run_verified_function_semcode_eliding_asserts(
            &entry,
            Vec::new(),
            r.config,
            &mut forced,
        );
        assert!(out.is_ok(), "the forced elision hides the failure");
        let (plain, _) =
            run_verified_function_semcode_observing_asserts(&entry, Vec::new(), r.config);
        assert!(plain.is_err());
    }
}
