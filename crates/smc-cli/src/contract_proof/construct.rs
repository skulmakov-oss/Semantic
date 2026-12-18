//! Contextual counterexamples only. A generated closure is a value returned by
//! the verified VM, never a guessed function name or a certificate-supplied body.

use super::*;
use crate::contract_symbolic::construction_inputs;
use crate::executable_bundle::render_type;
use sm_format::semcode_decode::decode_semcode;
use sm_front::types::Type;

pub(super) const METHOD: &str = "construct-v1";
const POINTS: usize = 1024;

struct Choice {
    factory: Option<String>,
    inputs: Vec<Value>,
}

struct Plan {
    bytes: Vec<u8>,
    hash: String,
    domains: Vec<Vec<Choice>>,
}

fn preserves(original: &[u8], extended: &[u8]) -> Option<()> {
    let a = decode_semcode(original).ok()?;
    let b = decode_semcode(extended).ok()?;
    let blocks: BTreeMap<_, _> = b
        .functions
        .iter()
        .map(|f| (&f.name, f.code_slice))
        .collect();
    (a.header == b.header
        && a.adt_descriptors == b.adt_descriptors
        && a.evr0.is_none()
        && b.evr0.is_none()
        && blocks.len() == b.functions.len()
        && a.functions
            .iter()
            .all(|f| blocks.get(&f.name) == Some(&f.code_slice)))
    .then_some(())
}

impl Plan {
    fn new(
        source: &str,
        program: &Program,
        opt: OptLevel,
        original: &[u8],
        name: &str,
        config: ExecutionConfig,
    ) -> Option<Self> {
        verify_semcode_token_with_quotas(original, config.quotas)
            .ok()?
            .require_entry(name)
            .ok()?;
        let types = param_types(program, name)?;
        if types.len() > 8 || !types.iter().any(|t| matches!(t, Type::Closure(_))) {
            return None;
        }
        let d = decls(program);
        let ty = |t| render_type(&program.arena, t);
        let mut extended = source.to_owned();
        let mut domains = Vec::new();
        let mut serial = 0usize;
        for t in &types {
            let mut choices = Vec::new();
            if let Type::Closure(c) = t {
                // Source fragments come exclusively from this grammar and the
                // original parsed types. Never splice in a witness or a value.
                let mut add = |args: String, body: &str, points: Vec<Vec<Value>>| {
                    if points.is_empty() {
                        return;
                    }
                    let factory = loop {
                        let fresh = format!("smwitness{serial}");
                        serial += 1;
                        if find_fn(program, &fresh).is_none() {
                            break fresh;
                        }
                    };
                    let out = ty(t);
                    extended.push_str(&format!(
                        "\nfn {factory}({args}) -> {out} {{ let built: {out} = ({body}); return built; }}\n"
                    ));
                    choices.extend(points.into_iter().map(|inputs| Choice {
                        factory: Some(factory.clone()),
                        inputs,
                    }));
                };
                let use_cap = |t| {
                    construction_inputs(t, &d)
                        .into_iter()
                        .map(|v| vec![v])
                        .collect()
                };
                add(format!("cap: {}", ty(&c.ret)), "x => cap", use_cap(&c.ret));
                if c.param == c.ret {
                    add(String::new(), "x => x", vec![vec![]]);
                }
                match (c.param.as_ref(), c.ret.as_ref()) {
                    (Type::I32, Type::I32) => {
                        for body in ["x => x + cap", "x => x - cap", "x => x * cap"] {
                            add("cap: i32".into(), body, use_cap(&Type::I32));
                        }
                        let mut pairs = Vec::new();
                        for a in [1, -1, 2, 7] {
                            for b in [1, -1, 2, 7] {
                                pairs.push(vec![Value::I32(a), Value::I32(b)]);
                            }
                        }
                        add(
                            "scale: i32, bias: i32".into(),
                            "x => x * scale + bias",
                            pairs,
                        );
                    }
                    (Type::I32, Type::Bool) => {
                        for body in ["x => x == cap", "x => x < cap"] {
                            add("cap: i32".into(), body, use_cap(&Type::I32));
                        }
                    }
                    (Type::Bool, Type::Bool) => add(String::new(), "x => !x", vec![vec![]]),
                    (Type::Tuple(ts), Type::I32) if ts == &[Type::I32, Type::I32] => {
                        add(String::new(), "(a, b) => a + b", vec![vec![]]);
                    }
                    _ => {}
                }
            } else {
                choices.extend(construction_inputs(t, &d).into_iter().map(|v| Choice {
                    factory: None,
                    inputs: vec![v],
                }));
            }
            if choices.is_empty() {
                return None;
            }
            domains.push(choices);
        }
        let (bytes, _) =
            compile_program_to_semcode_and_ir(&extended, CompileProfile::RustLike, opt).ok()?;
        preserves(original, &bytes)?;
        let dec = decode_semcode(&bytes).ok()?;
        let sig_lens: BTreeMap<_, _> = dec
            .functions
            .iter()
            .filter_map(|f| Some((f.name.as_str(), f.signature.as_ref()?.families.len())))
            .collect();
        if sig_lens.get(name).copied() != Some(types.len()) {
            return None;
        }
        for domain in &domains {
            for choice in domain {
                if let Some(factory) = &choice.factory {
                    if sig_lens.get(factory.as_str()).copied() != Some(choice.inputs.len()) {
                        return None;
                    }
                }
            }
        }
        let hash = sm_format::sha256::sha256_prefixed_hex(&bytes);
        Some(Self {
            bytes,
            hash,
            domains,
        })
    }

    /// Grow all axes together. At each enlargement repeat just the old
    /// zero-face with the new coordinate. No unbounded Cartesian product.
    fn points(&self, limit: usize) -> Vec<Vec<usize>> {
        let mut points = vec![vec![0; self.domains.len()]];
        for k in 1..self.domains.iter().map(Vec::len).max().unwrap_or(0) {
            for (i, domain) in self.domains.iter().enumerate() {
                if k >= domain.len() {
                    continue;
                }
                for j in 0..points.len() {
                    if points.len() >= limit {
                        return points;
                    }
                    if points[j][i] == 0 {
                        let mut next = points[j].clone();
                        next[i] = k;
                        points.push(next);
                    }
                }
            }
        }
        points
    }

    /// Reserve a complete invocation before dispatch and debit actual
    /// Steps even if the factory traps. Every entry has a fresh VM profile.
    fn point(
        &self,
        picks: &[usize],
        token: &sm_verify::VerifiedSemCode<'_>,
        config: ExecutionConfig,
        left: &mut u64,
    ) -> Option<Vec<Value>> {
        if picks.len() != self.domains.len()
            || picks.iter().zip(&self.domains).any(|(p, d)| *p >= d.len())
        {
            return None;
        }
        let mut args = Vec::new();
        for (domain, &i) in self.domains.iter().zip(picks) {
            let choice = &domain[i];
            let value = if let Some(factory) = &choice.factory {
                if *left < config.quotas.max_steps as u64 {
                    return None;
                }
                let entry = token.require_entry(factory).ok()?;
                let (result, seen) = run_verified_function_semcode_observing_asserts(
                    &entry,
                    choice.inputs.clone(),
                    config,
                );
                *left = left.saturating_sub(seen.steps as u64);
                let closure @ Value::Closure(_) = result.ok()? else {
                    return None;
                };
                closure
            } else {
                choice.inputs[0].clone()
            };
            args.push(value);
        }
        Some(args)
    }

    fn witness(&self, picks: &[usize], build: u64, run: usize, args: &str) -> String {
        let ids = picks
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",");
        format!("{METHOD}|{}|{ids}|{build}|{run}|{args}", self.hash)
    }
}

pub(super) fn search(
    ctx: &ScopeCtx<'_>,
    source: &str,
    opt: OptLevel,
    name: &str,
    limits: Limits,
    out: &mut [Finding],
) {
    let scope = format!("fn {name}");
    let mut pending: Vec<_> = out
        .iter_mut()
        .filter(|f| {
            let s = &ctx.sites[f.site];
            f.scope == scope
                && f.verdict == Verdict::Unknown
                && s.function == name
                && s.origin.is_some()
                && !is_requires(s)
        })
        .collect();
    if pending.is_empty() || limits.max_points == 0 {
        return;
    }
    let Some(plan) = Plan::new(source, ctx.program, opt, ctx.artifact, name, ctx.config) else {
        return;
    };
    let Ok(token) = verify_semcode_token_with_quotas(&plan.bytes, ctx.config.quotas) else {
        return;
    };
    let Ok(entry) = token.require_entry(name) else {
        return;
    };
    let mut left = limits.max_steps;
    for picks in plan.points(limits.max_points.min(POINTS as u64) as usize) {
        let before = left;
        let Some(args) = plan.point(&picks, &token, ctx.config, &mut left) else {
            continue;
        };
        if left < ctx.config.quotas.max_steps as u64 {
            break;
        }
        let build = before - left;
        let rendered = render_args(&args);
        let (result, seen) =
            run_verified_function_semcode_observing_asserts(&entry, args, ctx.config);
        left = left.saturating_sub(seen.steps as u64);
        if !matches!(end_of(&result), End::AssertFailed) {
            continue;
        }
        if let Some(i) = pending.iter().position(|f| {
            let s = &ctx.sites[f.site];
            seen.failed.as_ref() == Some(&(s.function.clone(), s.pc))
        }) {
            let f = pending.swap_remove(i);
            f.verdict = Verdict::Refuted;
            f.method = METHOD;
            f.witness = Some(plan.witness(&picks, build, seen.steps, &rendered));
            f.detail = "contextual counterexample in verified extension with byte-identical original functions".into();
            if pending.is_empty() {
                break;
            }
        }
    }
}

/// Validate one recipe. Do not enumerate points or rely on the prover's
/// chosen ordering, rendered value, closure name, captures or reported cost.
pub(super) fn check(
    source: &str,
    program: &Program,
    opt: OptLevel,
    artifact: &[u8],
    config: ExecutionConfig,
    site: &Site,
    witness: &str,
) -> bool {
    let Some(ids) = witness.split('|').nth(2).filter(|ids| ids.len() <= 64) else {
        return false;
    };
    let Ok(picks) = ids
        .split(',')
        .map(str::parse)
        .collect::<Result<Vec<usize>, _>>()
    else {
        return false;
    };
    let Some(plan) = Plan::new(source, program, opt, artifact, &site.function, config) else {
        return false;
    };
    let Ok(token) = verify_semcode_token_with_quotas(&plan.bytes, config.quotas) else {
        return false;
    };
    let mut left = Limits::default().max_steps;
    let Some(args) = plan.point(&picks, &token, config, &mut left) else {
        return false;
    };
    if left < config.quotas.max_steps as u64 {
        return false;
    }
    let build = Limits::default().max_steps - left;
    let Ok(entry) = token.require_entry(&site.function) else {
        return false;
    };
    let rendered = render_args(&args);
    let (result, seen) = run_verified_function_semcode_observing_asserts(&entry, args, config);
    matches!(end_of(&result), End::AssertFailed)
        && seen.failed == Some((site.function.clone(), site.pc))
        && witness == plan.witness(&picks, build, seen.steps, &rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
fn pair(f: Closure(i32 -> i32), g: Closure(i32 -> i32)) -> i32 {
    let a = f(1);
    let b = g(2);
    assert(a == b);
    return a;
}
fn main() { return; }
"#;

    #[test]
    fn contextual_embedding_keeps_code_and_reserves_each_invocation() {
        let p = sm_front::parse_program(SRC).unwrap();
        let config = exec_config(Some(200), sm_runtime_core::CostModel::LegacyV1);
        let opt = OptLevel::O0;
        let (bytes, sites, ir) = compile_sites(SRC, opt).unwrap();
        let plan = Plan::new(SRC, &p, opt, &bytes, "pair", config).unwrap();
        let (other, _, _) = compile_sites(&SRC.replace("f(1)", "f(3)"), opt).unwrap();
        assert!(preserves(&other, &plan.bytes).is_none());
        let token = verify_semcode_token_with_quotas(&plan.bytes, config.quotas).unwrap();
        let mut left = 400;
        let args = plan.point(&[0, 0], &token, config, &mut left).unwrap();
        assert!(matches!(
            args.as_slice(),
            [Value::Closure(_), Value::Closure(_)]
        ));
        let spent = 400 - left;
        assert!(spent > 0);
        let mut short = 200;
        assert!(plan.point(&[0, 0], &token, config, &mut short).is_none());
        let first = 200 - short;
        assert!(first > 0 && first < spent);
        let mut exact = 200 + first;
        assert!(plan.point(&[0, 0], &token, config, &mut exact).is_some());
        let mut below = 200 + first - 1;
        assert!(plan.point(&[0, 0], &token, config, &mut below).is_none());
        assert_eq!(below, 199);
        let mut invalid = 400;
        assert!(plan
            .point(&[0, usize::MAX], &token, config, &mut invalid)
            .is_none());
        assert_eq!(invalid, 400);

        let mut missing = sites.clone();
        missing[0].origin = None;
        let ctx = ScopeCtx {
            program: &p,
            artifact: &bytes,
            sites: &missing,
            ir: &ir,
            config,
        };
        let mut f = [Finding {
            scope: "fn pair".into(),
            site: 0,
            verdict: Verdict::Unknown,
            method: "sym-abs",
            witness: None,
            detail: String::new(),
        }];
        search(&ctx, SRC, opt, "pair", Limits::default(), &mut f);
        assert_eq!(f[0].verdict, Verdict::Unknown);
        let ctx = ScopeCtx {
            sites: &sites,
            ..ctx
        };
        search(
            &ctx,
            SRC,
            opt,
            "pair",
            Limits {
                max_points: 1,
                max_steps: 400,
            },
            &mut f,
        );
        assert_eq!(f[0].verdict, Verdict::Unknown);
        search(&ctx, SRC, opt, "pair", Limits::default(), &mut f);
        assert_eq!(f[0].verdict, Verdict::Refuted);
    }
}
