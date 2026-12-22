//! SEP-W5 / GAP-09: deterministic metaprogramming (v1).
//!
//! Normative description: `docs/spec/metaprogramming_v1.md`. Three mechanisms,
//! all pure functions of the source (no host access, no plugins):
//!
//! * top-level `const NAME: T = expr;`: `expr` is evaluated at compile time by
//!   the bounded, effect-free interpreter of `contract_static` (fuel and depth
//!   limited); the value becomes a literal `const` at the head of every
//!   function body that mentions `NAME`, so ordinary scoping and shadowing apply;
//! * `derive(Show, Eq, Schema)` before a `record`/`enum` generates plain
//!   functions (`Name_show`, `Name_eq`, `Name_schema`, `Name_fields` /
//!   `Name_variants`, `Name_tag`). Generic types take one explicit closure per
//!   type parameter (`show_T`, `eq_T`);
//! * declarative macros `macro name(a, b) { stmts; tail }` invoked as
//!   `name!(x, y)`: each argument is evaluated once into a hygienic binding and
//!   every local name in the template is renamed apart (`x#m<k>`; `#` cannot
//!   occur in source identifiers), so neither side can capture the other.
//!
//! Expansion is token-level and deterministic. Generated tokens carry the source
//! position of the `derive` / invocation token (provenance), and every result
//! is type-checked as ordinary code.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::types::{
    Expr, FrontendError, Function, NumericLiteral, Program, Stmt, StmtId, SymbolId, Token,
    TokenKind as K, Type,
};

/// Total macro invocations expanded per program.
pub const MAX_MACRO_EXPANSIONS: usize = 4096;
/// Token budget of the expanded program.
pub const MAX_EXPANDED_TOKENS: usize = 1 << 20;

fn err(pos: usize, message: String) -> FrontendError {
    FrontendError {
        detail: None,
        pos,
        message,
    }
}

fn is_layout(k: K) -> bool {
    matches!(k, K::Indent | K::Dedent | K::Newline)
}

/// Index of the first non-layout token at or after `i`.
fn nx(t: &[Token], mut i: usize) -> usize {
    while i < t.len() && is_layout(t[i].kind) {
        i += 1;
    }
    i
}

fn kind_at(t: &[Token], i: usize) -> Option<K> {
    t.get(i).map(|t| t.kind)
}

fn is_ident(t: &[Token], i: usize, text: &str) -> bool {
    t.get(i)
        .is_some_and(|t| t.kind == K::Ident && t.text == text)
}

/// Index of the token closing the group opened at `open`.
fn close_of(t: &[Token], open: usize) -> Result<usize, FrontendError> {
    let mut depth = 0i32;
    for (j, tok) in t.iter().enumerate().skip(open) {
        match tok.kind {
            K::LParen | K::LBrace | K::LBracket => depth += 1,
            K::RParen | K::RBrace | K::RBracket => {
                depth -= 1;
                if depth == 0 {
                    return Ok(j);
                }
            }
            _ => {}
        }
    }
    Err(err(
        t[open].pos,
        "unbalanced delimiter in macro or derive".into(),
    ))
}

/// Splits `t[from..to]` at depth-0 commas, dropping layout tokens.
fn split_commas(t: &[Token], from: usize, to: usize) -> Vec<Vec<Token>> {
    let mut out = vec![Vec::new()];
    let mut depth = 0i32;
    for tok in &t[from..to] {
        match tok.kind {
            K::LParen | K::LBrace | K::LBracket | K::LAngle => depth += 1,
            K::RParen | K::RBrace | K::RBracket | K::RAngle => depth -= 1,
            K::Comma if depth == 0 => {
                out.push(Vec::new());
                continue;
            }
            k if is_layout(k) => continue,
            _ => {}
        }
        out.last_mut().expect("non-empty").push(tok.clone());
    }
    if out.len() == 1 && out[0].is_empty() {
        out.clear();
    }
    out
}

struct Macro {
    params: Vec<String>,
    body: Vec<Token>,
}

#[derive(Clone)]
struct Decl {
    is_enum: bool,
    name: String,
    tparams: Vec<String>,
    /// record: (field, [type]); enum: (variant, payload types)
    members: Vec<(String, Vec<Vec<String>>)>,
    /// Payload field names per variant (schema tagged unions); empty when the
    /// payload is positional (ordinary enums) and for records.
    pnames: Vec<Vec<String>>,
    /// `schema .. version(k)`; 0 for records, enums and unversioned schemas.
    version: u32,
}

/// Expands `derive` and `macro` forms. Streams without them are returned unchanged.
pub(crate) fn expand_tokens(tokens: Vec<Token>) -> Result<Vec<Token>, FrontendError> {
    let has_meta = tokens.windows(2).any(|w| {
        w[0].kind == K::Ident
            && ((matches!(w[0].text.as_str(), "derive" | "macro")) || w[1].kind == K::Bang)
            || (w[0].kind == K::Ident && w[0].text == "units")
    });
    if !has_meta {
        return Ok(tokens);
    }
    let t = expand_macro_rules(tokens)?;
    let mut out: Vec<Token> = Vec::with_capacity(t.len());
    let mut macros: BTreeMap<String, Macro> = BTreeMap::new();
    let mut derives: Vec<(Token, Vec<String>, Decl)> = Vec::new();
    let mut depth = 0i32;
    let mut units_seen = false;
    let mut i = 0;
    while i < t.len() {
        let j = nx(&t, i + 1);
        if depth == 0 && is_ident(&t, i, "macro") && kind_at(&t, j) == Some(K::Ident) {
            let name = t[j].text.clone();
            let lp = nx(&t, j + 1);
            if kind_at(&t, lp) != Some(K::LParen) {
                return Err(err(t[i].pos, format!("macro '{name}': expected '('")));
            }
            let rp = close_of(&t, lp)?;
            let mut params = Vec::new();
            for p in split_commas(&t, lp + 1, rp) {
                match p.as_slice() {
                    [tok] if tok.kind == K::Ident => params.push(tok.text.clone()),
                    _ => {
                        return Err(err(
                            t[i].pos,
                            format!("macro '{name}': parameters must be plain identifiers"),
                        ))
                    }
                }
            }
            let lb = nx(&t, rp + 1);
            if kind_at(&t, lb) != Some(K::LBrace) {
                return Err(err(
                    t[i].pos,
                    format!("macro '{name}': expected a '{{ ... }}' template"),
                ));
            }
            let rb = close_of(&t, lb)?;
            let body = t[lb + 1..rb]
                .iter()
                .filter(|x| !is_layout(x.kind))
                .cloned()
                .collect();
            if macros
                .insert(name.clone(), Macro { params, body })
                .is_some()
            {
                return Err(err(t[i].pos, format!("macro '{name}' is defined twice")));
            }
            i = rb + 1;
            continue;
        }
        let after_fn = out.last().is_some_and(|p: &Token| p.kind == K::KwFn);
        if depth == 0 && !after_fn && is_ident(&t, i, "units") {
            let mut b = j;
            let mut version = 0u32;
            if is_ident(&t, j, "version") {
                let lp = nx(&t, j + 1);
                let rp = close_of(&t, lp)?;
                version = t
                    .get(nx(&t, lp + 1))
                    .and_then(|x| x.text.parse().ok())
                    .ok_or_else(|| err(t[i].pos, "units version must be a u32".into()))?;
                b = nx(&t, rp + 1);
            }
            if kind_at(&t, b) == Some(K::LBrace) {
                if units_seen {
                    return Err(err(
                        t[i].pos,
                        "a program has at most one units block".into(),
                    ));
                }
                units_seen = true;
                let rb = close_of(&t, b)?;
                let src = gen_units(&t[b + 1..rb], version, &t).map_err(|m| err(t[i].pos, m))?;
                let mut gen = crate::lexer::lex_tokens(&src).map_err(|e| {
                    err(
                        t[i].pos,
                        format!("units: internal generation error: {}", e.message),
                    )
                })?;
                for g in &mut gen {
                    g.pos = t[i].pos;
                    g.mark = t[i].mark;
                }
                out.extend(gen);
                i = nx(&t, rb + 1);
                continue;
            }
        }
        if depth == 0 && !after_fn && is_ident(&t, i, "derive") && kind_at(&t, j) == Some(K::LParen)
        {
            let rp = close_of(&t, j)?;
            let mut traits = Vec::new();
            for p in split_commas(&t, j + 1, rp) {
                match p.as_slice() {
                    [tok] if matches!(tok.text.as_str(), "Show" | "Eq" | "Schema" | "Reflect" | "Codec") => {
                        traits.push(tok.text.clone())
                    }
                    _ => {
                        return Err(err(
                            t[i].pos,
                            "derive supports only Show, Eq, Schema, Reflect and Codec (or a declared derive_macro)".to_string(),
                        ))
                    }
                }
            }
            let d = nx(&t, rp + 1);
            let decl = parse_decl(&t, d).ok_or_else(|| {
                err(
                    t[i].pos,
                    "derive must precede a record or enum declaration".into(),
                )
            })?;
            derives.push((t[i].clone(), traits, decl));
            i = d;
            continue;
        }
        match t[i].kind {
            K::LBrace => depth += 1,
            K::RBrace => depth -= 1,
            _ => {}
        }
        out.push(t[i].clone());
        i += 1;
    }
    expand_invocations(&mut out, &macros)?;
    let shows: BTreeSet<String> = derives
        .iter()
        .filter(|(_, tr, d)| d.tparams.is_empty() && tr.iter().any(|x| x == "Show"))
        .map(|(_, _, d)| d.name.clone())
        .collect();
    let eqs: BTreeSet<String> = derives
        .iter()
        .filter(|(_, tr, d)| d.tparams.is_empty() && tr.iter().any(|x| x == "Eq"))
        .map(|(_, _, d)| d.name.clone())
        .collect();
    let reflects: BTreeSet<String> = derives
        .iter()
        .filter(|(_, tr, d)| d.tparams.is_empty() && tr.iter().any(|x| x == "Reflect"))
        .map(|(_, _, d)| d.name.clone())
        .collect();
    let codecs: BTreeSet<String> = derives
        .iter()
        .filter(|(_, tr, _)| tr.iter().any(|x| x == "Codec"))
        .map(|(_, _, d)| d.name.clone())
        .collect();
    if let Some((origin, _, _)) = derives
        .iter()
        .find(|(_, tr, _)| tr.iter().any(|x| x == "Codec"))
    {
        let mut gen = crate::lexer::lex_tokens(CODEC_PRELUDE)?;
        for g in &mut gen {
            g.pos = origin.pos;
            g.mark = origin.mark;
        }
        out.extend(gen);
    }
    if let Some((origin, _, _)) = derives
        .iter()
        .find(|(_, tr, _)| tr.iter().any(|x| x == "Reflect"))
    {
        let mut gen = crate::lexer::lex_tokens(REFLECTED_DECL)?;
        for g in &mut gen {
            g.pos = origin.pos;
            g.mark = origin.mark;
        }
        out.extend(gen);
    }
    let codec_decls: Vec<&Decl> = derives
        .iter()
        .filter(|(_, tr, _)| tr.iter().any(|x| x == "Codec"))
        .map(|(_, _, d)| d)
        .collect();
    let mut cg = CodecGen {
        codecs: &codecs,
        decls: &codec_decls,
        program: &t,
        done: BTreeSet::new(),
        extra: String::new(),
    };
    for (origin, traits, decl) in &derives {
        let mut text = String::new();
        for tr in traits {
            let src = match tr.as_str() {
                "Show" => gen_show(decl, &shows),
                "Eq" => gen_eq(decl, &eqs),
                "Reflect" => gen_reflect(decl, &shows, &reflects, &codecs),
                "Codec" => gen_codec(decl, &mut cg),
                _ => Ok(gen_schema(decl)),
            }
            .map_err(|m| err(origin.pos, format!("derive({tr}) for '{}': {m}", decl.name)))?;
            text.push_str(&src);
            text.push('\n');
        }
        let mut gen = crate::lexer::lex_tokens(&text).map_err(|e| {
            err(
                origin.pos,
                format!("derive: internal generation error: {}", e.message),
            )
        })?;
        for g in &mut gen {
            g.pos = origin.pos;
            g.mark = origin.mark;
        }
        out.extend(gen);
    }
    if out.len() > MAX_EXPANDED_TOKENS {
        return Err(err(
            0,
            format!("expanded program exceeds {MAX_EXPANDED_TOKENS} tokens"),
        ));
    }
    Ok(out)
}

fn expand_invocations(
    out: &mut Vec<Token>,
    macros: &BTreeMap<String, Macro>,
) -> Result<(), FrontendError> {
    let mut count = 0usize;
    let mut i = 0;
    while i < out.len() {
        let b = nx(out, i + 1);
        let lp = nx(out, b + 1);
        if out[i].kind == K::Ident
            && kind_at(out, b) == Some(K::Bang)
            && kind_at(out, lp) == Some(K::LParen)
        {
            let origin = out[i].clone();
            let Some(m) = macros.get(&origin.text) else {
                return Err(err(origin.pos, format!("unknown macro '{}'", origin.text)));
            };
            let rp = close_of(out, lp)?;
            let args = split_commas(out, lp + 1, rp);
            if args.len() != m.params.len() || args.iter().any(Vec::is_empty) {
                return Err(err(
                    origin.pos,
                    format!(
                        "macro '{}' takes {} argument(s), got {}",
                        origin.text,
                        m.params.len(),
                        args.len()
                    ),
                ));
            }
            count += 1;
            if count > MAX_MACRO_EXPANSIONS {
                return Err(err(origin.pos, format!("macro expansion limit ({MAX_MACRO_EXPANSIONS}) exceeded (recursive macro?)")));
            }
            let exp = instantiate(m, args, count, &origin);
            out.splice(i..=rp, exp);
            if out.len() > MAX_EXPANDED_TOKENS {
                return Err(err(
                    origin.pos,
                    format!("expanded program exceeds {MAX_EXPANDED_TOKENS} tokens"),
                ));
            }
            continue;
        }
        i += 1;
    }
    Ok(())
}

/// Names that are never renamed: contextual keywords and builtin type names.
const KEEP: [&str; 16] = [
    "mut", "self", "Self", "as", "text", "i8", "i16", "i64", "u8", "u16", "u64", "f64", "quad",
    "fx", "result", "_",
];

fn instantiate(m: &Macro, args: Vec<Vec<Token>>, k: usize, origin: &Token) -> Vec<Token> {
    let at = |kind: K, text: &str| Token {
        kind,
        text: text.to_string(),
        pos: origin.pos,
        mark: origin.mark,
    };
    let rename = |s: &str| format!("{s}#m{k}");
    let mut v = vec![at(K::LParen, "("), at(K::LBrace, "{")];
    for (p, arg) in m.params.iter().zip(args) {
        v.push(at(K::KwLet, "let"));
        v.push(at(K::Ident, &rename(p)));
        v.push(at(K::Assign, "="));
        v.push(at(K::LParen, "("));
        v.extend(arg);
        v.push(at(K::RParen, ")"));
        v.push(at(K::Semi, ";"));
    }
    let b = &m.body;
    for (j, tok) in b.iter().enumerate() {
        let mut tok = tok.clone();
        tok.pos = origin.pos;
        tok.mark = origin.mark;
        if tok.kind == K::Ident {
            let prev = j.checked_sub(1).map(|p| b[p].kind);
            let next = b.get(j + 1).map(|n| n.kind);
            let binder = matches!(prev, Some(K::KwLet | K::KwFor))
                || (prev == Some(K::Ident)
                    && j >= 2
                    && b[j - 1].text == "mut"
                    && b[j - 2].kind == K::KwLet);
            let keep = !m.params.contains(&tok.text)
                && !binder
                && (matches!(prev, Some(K::Dot | K::PathSep))
                    || matches!(next, Some(K::LParen | K::Bang | K::PathSep | K::Colon))
                    || tok.text.starts_with(|c: char| c.is_ascii_uppercase())
                    || KEEP.contains(&tok.text.as_str()));
            let field = matches!(prev, Some(K::Dot | K::PathSep));
            if !keep && !field {
                tok.text = rename(&tok.text);
            }
        }
        v.push(tok);
    }
    v.push(at(K::RBrace, "}"));
    v.push(at(K::RParen, ")"));
    v
}

fn parse_decl(t: &[Token], i: usize) -> Option<Decl> {
    // SEP-W5S / RO-09-5: `[role] schema` declarations derive like the type
    // they are (record-shaped: a record; tagged union: an enum).
    let i = if kind_at(t, i)? == K::Ident && kind_at(t, nx(t, i + 1)) == Some(K::KwSchema) {
        nx(t, i + 1)
    } else {
        i
    };
    if kind_at(t, i)? == K::KwSchema {
        return parse_schema_decl(t, i);
    }
    let is_enum = match kind_at(t, i)? {
        K::KwEnum => true,
        K::KwRecord => false,
        _ => return None,
    };
    let mut j = nx(t, i + 1);
    let name = (kind_at(t, j)? == K::Ident).then(|| t[j].text.clone())?;
    j = nx(t, j + 1);
    let mut tparams = Vec::new();
    if kind_at(t, j)? == K::LAngle {
        j = nx(t, j + 1);
        while kind_at(t, j)? != K::RAngle {
            match kind_at(t, j)? {
                K::Ident | K::QuadN | K::QuadF | K::QuadT | K::QuadS => {
                    tparams.push(t[j].text.clone())
                }
                K::Comma => {}
                _ => return None,
            }
            j = nx(t, j + 1);
        }
        j = nx(t, j + 1);
    }
    if kind_at(t, j)? != K::LBrace {
        return None;
    }
    let end = close_of(t, j).ok()?;
    let mut members = Vec::new();
    let mut items = split_commas(t, j + 1, end);
    // A trailing comma after the last member is valid declaration syntax.
    if items.last().is_some_and(Vec::is_empty) {
        items.pop();
    }
    for item in items {
        let texts: Vec<String> = item.iter().map(|x| x.text.clone()).collect();
        let (first, rest) = texts.split_first()?;
        if is_enum {
            let payload = if rest.is_empty() {
                Vec::new()
            } else {
                if rest.first()? != "(" || rest.last()? != ")" {
                    return None;
                }
                let inner = &item[2..item.len() - 1];
                split_commas(inner, 0, inner.len())
                    .into_iter()
                    .map(|ty| ty.into_iter().map(|x| x.text).collect())
                    .collect()
            };
            members.push((first.clone(), payload));
        } else {
            if rest.first()? != ":" || rest.len() < 2 {
                return None;
            }
            members.push((first.clone(), vec![rest[1..].to_vec()]));
        }
    }
    Some(Decl {
        is_enum,
        name,
        tparams,
        members,
        pnames: Vec::new(),
        version: 0,
    })
}

/// A schema declaration `schema N [version(k)] { .. }` as a [`Decl`]: the
/// members of a tagged union are its variants, each with its field types in
/// declaration order (the payload of the schema's enum type).
fn parse_schema_decl(t: &[Token], i: usize) -> Option<Decl> {
    let mut j = nx(t, i + 1);
    let name = (kind_at(t, j)? == K::Ident).then(|| t[j].text.clone())?;
    j = nx(t, j + 1);
    let mut version = 0u32;
    if is_ident(t, j, "version") {
        let lp = nx(t, j + 1);
        version = t.get(nx(t, lp + 1))?.text.parse().ok()?;
        j = nx(t, close_of(t, lp).ok()? + 1);
    }
    if kind_at(t, j)? != K::LBrace {
        return None;
    }
    let end = close_of(t, j).ok()?;
    let mut items = split_commas(t, j + 1, end);
    if items.last().is_some_and(Vec::is_empty) {
        items.pop();
    }
    let field_ty = |f: &[Token]| -> Option<Vec<String>> {
        (f.len() >= 3 && f[1].kind == K::Colon)
            .then(|| f[2..].iter().map(|x| x.text.clone()).collect())
    };
    let is_enum = items
        .first()
        .is_some_and(|it| it.get(1).map(|x| x.kind) == Some(K::LBrace));
    let mut members = Vec::new();
    let mut pnames = Vec::new();
    for item in items {
        let first = item.first()?.text.clone();
        if is_enum {
            if item.get(1)?.kind != K::LBrace || item.last()?.kind != K::RBrace {
                return None;
            }
            let inner = &item[2..item.len() - 1];
            let mut fs = split_commas(inner, 0, inner.len());
            if fs.last().is_some_and(Vec::is_empty) {
                fs.pop();
            }
            let tys = fs.iter().map(|f| field_ty(f)).collect::<Option<Vec<_>>>()?;
            pnames.push(fs.iter().map(|f| f[0].text.clone()).collect());
            members.push((first, tys));
        } else {
            members.push((first, vec![field_ty(&item)?]));
        }
    }
    Some(Decl {
        is_enum,
        name,
        tparams: Vec::new(),
        members,
        pnames: if is_enum { pnames } else { Vec::new() },
        version,
    })
}

fn pretty(ty: &[String]) -> String {
    let mut s = String::new();
    for x in ty {
        match x.as_str() {
            "," => s.push_str(", "),
            "->" => s.push_str(" -> "),
            _ => s.push_str(x),
        }
    }
    s
}

fn self_ty(d: &Decl) -> String {
    if d.tparams.is_empty() {
        d.name.clone()
    } else {
        format!("{}<{}>", d.name, d.tparams.join(", "))
    }
}

fn generics(d: &Decl) -> String {
    if d.tparams.is_empty() {
        String::new()
    } else {
        format!("<{}>", d.tparams.join(", "))
    }
}

const SHOW_PRIMS: [&str; 11] = [
    "i32", "u32", "i8", "i16", "i64", "u8", "u16", "u64", "bool", "f64", "quad",
];

fn show_of(d: &Decl, ty: &[String], v: &str, shows: &BTreeSet<String>) -> Result<String, String> {
    if let [t] = ty {
        if SHOW_PRIMS.contains(&t.as_str()) {
            return Ok(format!("to_text({v})"));
        }
        if t == "text" {
            return Ok(v.to_string());
        }
        if d.tparams.contains(t) {
            return Ok(format!("show_{t}({v})"));
        }
        if shows.contains(t) {
            return Ok(format!("{t}_show({v})"));
        }
    }
    Err(format!(
        "type '{}' has no Show (supported: primitives, text, type parameters, non-generic types deriving Show)",
        pretty(ty)
    ))
}

fn eq_of(
    d: &Decl,
    ty: &[String],
    a: &str,
    b: &str,
    eqs: &BTreeSet<String>,
) -> Result<String, String> {
    if let [t] = ty {
        if SHOW_PRIMS.contains(&t.as_str()) || t == "text" {
            return Ok(format!("({a} == {b})"));
        }
        if d.tparams.contains(t) {
            return Ok(format!("eq_{t}(({a}, {b}))"));
        }
        if eqs.contains(t) {
            return Ok(format!("{t}_eq({a}, {b})"));
        }
    }
    Err(format!(
        "type '{}' has no Eq (supported: primitives, text, type parameters, non-generic types deriving Eq)",
        pretty(ty)
    ))
}

fn binders(prefix: &str, n: usize) -> String {
    (0..n)
        .map(|i| format!("{prefix}{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn gen_show(d: &Decl, shows: &BTreeSet<String>) -> Result<String, String> {
    let dicts: String = d
        .tparams
        .iter()
        .map(|t| format!(", show_{t}: Closure({t} -> text)"))
        .collect();
    let (n, g, s) = (&d.name, generics(d), self_ty(d));
    if !d.is_enum {
        let mut parts = Vec::new();
        for (f, ty) in &d.members {
            parts.push(format!(
                "\"{f}: \" + {}",
                show_of(d, &ty[0], &format!("v.{f}"), shows)?
            ));
        }
        let body = if parts.is_empty() {
            format!("\"{n} {{}}\"")
        } else {
            format!("\"{n} {{ \" + {} + \" }}\"", parts.join(" + \", \" + "))
        };
        return Ok(format!(
            "fn {n}_show{g}(v: {s}{dicts}) -> text {{ return {body}; }}"
        ));
    }
    let mut arms = String::new();
    for (vn, tys) in &d.members {
        if tys.is_empty() {
            arms.push_str(&format!("{n}::{vn} => {{ return \"{vn}\"; }} "));
            continue;
        }
        let mut parts = Vec::new();
        for (i, ty) in tys.iter().enumerate() {
            parts.push(show_of(d, ty, &format!("p{i}"), shows)?);
        }
        arms.push_str(&format!(
            "{n}::{vn}({}) => {{ return \"{vn}(\" + {} + \")\"; }} ",
            binders("p", tys.len()),
            parts.join(" + \", \" + ")
        ));
    }
    Ok(format!(
        "fn {n}_show{g}(v: {s}{dicts}) -> text {{ match v {{ {arms}}} }}"
    ))
}

/// SEP-W5R / GAP-09 R9.6: the typed runtime-reflection carrier, declared once
/// in any program that derives `Reflect`.
/// SEP-W5S / RO-09-4: `types` is each member's declared type (static
/// metadata); `reflected_text` renders a carrier structurally, so a member
/// whose type derives `Reflect` but not `Show` is still rendered.
pub const REFLECTED_DECL: &str = "record Reflected { type_name: text, kind: text, variant: text, names: Sequence(text), types: Sequence(text), values: Sequence(text) }\n\
fn reflected_text(r: Reflected) -> text { let mut s: text = r.type_name; if r.variant != \"\" { s = s + \"::\" + r.variant; } s = s + \" {\"; let mut i: i32 = 0; while i < len(r.names) { if i > 0 { s = s + \",\"; } s = s + \" \" + r.names[i] + \": \" + r.values[i]; i = i + 1; } return s + \" }\"; }\n";

/// Why a reflected member is withheld (RO-09-4): its type admitted no rendering.
const OPAQUE_REASON: &str = "no Show, Reflect or Codec";

/// Generated monomorphic helpers for structural reflection of one item.
struct ReflectHelpers<'a> {
    /// The item's name, generics (`<T>`), dictionary parameters
    /// (`, show_T: Closure(T -> text)`) and dictionary arguments (`, show_T`).
    item: &'a str,
    generics: String,
    dict_params: String,
    dict_args: String,
    out: core::cell::RefCell<Vec<String>>,
}

/// SEP-W5S/W5T / RO-09-4: how reflection renders a value `v` of type `ty`:
/// its `Show`, else its own `Reflect`, else its `Codec` encoding, and
/// structurally through `Sequence(T)` / `Option(T)` when `T` renders (one
/// generated helper per composite type; no closures, so any nesting works).
/// `None` means the type admitted no rendering (the member is withheld).
fn reflect_render(
    d: &Decl,
    ty: &[String],
    v: &str,
    shows: &BTreeSet<String>,
    reflects: &BTreeSet<String>,
    codecs: &BTreeSet<String>,
    h: &ReflectHelpers,
) -> Option<String> {
    if let Ok(s) = show_of(d, ty, v, shows) {
        return Some(s);
    }
    match ty {
        [t] if reflects.contains(t) => return Some(format!("reflected_text({t}_reflect({v}))")),
        // SEP-W5T: a type that opted into Codec admitted its canonical
        // encoding, which renders it structurally and reversibly.
        [t] if codecs.contains(t) => return Some(format!("{t}_encode({v})")),
        _ => {}
    }
    let (head, inner) = match ty {
        [hd, open, inner @ .., close] if open == "(" && close == ")" => (hd.as_str(), inner),
        _ => return None,
    };
    if !matches!(head, "Sequence" | "Option") {
        return None;
    }
    let elem = reflect_render(d, inner, "e", shows, reflects, codecs, h)?;
    let k = h.out.borrow().len();
    let name = format!("{}__reflect{k}", h.item);
    let body = if head == "Sequence" {
        format!("let mut s: text = \"[\"; let mut i: i32 = 0; while i < len(x) {{ if i > 0 {{ s = s + \", \"; }} let e = x[i]; s = s + {elem}; i = i + 1; }} return s + \"]\";")
    } else {
        format!("match x {{ Option::Some(e) => {{ return \"Some(\" + {elem} + \")\"; }} Option::None => {{ return \"None\"; }} }}")
    };
    h.out.borrow_mut().push(format!(
        "fn {name}{}(x: {}{}) -> text {{ {body} }}\n",
        h.generics,
        pretty(ty),
        h.dict_params
    ));
    Some(format!("{name}({v}{})", h.dict_args))
}

/// `derive(Reflect)`: `T_reflect(v) -> Reflected` describes the value at run
/// time (enum variant, member names, rendered member values) and
/// `T_field(v, name) -> Option(text)` looks a member up by a run-time name.
///
/// SEP-W5S / RO-09-4: a member is rendered by its `Show`, else structurally by
/// its own `Reflect` (`reflected_text`), else as `<opaque T>`: reflection
/// reveals only what a type admitted. A generic type takes one
/// `show_T: Closure(T -> text)` per parameter, as `Show` does.
fn gen_reflect(
    d: &Decl,
    shows: &BTreeSet<String>,
    reflects: &BTreeSet<String>,
    codecs: &BTreeSet<String>,
) -> Result<String, String> {
    let dicts: String = d
        .tparams
        .iter()
        .map(|t| format!(", show_{t}: Closure({t} -> text)"))
        .collect();
    let helpers = ReflectHelpers {
        item: &d.name,
        generics: generics(d),
        dict_params: dicts.clone(),
        dict_args: d.tparams.iter().map(|t| format!(", show_{t}")).collect(),
        out: core::cell::RefCell::new(Vec::new()),
    };
    let shows = |ty: &[String], v: &str| -> Result<String, String> {
        Ok(reflect_render(d, ty, v, shows, reflects, codecs, &helpers)
            .unwrap_or_else(|| format!("\"<opaque {}: {}>\"", pretty(ty), OPAQUE_REASON)))
    };
    let (n, g, s) = (&d.name, generics(d), self_ty(d));
    let quote = |xs: Vec<String>| {
        xs.iter()
            .map(|x| format!("\"{x}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let lit = |names: &[String], tys: Vec<String>, vals: &[String], kind: &str, variant: &str| {
        format!(
            "Reflected {{ type_name: \"{n}\", kind: \"{kind}\", variant: \"{variant}\", names: [{}], types: [{}], values: [{}] }}",
            quote(names.to_vec()),
            quote(tys),
            vals.join(", ")
        )
    };
    let lookup = |names: &[String], vals: &[String]| {
        let mut s = String::new();
        for (k, v) in names.iter().zip(vals) {
            s.push_str(&format!(
                "if name == \"{k}\" {{ return Option::Some({v}); }} "
            ));
        }
        s.push_str("return Option::None;");
        s
    };
    if !d.is_enum {
        let names: Vec<String> = d.members.iter().map(|(f, _)| f.clone()).collect();
        let vals = d
            .members
            .iter()
            .map(|(f, ty)| shows(&ty[0], &format!("v.{f}")))
            .collect::<Result<Vec<_>, _>>()?;
        let tys = d.members.iter().map(|(_, ty)| pretty(&ty[0])).collect();
        return Ok({
            let body = format!(
            "fn {n}_reflect{g}(v: {s}{dicts}) -> Reflected {{ return {}; }}\nfn {n}_field{g}(v: {s}, name: text{dicts}) -> Option(text) {{ {} }}",
            lit(&names, tys, &vals, "record", ""),
            lookup(&names, &vals)
        );
            let pre = helpers.out.borrow().concat();
            pre + &body
        });
    }
    let (mut ra, mut fa) = (String::new(), String::new());
    for (k, (vn, tys)) in d.members.iter().enumerate() {
        // Schema union payloads are named; ordinary enum payloads positional.
        let names: Vec<String> = match d.pnames.get(k) {
            Some(ns) if ns.len() == tys.len() => ns.clone(),
            _ => (0..tys.len()).map(|i| i.to_string()).collect(),
        };
        let vals = tys
            .iter()
            .enumerate()
            .map(|(i, ty)| shows(ty, &format!("p{i}")))
            .collect::<Result<Vec<_>, _>>()?;
        let ptys = tys.iter().map(|ty| pretty(ty)).collect();
        let pat = if tys.is_empty() {
            String::new()
        } else {
            format!("({})", binders("p", tys.len()))
        };
        ra.push_str(&format!(
            "{n}::{vn}{pat} => {{ return {}; }} ",
            lit(&names, ptys, &vals, "enum", vn)
        ));
        fa.push_str(&format!(
            "{n}::{vn}{pat} => {{ {} }} ",
            lookup(&names, &vals)
        ));
    }
    Ok({
        let body = format!(
        "fn {n}_reflect{g}(v: {s}{dicts}) -> Reflected {{ match v {{ {ra}}} }}\nfn {n}_field{g}(v: {s}, name: text{dicts}) -> Option(text) {{ match v {{ {fa}}} }}"
    );
        let pre = helpers.out.borrow().concat();
        pre + &body
    })
}

/// Upper bound on the input of a generated `T_decode` (bytes).
pub const CODEC_MAX_BYTES: u32 = 1_048_576;
/// Upper bound on nested Codec values inside one input.
pub const CODEC_MAX_DEPTH: u32 = 64;

/// SEP-W5T / RO-09-5: runtime support for `derive(Codec)`. The canonical,
/// versioned encoding of a value of type `N` (schema version `V`, variant
/// index `K`; records use `K = 0`) is `<N@V#K:fields>` with fields in
/// declaration order: `i32` as `i<decimal>;`, `bool` as `b0;`/`b1;`, `text`
/// as `t<byte length>:<bytes>`, and a nested Codec type as its own encoding.
/// Decimals are canonical (no leading zero, no `-0`), so encoding is
/// injective and decoding is its exact inverse.
pub const CODEC_PRELUDE: &str = "record CodecI32 { v: i32, pos: i32 }\n\
record CodecBool { v: bool, pos: i32 }\n\
record CodecText { v: text, pos: i32 }\n\
fn codec_at(pos: i32) -> text { return \" at byte \" + to_text(pos); }\n\
fn codec_byte(s: text, pos: i32) -> i32 { if pos < 0 { return -1; } match text_byte_at(s, pos as u32) { Option::Some(b) => { return b as i32; } Option::None => { return -1; } } }\n\
fn codec_expect(s: text, pos: i32, b: i32) -> Result(i32, text) { let c = codec_byte(s, pos); if c < 0 { return Result::Err(\"codec: truncated input\" + codec_at(pos)); } if c != b { return Result::Err(\"codec: malformed input\" + codec_at(pos)); } return Result::Ok(pos + 1); }\n\
fn codec_digits(s: text, pos: i32, neg: bool) -> Result(CodecI32, text) { let first = codec_byte(s, pos); if first < 0 { return Result::Err(\"codec: truncated input\" + codec_at(pos)); } if first < 48 || first > 57 { return Result::Err(\"codec: expected a digit\" + codec_at(pos)); } if first == 48 { let next = codec_byte(s, pos + 1); if next >= 48 && next <= 57 { return Result::Err(\"codec: non-canonical leading zero\" + codec_at(pos)); } } let mut p: i32 = pos; let mut acc: i32 = 0; let mut c: i32 = first; while c >= 48 && c <= 57 { let d = c - 48; if acc < -214748364 || (acc == -214748364 && d > 8) { return Result::Err(\"codec: integer out of range\" + codec_at(pos)); } acc = acc * 10 - d; p = p + 1; c = codec_byte(s, p); } if neg { if acc == 0 { return Result::Err(\"codec: non-canonical -0\" + codec_at(pos)); } return Result::Ok(CodecI32 { v: acc, pos: p }); } if acc == -2147483647 - 1 { return Result::Err(\"codec: integer out of range\" + codec_at(pos)); } return Result::Ok(CodecI32 { v: 0 - acc, pos: p }); }\n\
fn codec_dec_i32(s: text, pos: i32) -> Result(CodecI32, text) { let p = codec_expect(s, pos, 105)?; let neg = codec_byte(s, p) == 45; let mut q: i32 = p; if neg { q = p + 1; } let d = codec_digits(s, q, neg)?; let e = codec_expect(s, d.pos, 59)?; return Result::Ok(CodecI32 { v: d.v, pos: e }); }\n\
fn codec_dec_bool(s: text, pos: i32) -> Result(CodecBool, text) { let p = codec_expect(s, pos, 98)?; let c = codec_byte(s, p); if c < 0 { return Result::Err(\"codec: truncated input\" + codec_at(p)); } if c != 48 && c != 49 { return Result::Err(\"codec: malformed bool\" + codec_at(p)); } let e = codec_expect(s, p + 1, 59)?; return Result::Ok(CodecBool { v: c == 49, pos: e }); }\n\
fn codec_dec_text(s: text, pos: i32) -> Result(CodecText, text) { let p = codec_expect(s, pos, 116)?; let n = codec_digits(s, p, false)?; let q = codec_expect(s, n.pos, 58)?; let avail = (text_len(s) as i32) - q; if n.v > avail { return Result::Err(\"codec: truncated text\" + codec_at(q)); } match text_slice(s, q as u32, (q + n.v) as u32) { Option::Some(t) => { return Result::Ok(CodecText { v: t, pos: q + n.v }); } Option::None => { return Result::Err(\"codec: text length does not end on a character boundary\" + codec_at(q)); } } }\n\
fn codec_header(s: text, pos: i32, name: text, version: i32) -> Result(CodecI32, text) { let p = codec_expect(s, pos, 60)?; let h = name + \"@\"; let hl = text_len(h) as i32; let avail = (text_len(s) as i32) - p; if hl > avail { return Result::Err(\"codec: truncated input\" + codec_at(p)); } match text_slice(s, p as u32, (p + hl) as u32) { Option::Some(x) => { if x != h { return Result::Err(\"codec: expected a value of type \" + name + codec_at(p)); } } Option::None => { return Result::Err(\"codec: expected a value of type \" + name + codec_at(p)); } } let v = codec_digits(s, p + hl, false)?; if v.v != version { return Result::Err(\"codec: version mismatch for \" + name + \": expected \" + to_text(version) + \", found \" + to_text(v.v) + codec_at(p + hl)); } let q = codec_expect(s, v.pos, 35)?; let k = codec_digits(s, q, false)?; let e = codec_expect(s, k.pos, 58)?; return Result::Ok(CodecI32 { v: k.v, pos: e }); }\n\
fn codec_enc_i32(x: i32) -> text { return \"i\" + to_text(x) + \";\"; }\n\
fn codec_enc_bool(b: bool) -> text { if b { return \"b1;\"; } return \"b0;\"; }\n\
fn codec_enc_text(t: text) -> text { return \"t\" + to_text(text_len(t)) + \":\" + t; }\n";

/// SEP-W5T / RO-09-5: f64 support for Codec, added to a program only when a
/// Codec type has an f64 field (programs without one keep their artifacts).
/// The encoding is exact and canonical: `fnan;` (the language cannot observe
/// a NaN payload), `f+inf;`/`f-inf;`, `f+0;`/`f-0;` (signed zero kept), else
/// `f<sign><13 hex fraction digits>p<exponent>;` of the normalized binary64
/// significand (subnormals normalized). It is computed with exact f64
/// operations only (scaling by powers of two, integer-valued comparisons
/// below 2^53); decoding rebuilds the value and re-encodes it, so only the one
/// canonical spelling of each value is accepted.
pub const CODEC_PRELUDE_F64: &str = "record CodecF64 { v: f64, pos: i32 }\n\
fn codec_hex(d: i32) -> text { if d < 10 { return to_text(d); } if d == 10 { return \"a\"; } if d == 11 { return \"b\"; } if d == 12 { return \"c\"; } if d == 13 { return \"d\"; } if d == 14 { return \"e\"; } return \"f\"; }\n\
fn codec_hexval(c: i32) -> i32 { if c >= 48 && c <= 57 { return c - 48; } if c >= 97 && c <= 102 { return c - 87; } return -1; }\n\
fn codec_small_f64(d: i32) -> f64 { let mut r: f64 = 0.0; let mut i: i32 = 0; while i < d { r = r + 1.0; i = i + 1; } return r; }\n\
fn codec_enc_f64(x: f64) -> text { let zero: f64 = 0.0; if x != x { return \"fnan;\"; } if x == zero { if 1.0 / x < zero { return \"f-0;\"; } return \"f+0;\"; } let mut sign: text = \"+\"; let mut m: f64 = x; if x < zero { sign = \"-\"; m = zero - x; } if m - m != zero { return \"f\" + sign + \"inf;\"; } let mut e: i32 = 0; while m >= 4294967296.0 { m = m / 4294967296.0; e = e + 32; } while m >= 2.0 { m = m / 2.0; e = e + 1; } while m < 0.00000000023283064365386962890625 { m = m * 4294967296.0; e = e - 32; } while m < 1.0 { m = m * 2.0; e = e - 1; } let mut f: f64 = (m - 1.0) * 4503599627370496.0; let mut place: f64 = 281474976710656.0; let mut out: text = \"f\" + sign; let mut i: i32 = 0; while i < 13 { let mut d: i32 = 0; while f >= place { f = f - place; d = d + 1; } out = out + codec_hex(d); place = place / 16.0; i = i + 1; } return out + \"p\" + to_text(e) + \";\"; }\n\
fn codec_f64_body(s: text, p: i32, q: i32, b: text) -> Result(f64, text) { let zero: f64 = 0.0; if b == \"nan\" { return Result::Ok(zero / zero); } if b == \"+inf\" { return Result::Ok(1.0 / zero); } if b == \"-inf\" { return Result::Ok((zero - 1.0) / zero); } if b == \"+0\" { return Result::Ok(zero); } if b == \"-0\" { return Result::Ok(zero * (zero - 1.0)); } let s0 = codec_byte(b, 0); if s0 != 43 && s0 != 45 { return Result::Err(\"codec: malformed f64 sign\" + codec_at(p)); } let mut frac: f64 = 0.0; let mut i: i32 = 1; while i < 14 { let d = codec_hexval(codec_byte(b, i)); if d < 0 { return Result::Err(\"codec: malformed f64 digit\" + codec_at(p + i)); } frac = frac * 16.0 + codec_small_f64(d); i = i + 1; } if codec_byte(b, 14) != 112 { return Result::Err(\"codec: malformed f64 exponent\" + codec_at(p + 14)); } let neg = codec_byte(b, 15) == 45; let mut exp_off: i32 = 15; if neg { exp_off = 16; } let e = codec_digits(s, p + exp_off, neg)?; if e.pos != q { return Result::Err(\"codec: malformed f64 exponent\" + codec_at(e.pos)); } if e.v < -1074 || e.v > 1023 { return Result::Err(\"codec: f64 exponent out of range\" + codec_at(p + 15)); } let mut v: f64 = 1.0 + frac / 4503599627370496.0; let mut k: i32 = e.v; while k > 0 { v = v * 2.0; k = k - 1; } while k < 0 { v = v / 2.0; k = k + 1; } if s0 == 45 { v = zero - v; } return Result::Ok(v); }\n\
fn codec_dec_f64(s: text, pos: i32) -> Result(CodecF64, text) { let p = codec_expect(s, pos, 102)?; let mut q: i32 = p; let mut c = codec_byte(s, q); while c >= 0 && c != 59 && q - p < 24 { q = q + 1; c = codec_byte(s, q); } if c < 0 { return Result::Err(\"codec: truncated input\" + codec_at(q)); } if c != 59 { return Result::Err(\"codec: malformed f64\" + codec_at(p)); } match text_slice(s, p as u32, q as u32) { Option::Some(b) => { let v = codec_f64_body(s, p, q, b)?; if codec_enc_f64(v) != \"f\" + b + \";\" { return Result::Err(\"codec: non-canonical f64\" + codec_at(p)); } return Result::Ok(CodecF64 { v: v, pos: q + 1 }); } Option::None => { return Result::Err(\"codec: malformed f64\" + codec_at(p)); } } }\n";

/// Codec generation state shared by every `derive(Codec)` of one program:
/// helpers and generic instantiations are generated once each.
struct CodecGen<'a> {
    codecs: &'a BTreeSet<String>,
    decls: &'a [&'a Decl],
    program: &'a [Token],
    done: BTreeSet<String>,
    extra: String,
}

impl CodecGen<'_> {
    fn generic(&self, name: &str) -> Option<&Decl> {
        self.decls
            .iter()
            .copied()
            .find(|d| d.name == name && !d.tparams.is_empty())
    }

    /// The codec kind of a field type: a primitive (`i32`, `bool`, `text`,
    /// `f64`), a Codec type (its function prefix), `seq:<helper>` for a
    /// `Sequence(..)`, or the prefix of a generic instantiation.
    fn kind(&mut self, ty: &[String], what: &str) -> Result<String, String> {
        let out_of_domain = || {
            format!(
                "{what} has type '{}', outside the codec domain (i32, bool, text, f64, Sequence of these, a type deriving Codec, or an instantiation of a generic type deriving Codec)",
                pretty(ty)
            )
        };
        match ty {
            [t] if matches!(t.as_str(), "i32" | "bool" | "text") => Ok(t.clone()),
            [t] if t == "f64" => {
                if self.done.insert("prelude f64".into()) {
                    self.extra.push_str(CODEC_PRELUDE_F64);
                }
                Ok(t.clone())
            }
            [t] if self.codecs.contains(t) && self.generic(t).is_none() => Ok(t.clone()),
            [s, l, inner @ .., r] if s == "Sequence" && l == "(" && r == ")" => {
                let k = self.kind(inner, what)?;
                let m = format!("Seq__{}", k.trim_start_matches("seq:"));
                if self.done.insert(m.clone()) {
                    let et = pretty(inner);
                    let enc = codec_enc(&k, "x");
                    let dec = codec_dec(&k, "at");
                    self.extra.push_str(&format!(
                        "record CodecSeq_{m} {{ v: Sequence({et}), pos: i32 }}\n\
                         fn codec_seqenc_{m}(xs: Sequence({et})) -> text {{ let mut acc: text = \"s\" + to_text(len(xs)) + \":\"; for x in xs {{ acc = acc + {enc}; }} return acc; }}\n\
                         fn codec_seqdec_{m}(s: text, pos: i32, depth: i32) -> Result(CodecSeq_{m}, text) {{ if depth > {CODEC_MAX_DEPTH} {{ return Result::Err(\"codec: nesting deeper than {CODEC_MAX_DEPTH}\" + codec_at(pos)); }} let p = codec_expect(s, pos, 115)?; let n = codec_digits(s, p, false)?; let q = codec_expect(s, n.pos, 58)?; if n.v > (text_len(s) as i32) - q {{ return Result::Err(\"codec: sequence length exceeds the input\" + codec_at(p)); }} let mut xs: Sequence({et}) = []; let mut at: i32 = q; let mut i: i32 = 0; while i < n.v {{ let e = {dec}?; at = e.pos; xs = push(xs, e.v); i = i + 1; }} return Result::Ok(CodecSeq_{m} {{ v: xs, pos: at }}); }}\n"
                    ));
                }
                Ok(format!("seq:{m}"))
            }
            [g, l, args @ .., r] if l == "<" && r == ">" && self.generic(g).is_some() => {
                let mut parts: Vec<Vec<String>> = vec![Vec::new()];
                let mut depth = 0i32;
                for a in args {
                    match a.as_str() {
                        "<" | "(" => depth += 1,
                        ">" | ")" => depth -= 1,
                        "," if depth == 0 => {
                            parts.push(Vec::new());
                            continue;
                        }
                        _ => {}
                    }
                    parts.last_mut().expect("non-empty").push(a.clone());
                }
                let d = self.generic(g).expect("checked").clone();
                if parts.len() != d.tparams.len() || parts.iter().any(Vec::is_empty) {
                    return Err(out_of_domain());
                }
                let mut kinds = Vec::new();
                for p in &parts {
                    kinds.push(self.kind(p, what)?);
                }
                let m = format!(
                    "{g}__{}",
                    kinds
                        .iter()
                        .map(|k| k.trim_start_matches("seq:"))
                        .collect::<Vec<_>>()
                        .join("__")
                );
                if self.done.insert(m.clone()) {
                    let subst: Vec<(String, Vec<String>)> =
                        d.tparams.iter().cloned().zip(parts).collect();
                    let src = gen_codec_body(&d, &m, &pretty(ty), &subst, self)?;
                    self.extra.push_str(&src);
                }
                Ok(m)
            }
            _ => Err(out_of_domain()),
        }
    }
}

fn codec_enc(k: &str, v: &str) -> String {
    match k {
        "i32" | "bool" | "text" | "f64" => format!("codec_enc_{k}({v})"),
        _ => match k.strip_prefix("seq:") {
            Some(m) => format!("codec_seqenc_{m}({v})"),
            None => format!("{k}_encode({v})"),
        },
    }
}

fn codec_dec(k: &str, pos: &str) -> String {
    match k {
        "i32" | "bool" | "text" | "f64" => format!("codec_dec_{k}(s, {pos})"),
        _ => match k.strip_prefix("seq:") {
            Some(m) => format!("codec_seqdec_{m}(s, {pos}, depth + 1)"),
            None => format!("{k}_decode_at(s, {pos}, depth + 1)"),
        },
    }
}

/// `derive(Codec)`: `T_encode(v) -> text` and `T_decode(s) -> Result(T, text)`
/// over [`CODEC_PRELUDE`]'s canonical encoding. The field domain is `i32`,
/// `bool`, `text`, `f64` ([`CODEC_PRELUDE_F64`]), `Sequence(..)` of domain
/// types (`s<count>:<elements>`, the count bounded by the remaining input),
/// types that derive `Codec`, and instantiations `G<A, ..>` of a generic type
/// deriving `Codec`. A generic type has no functions of its own: each
/// instantiation used by a field, or named by the program as
/// `G__A_encode` / `G__A_decode`, gets `G__A_*` functions with header name
/// `G<A>` (its nominal identity on the wire). Anything else is rejected here
/// with the member and its type, so no value is ever encoded lossily or
/// decoded into a type that did not opt in.
fn parse_mangled_codec_ty(
    parts: &[&str],
    idx: &mut usize,
    cg: &CodecGen,
    depth: usize,
) -> Option<Vec<String>> {
    if depth > CODEC_MAX_DEPTH as usize {
        return None;
    }
    let head = *parts.get(*idx)?;
    *idx += 1;
    if head == "Seq" {
        let inner = parse_mangled_codec_ty(parts, idx, cg, depth + 1)?;
        let mut out = vec!["Sequence".to_string(), "(".to_string()];
        out.extend(inner);
        out.push(")".to_string());
        return Some(out);
    }
    if let Some(gd) = cg.generic(head) {
        let arity = gd.tparams.len();
        let mut out = vec![head.to_string(), "<".to_string()];
        for k in 0..arity {
            if k > 0 {
                out.push(",".to_string());
            }
            out.extend(parse_mangled_codec_ty(parts, idx, cg, depth + 1)?);
        }
        out.push(">".to_string());
        return Some(out);
    }
    Some(vec![head.to_string()])
}

fn gen_codec(d: &Decl, cg: &mut CodecGen) -> Result<String, String> {
    if !d.tparams.is_empty() {
        // Instantiations the program names directly (including nested Seq / generic args).
        let prefix = format!("{}__", d.name);
        let named: BTreeSet<String> = cg
            .program
            .iter()
            .filter(|x| x.kind == K::Ident && x.text.starts_with(&prefix))
            .filter_map(|x| {
                let t = x.text.strip_prefix(&prefix)?;
                t.strip_suffix("_encode")
                    .or_else(|| t.strip_suffix("_decode"))
                    .map(str::to_string)
            })
            .collect();
        for args in named {
            let parts: Vec<&str> = args.split("__").collect();
            let mut idx = 0usize;
            let mut parsed = Some(vec![d.name.clone(), "<".to_string()]);
            for k in 0..d.tparams.len() {
                if let Some(ref mut ty) = parsed {
                    if k > 0 {
                        ty.push(",".to_string());
                    }
                    if let Some(arg_ty) = parse_mangled_codec_ty(&parts, &mut idx, cg, 0) {
                        ty.extend(arg_ty);
                    } else {
                        parsed = None;
                    }
                }
            }
            let ty = match parsed {
                Some(mut ty) if idx == parts.len() => {
                    ty.push(">".to_string());
                    ty
                }
                _ => {
                    let mut fallback = vec![d.name.clone(), "<".to_string()];
                    for (i, a) in parts.iter().enumerate() {
                        if i > 0 {
                            fallback.push(",".into());
                        }
                        fallback.push((*a).to_string());
                    }
                    fallback.push(">".into());
                    fallback
                }
            };
            cg.kind(&ty, &format!("'{}{args}_encode'", prefix))?;
        }
        return Ok(core::mem::take(&mut cg.extra));
    }
    let mut out = gen_codec_body(d, &d.name, &d.name, &[], cg)?;
    out.push_str(&core::mem::take(&mut cg.extra));
    Ok(out)
}

/// One Codec type's functions: `p` is the function prefix and `ty` the type
/// (and wire header name); `subst` instantiates a generic declaration.
fn gen_codec_body(
    d: &Decl,
    p: &str,
    ty: &str,
    subst: &[(String, Vec<String>)],
    cg: &mut CodecGen,
) -> Result<String, String> {
    let n = &d.name;
    let inst = |t: &[String]| -> Vec<String> {
        t.iter()
            .flat_map(|x| match subst.iter().find(|(v, _)| v == x) {
                Some((_, r)) => r.clone(),
                None => vec![x.clone()],
            })
            .collect()
    };
    // Decodes fields of kinds `kinds` starting at `pos`; binds c0.. and
    // returns the statements and the expression of the position after '>'.
    let dec = |kinds: &[String], pos0: &str| -> (String, String) {
        let mut st = String::new();
        let mut pos = pos0.to_string();
        for (i, k) in kinds.iter().enumerate() {
            st.push_str(&format!("let c{i} = {}?; ", codec_dec(k, &pos)));
            pos = format!("c{i}.pos");
        }
        st.push_str(&format!("let end = codec_expect(s, {pos}, 62)?; "));
        (st, "end".into())
    };
    let head = |k: usize| format!("\"<{ty}@{}#{k}:\"", d.version);
    let mut out = format!("record {p}__At {{ v: {ty}, pos: i32 }}\n");
    let enc_body: String;
    let mut dec_body = String::new();
    if !d.is_enum {
        let mut kinds = Vec::new();
        for (f, t) in &d.members {
            kinds.push(cg.kind(&inst(&t[0]), &format!("field '{f}'"))?);
        }
        let parts: Vec<String> = d
            .members
            .iter()
            .zip(&kinds)
            .map(|((f, _), k)| codec_enc(k, &format!("v.{f}")))
            .collect();
        enc_body = format!(
            "return {} + {}\">\";",
            head(0),
            parts.iter().map(|p| format!("{p} + ")).collect::<String>()
        );
        let (st, end) = dec(&kinds, "h.pos");
        let inits: Vec<String> = d
            .members
            .iter()
            .enumerate()
            .map(|(i, (f, _))| format!("{f}: c{i}.v"))
            .collect();
        dec_body = format!(
            "if h.v == 0 {{ {st}return Result::Ok({p}__At {{ v: {n} {{ {} }}, pos: {end} }}); }} ",
            inits.join(", ")
        );
    } else {
        let mut arms = String::new();
        for (k, (vn, tys)) in d.members.iter().enumerate() {
            let mut kinds = Vec::new();
            for (i, t) in tys.iter().enumerate() {
                kinds.push(cg.kind(&inst(t), &format!("payload {i} of variant '{vn}'"))?);
            }
            let pat = if tys.is_empty() {
                String::new()
            } else {
                format!("({})", binders("p", tys.len()))
            };
            let parts: String = kinds
                .iter()
                .enumerate()
                .map(|(i, kd)| format!("{} + ", codec_enc(kd, &format!("p{i}"))))
                .collect();
            arms.push_str(&format!(
                "{n}::{vn}{pat} => {{ return {} + {parts}\">\"; }} ",
                head(k)
            ));
            let (st, end) = dec(&kinds, "h.pos");
            let ctor = if tys.is_empty() {
                format!("{n}::{vn}")
            } else {
                format!(
                    "{n}::{vn}({})",
                    (0..tys.len())
                        .map(|i| format!("c{i}.v"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            dec_body.push_str(&format!(
                "if h.v == {k} {{ {st}return Result::Ok({p}__At {{ v: {ctor}, pos: {end} }}); }} "
            ));
        }
        enc_body = format!("match v {{ {arms}}}");
    }
    out.push_str(&format!(
        "fn {p}_encode(v: {ty}) -> text {{ {enc_body} }}\n"
    ));
    out.push_str(&format!(
        "fn {p}_decode_at(s: text, pos: i32, depth: i32) -> Result({p}__At, text) {{ if depth > {CODEC_MAX_DEPTH} {{ return Result::Err(\"codec: nesting deeper than {CODEC_MAX_DEPTH}\" + codec_at(pos)); }} let h = codec_header(s, pos, \"{ty}\", {})?; {dec_body}return Result::Err(\"codec: unknown tag \" + to_text(h.v) + \" for {ty}\" + codec_at(pos)); }}\n",
        d.version
    ));
    out.push_str(&format!(
        "fn {p}_decode(s: text) -> Result({ty}, text) {{ if text_len(s) > {CODEC_MAX_BYTES}u32 {{ return Result::Err(\"codec: input exceeds {CODEC_MAX_BYTES} bytes\"); }} let r = {p}_decode_at(s, 0, 0)?; if r.pos != (text_len(s) as i32) {{ return Result::Err(\"codec: trailing bytes\" + codec_at(r.pos)); }} return Result::Ok(r.v); }}\n"
    ));
    Ok(out)
}

/// Largest numerator or denominator of a unit conversion factor.
const MAX_UNIT_FACTOR: u64 = 1_000_000_000;

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// An f64 literal that parses back to exactly `v` (`v` lies in
/// [1e-9, 1e9], so 30 fractional digits keep more than 17 significant ones).
fn f64_lit(v: f64) -> String {
    let s = format!("{v:.30}");
    let s = s.trim_end_matches('0');
    if s.ends_with('.') {
        format!("{s}0")
    } else {
        s.to_string()
    }
}

/// SEP-W5T / RO-09-6: `units version(V) { u = p/q b; .. }` defines unit `u`
/// as the exact positive rational `p/q` times unit `b` (one definition per
/// unit, simple unit names, `p, q <= 1e9`). It expands to typed conversion
/// functions over the dimension algebra, so a conversion between
/// incompatible units is a type error:
/// - f64: `convert_u_to_b` / `convert_b_to_u`; the factor is rounded once
///   (round-to-nearest-even) and applied by one multiplication.
/// - i32 / u32, only when `q == 1`: `convert_u_to_b_i32` (traps on
///   overflow: i32 by an exact back-division check, u32 natively) and
///   `convert_b_to_u_exact_i32` -> `Option`, `None` unless exactly divisible.
/// - fx, only when both factors are representable at 0.001:
///   `convert_u_to_b_fx` / `convert_b_to_u_fx` (fx multiplication truncates
///   toward zero and traps on overflow).
///
/// Plus `units_version() -> i32` and the canonical `units_table() -> text`.
fn gen_units(body: &[Token], version: u32, program: &[Token]) -> Result<String, String> {
    let mut defs: Vec<(String, u64, u64, String)> = Vec::new();
    let body: Vec<Token> = body
        .iter()
        .filter(|x| !matches!(x.kind, K::Newline | K::Indent | K::Dedent))
        .cloned()
        .collect();
    for stmt in body.split(|x| x.kind == K::Semi) {
        if stmt.is_empty() {
            continue;
        }
        let bad = || {
            format!(
                "units: expected 'name = p unit;' or 'name = p/q unit;', got '{}'",
                stmt.iter()
                    .map(|x| x.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        };
        let name = stmt
            .first()
            .filter(|t| t.kind == K::Ident)
            .ok_or_else(bad)?;
        if stmt.get(1).map(|t| t.text.as_str()) != Some("=") {
            return Err(bad());
        }
        let num = |x: Option<&Token>| -> Result<u64, String> {
            x.filter(|t| t.kind == K::Num)
                .and_then(|t| t.text.parse::<u64>().ok())
                .filter(|v| (1..=MAX_UNIT_FACTOR).contains(v))
                .ok_or_else(|| {
                    format!(
                        "units: a factor must be an integer in 1..={MAX_UNIT_FACTOR}; {}",
                        bad()
                    )
                })
        };
        let p = num(stmt.get(2))?;
        let slash = stmt.get(3).is_some_and(|t| t.kind == K::Slash);
        let (q, base, len) = if slash {
            (num(stmt.get(4))?, stmt.get(5), 6)
        } else {
            (1, stmt.get(3), 4)
        };
        let base = base.filter(|t| t.kind == K::Ident).ok_or_else(bad)?;
        if stmt.len() != len {
            return Err(bad());
        }
        if base.text == name.text {
            return Err(format!(
                "units: '{}' is defined in terms of itself",
                name.text
            ));
        }
        if defs.iter().any(|d| d.0 == name.text) {
            return Err(format!("units: '{}' is defined twice", name.text));
        }
        let g = gcd(p, q);
        defs.push((name.text.clone(), p / g, q / g, base.text.clone()));
    }
    let table: Vec<String> = defs
        .iter()
        .map(|(u, p, q, b)| {
            if *q == 1 {
                format!("{u} = {p} {b};")
            } else {
                format!("{u} = {p}/{q} {b};")
            }
        })
        .collect();
    let mut out = format!(
        "fn units_version() -> i32 {{ return {version}; }}\nfn units_table() -> text {{ return \"units version({version}) {{ {} }}\"; }}\n",
        table.join(" ")
    );
    for (u, p, q, b) in &defs {
        emit_pair(&mut out, u, b, *p, *q, false);
    }
    // RO-09-6: transitive conversions, generated only for pairs the program
    // names (programs without chains keep byte-identical expansions) and
    // never over a function the program defines itself.
    let parent = |x: &str| {
        defs.iter()
            .find(|d| d.0 == x)
            .map(|d| (d.3.as_str(), d.1, d.2))
    };
    let chain = |x: &str| {
        let mut c = vec![(x.to_string(), 1u128, 1u128)];
        let (mut n, mut d, mut at) = (1u128, 1u128, x.to_string());
        while let Some((b, p, q)) = parent(&at) {
            if c.iter().any(|e| e.0 == b) {
                let path: Vec<&str> = c.iter().map(|e| e.0.as_str()).collect();
                return Err(format!("units: cycle {} -> {b}", path.join(" -> ")));
            }
            let mul = |a: u128, k: u64| a.checked_mul(u128::from(k));
            match (mul(n, p), mul(d, q)) {
                // 0/0 marks an overflow earlier on the chain; it stays so.
                (Some(nn), Some(dd)) if n != 0 => {
                    let g = gcd128(nn, dd);
                    (n, d) = (nn / g, dd / g);
                }
                _ => (n, d) = (0, 0),
            }
            at = b.to_string();
            c.push((at.clone(), n, d));
        }
        Ok(c)
    };
    let mut chains = Vec::new();
    for d in &defs {
        chains.push(chain(&d.0)?);
    }
    let used: BTreeSet<&str> = program
        .iter()
        .filter(|x| x.kind == K::Ident && x.text.starts_with("convert_"))
        .map(|x| x.text.as_str())
        .collect();
    let own: BTreeSet<&str> = program
        .windows(2)
        .filter(|w| w[0].kind == K::KwFn && w[1].kind == K::Ident)
        .map(|w| w[1].text.as_str())
        .collect();
    let mut units: Vec<&str> = defs.iter().map(|d| d.0.as_str()).collect();
    for d in &defs {
        if !units.contains(&d.3.as_str()) {
            units.push(&d.3);
        }
    }
    let direct = |a: &str, b: &str| {
        defs.iter()
            .any(|d| (d.0 == a && d.3 == b) || (d.0 == b && d.3 == a))
    };
    let chain_of = |x: &str| -> Vec<(String, u128, u128)> {
        chains
            .iter()
            .find(|c| c[0].0 == x)
            .cloned()
            .unwrap_or_else(|| vec![(x.to_string(), 1, 1)])
    };
    for (i, &u) in units.iter().enumerate() {
        for v in units[i + 1..].iter().copied() {
            if direct(u, v) {
                continue;
            }
            let mut names = Vec::new();
            for (a, b) in [(u, v), (v, u)] {
                for s in ["", "_i32", "_u32", "_exact_i32", "_exact_u32", "_fx"] {
                    names.push(format!("convert_{a}_to_{b}{s}"));
                }
            }
            if !names.iter().any(|n| used.contains(n.as_str())) {
                continue;
            }
            if names.iter().any(|n| own.contains(n.as_str())) {
                continue;
            }
            let (cu, cv) = (chain_of(u), chain_of(v));
            let Some((ju, meet)) = cu
                .iter()
                .enumerate()
                .find_map(|(j, e)| cv.iter().find(|f| f.0 == e.0).map(|f| (j, f)))
            else {
                return Err(format!(
                    "units: no conversion between '{u}' and '{v}': they have different base units (different dimensions)"
                ));
            };
            let (nu, du) = (cu[ju].1, cu[ju].2);
            let (nv, dv) = (meet.1, meet.2);
            // x[u] * (nu/du) = x[w] = x[v] * (nv/dv)  =>  x[v] = x[u] * (nu*dv)/(du*nv).
            let (n, d) = match (nu.checked_mul(dv), du.checked_mul(nv)) {
                (Some(n), Some(d)) if nu != 0 && nv != 0 => {
                    let g = gcd128(n, d);
                    (n / g, d / g)
                }
                _ => (0, 0),
            };
            if n == 0 || n > MAX_EXACT || d > MAX_EXACT {
                return Err(format!(
                    "units: the conversion '{u}' -> '{v}' needs a factor beyond 2^53 / 2^53 (exactness policy: factors stay exact before the one rounding)"
                ));
            }
            let r = n as f64 / d as f64;
            if !(1e-9..=1e9).contains(&r) {
                return Err(format!(
                    "units: the conversion '{u}' -> '{v}' has factor {n}/{d}, outside [1e-9, 1e9]"
                ));
            }
            emit_pair(&mut out, u, v, n as u64, d as u64, true);
        }
    }
    Ok(out)
}

/// Exactness bound for composed factors: integers up to 2^53 are exact f64,
/// so the f64 factor `n / d` is rounded once.
const MAX_EXACT: u128 = 1 << 53;

fn gcd128(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd128(b, a % b)
    }
}

/// Conversions between `u` and `b` where `x[u] * p/q = x[b]`. With
/// `swap`, an integer factor in the other direction (`p == 1`) also gets
/// i32/u32 conversions (direct definitions keep their original expansion).
fn emit_pair(out: &mut String, u: &str, b: &str, p: u64, q: u64, swap: bool) {
    let (up, down) = (p as f64 / q as f64, q as f64 / p as f64);
    out.push_str(&format!(
        "fn convert_{u}_to_{b}(x: f64[{u}]) -> f64[{b}] {{ let k: f64[{b}/{u}] = {}; return x * k; }}\n\
         fn convert_{b}_to_{u}(x: f64[{b}]) -> f64[{u}] {{ let k: f64[{u}/{b}] = {}; return x * k; }}\n",
        f64_lit(up),
        f64_lit(down)
    ));
    let int = if q == 1 && p <= i32::MAX as u64 {
        Some((u, b, p))
    } else if swap && p == 1 && q <= i32::MAX as u64 {
        Some((b, u, q))
    } else {
        None
    };
    if let Some((u, b, p)) = int {
        out.push_str(&format!(
            "fn convert_{u}_to_{b}_i32(x: i32[{u}]) -> i32[{b}] {{ let k: i32[{b}/{u}] = {p}; let y = x * k; let back: i32[{u}] = y / k; assert(back == x); return y; }}\n\
             fn convert_{b}_to_{u}_exact_i32(x: i32[{b}]) -> Option(i32[{u}]) {{ let k: i32[{b}/{u}] = {p}; let r: i32[{u}] = x / k; if r * k == x {{ return Option::Some(r); }} return Option::None; }}\n\
             fn convert_{u}_to_{b}_u32(x: u32[{u}]) -> u32[{b}] {{ let k: u32[{b}/{u}] = {p}u32; return x * k; }}\n\
             fn convert_{b}_to_{u}_exact_u32(x: u32[{b}]) -> Option(u32[{u}]) {{ let k: u32[{b}/{u}] = {p}u32; let r: u32[{u}] = x / k; if r * k == x {{ return Option::Some(r); }} return Option::None; }}\n"
        ));
    }
    let fx_ok = |n: u64, d: u64| {
        n.checked_mul(1000)
            .is_some_and(|m| m.is_multiple_of(d) && (1..=i32::MAX as u64).contains(&(m / d)))
    };
    if fx_ok(p, q) && fx_ok(q, p) {
        out.push_str(&format!(
            "fn convert_{u}_to_{b}_fx(x: fx[{u}]) -> fx[{b}] {{ let k: fx[{b}/{u}] = {up:.3}fx; return x * k; }}\n\
             fn convert_{b}_to_{u}_fx(x: fx[{b}]) -> fx[{u}] {{ let k: fx[{u}/{b}] = {down:.3}fx; return x * k; }}\n"
        ));
    }
}

fn gen_eq(d: &Decl, eqs: &BTreeSet<String>) -> Result<String, String> {
    let dicts: String = d
        .tparams
        .iter()
        .map(|t| format!(", eq_{t}: Closure(({t}, {t}) -> bool)"))
        .collect();
    let (n, g, s) = (&d.name, generics(d), self_ty(d));
    if !d.is_enum {
        let mut conj = Vec::new();
        for (f, ty) in &d.members {
            conj.push(eq_of(d, &ty[0], &format!("a.{f}"), &format!("b.{f}"), eqs)?);
        }
        let body = if conj.is_empty() {
            "true".to_string()
        } else {
            conj.join(" && ")
        };
        return Ok(format!(
            "fn {n}_eq{g}(a: {s}, b: {s}{dicts}) -> bool {{ return {body}; }}"
        ));
    }
    let mut arms = String::new();
    for (vn, tys) in &d.members {
        let mut conj = Vec::new();
        for (i, ty) in tys.iter().enumerate() {
            conj.push(eq_of(d, ty, &format!("x{i}"), &format!("y{i}"), eqs)?);
        }
        let body = if conj.is_empty() {
            "true".to_string()
        } else {
            conj.join(" && ")
        };
        let (px, py) = if tys.is_empty() {
            (String::new(), String::new())
        } else {
            (
                format!("({})", binders("x", tys.len())),
                format!("({})", binders("y", tys.len())),
            )
        };
        let other = if d.members.len() > 1 {
            "_ => { return false; } "
        } else {
            ""
        };
        arms.push_str(&format!(
            "{n}::{vn}{px} => {{ match b {{ {n}::{vn}{py} => {{ return {body}; }} {other}}} }} "
        ));
    }
    Ok(format!(
        "fn {n}_eq{g}(a: {s}, b: {s}{dicts}) -> bool {{ match a {{ {arms}}} }}"
    ))
}

fn gen_schema(d: &Decl) -> String {
    let (n, g, s) = (&d.name, generics(d), self_ty(d));
    let names: Vec<String> = d.members.iter().map(|(m, _)| format!("\"{m}\"")).collect();
    let members: Vec<String> = d
        .members
        .iter()
        .map(|(m, tys)| {
            if !d.is_enum {
                format!("{m}: {}", pretty(&tys[0]))
            } else if tys.is_empty() {
                m.clone()
            } else {
                format!(
                    "{m}({})",
                    tys.iter().map(|t| pretty(t)).collect::<Vec<_>>().join(", ")
                )
            }
        })
        .collect();
    let kw = if d.is_enum { "enum" } else { "record" };
    let mut out = format!(
        "fn {n}_schema() -> text {{ return \"{kw} {s} {{ {} }}\"; }}\n",
        members.join(", ")
    );
    let list = if d.is_enum { "variants" } else { "fields" };
    out.push_str(&format!(
        "fn {n}_{list}() -> Sequence(text) {{ return [{}]; }}\n",
        names.join(", ")
    ));
    if d.is_enum {
        let mut arms = String::new();
        for (i, (vn, tys)) in d.members.iter().enumerate() {
            let pat = if tys.is_empty() {
                String::new()
            } else {
                format!("({})", binders("p", tys.len()))
            };
            arms.push_str(&format!("{n}::{vn}{pat} => {{ return {i}; }} "));
        }
        out.push_str(&format!(
            "fn {n}_tag{g}(v: {s}) -> i32 {{ match v {{ {arms}}} }}\n"
        ));
    }
    out
}

fn literal_of(v: crate::contract_static::Val) -> Expr {
    use crate::contract_static::{Fam, Val};
    match v {
        Val::B(b) => Expr::BoolLiteral(b),
        Val::N(Fam::I32, x) => Expr::NumericLiteral(NumericLiteral::I32(x as i32)),
        Val::N(Fam::U32, x) => Expr::NumericLiteral(NumericLiteral::U32(x as u32)),
        Val::N(Fam::W(k), x) => Expr::NumericLiteral(NumericLiteral::Int(k, x)),
        Val::Unit => Expr::BoolLiteral(false),
    }
}

/// SEP-W5R / GAP-09: name prefix of the nullary function a staged const
/// becomes. `#` cannot appear in a source identifier, so it cannot collide.
pub const STAGED_CONST_PREFIX: &str = "const#";

/// Evaluates top-level consts in declaration order.
///
/// Bool/integer consts use the bounded evaluator and are bound as literals
/// (v1). Any other const, or a scalar one outside that evaluator's fragment,
/// is **staged**: it becomes the nullary function `const#NAME` (bound by a
/// `let` at the head of each function that mentions it), which the compiler
/// evaluates once in the VM at compile time (no host, no observable effect,
/// quota-bounded) and replaces by the literal value (sm-ir
/// `evaluate_staged_consts`). A trap is a compile error on both paths.
///
/// In `requires`/`ensures`/`invariant` clauses a const is substituted in
/// place (literal or staged call), since clauses run before the body; a
/// parameter of the same name shadows it.
pub(crate) fn apply_consts(p: &mut Program, consts: &[StmtId]) -> Result<(), FrontendError> {
    let all: Vec<SymbolId> = consts
        .iter()
        .filter_map(|s| match p.arena.stmt(*s) {
            Stmt::Const { name, .. } => Some(*name),
            _ => None,
        })
        .collect();
    let mut env: Vec<(SymbolId, crate::contract_static::Val)> = Vec::new();
    let mut staged: Vec<(SymbolId, SymbolId, Type)> = Vec::new();
    for (index, &s) in consts.iter().enumerate() {
        let Stmt::Const { name, ty, value } = p.arena.stmt(s).clone() else {
            continue;
        };
        let pos = p.arena.expr_anchor(value).unwrap_or(0);
        let nm = p.arena.symbol_name(name).to_string();
        let Some(ty) = ty else {
            return Err(err(
                pos,
                format!("top-level const '{nm}' needs a type annotation"),
            ));
        };
        if env.iter().any(|(k, _)| *k == name)
            || staged.iter().any(|(k, _, _)| *k == name)
            || p.functions.iter().any(|f| f.name == name)
        {
            return Err(err(
                pos,
                format!("top-level const '{nm}' is declared twice or collides with a function"),
            ));
        }
        let later = &all[index.min(all.len())..];
        let mut forward = None;
        crate::calls::calls_in_expr(&p.arena, value, &mut |e| {
            if let Expr::Var(v) = p.arena.expr(e) {
                if later.contains(v) && *v != name || *v == name {
                    forward.get_or_insert(*v);
                }
            }
        });
        if let Some(v) = forward {
            return Err(err(
                pos,
                format!(
                    "unbound name '{}' in const '{nm}': a const may only refer to consts declared before it",
                    p.arena.symbol_name(v)
                ),
            ));
        }
        let scalar = ty == Type::Bool || crate::contract_static::Fam::of(&ty).is_some();
        let evaluated = if scalar {
            Some(crate::contract_static::eval_const(p, value, &env, &ty))
        } else {
            None
        };
        match evaluated {
            Some(Ok(v)) => {
                bind_literal(p, name, &ty, v, pos);
                env.push((name, v));
            }
            // Only fragment limits of the v1 evaluator are staged to the VM;
            // traps, range and type failures stay v1 compile errors.
            Some(Err(why)) if !staged_reason(&why) => {
                return Err(err(
                    pos,
                    format!("const '{nm}' is not evaluable at compile time: {why}"),
                ));
            }
            _ => {
                let fname = p.arena.intern_symbol(&format!("{STAGED_CONST_PREFIX}{nm}"));
                let ret = p.arena.alloc_stmt(Stmt::Return(Some(value)));
                let mut f = Function {
                    name: fname,
                    type_params: Vec::new(),
                    trait_bounds: Vec::new(),
                    params: Vec::new(),
                    param_defaults: Vec::new(),
                    requires: Vec::new(),
                    ensures: Vec::new(),
                    invariants: Vec::new(),
                    ret: ty.clone(),
                    body: vec![ret],
                };
                // Earlier literal consts it mentions are bound as in any body.
                for (k, v) in env.iter().rev() {
                    if mentions(&p.arena, &f, *k) {
                        let lit = p.arena.alloc_expr(literal_of(*v));
                        let ty = literal_type(*v);
                        let st = p.arena.alloc_stmt(Stmt::Const {
                            name: *k,
                            ty: Some(ty),
                            value: lit,
                        });
                        f.body.insert(0, st);
                    }
                }
                p.functions.push(f);
                staged.push((name, fname, ty));
            }
        }
    }
    // Staged consts: a `let` at the head of every function that mentions one
    // (later staged consts included), and in-place calls inside clauses.
    for (name, fname, ty) in staged.iter().rev() {
        let Program {
            arena, functions, ..
        } = p;
        for f in functions.iter_mut() {
            // A parameter of the same name shadows the const in the whole
            // function (and its clauses).
            if f.name == *fname
                || f.params.iter().any(|(p, _)| p == name)
                || !mentions(arena, f, *name)
            {
                continue;
            }
            substitute_in_clauses(arena, f, *name, || Expr::Call(*fname, Vec::new()));
            let call = arena.alloc_expr(Expr::Call(*fname, Vec::new()));
            let stmt = arena.alloc_stmt(Stmt::Let {
                name: *name,
                is_mut: false,
                ty: Some(ty.clone()),
                value: call,
            });
            f.body.insert(0, stmt);
        }
    }
    Ok(())
}

fn staged_reason(why: &str) -> bool {
    why.contains("outside the fragment")
        || why.starts_with("call to builtin or unknown")
        || why.contains("fuel exhausted")
        || why.starts_with("unbound name")
}

fn mentions(arena: &crate::types::AstArena, f: &Function, name: SymbolId) -> bool {
    let mut uses = false;
    crate::calls::visit_exprs(arena, f, &mut |e| {
        uses |= matches!(arena.expr(e), Expr::Var(v) if *v == name)
    });
    uses
}

/// Replaces `name` in `f`'s contract clauses by `make()` unless a parameter
/// of `f` shadows it.
fn substitute_in_clauses(
    arena: &mut crate::types::AstArena,
    f: &Function,
    name: SymbolId,
    make: impl Fn() -> Expr,
) {
    if f.params.iter().any(|(p, _)| *p == name) {
        return;
    }
    let mut hits = Vec::new();
    for c in f.requires.iter().chain(&f.ensures).chain(&f.invariants) {
        crate::calls::calls_in_expr(arena, *c, &mut |e| {
            if matches!(arena.expr(e), Expr::Var(v) if *v == name) {
                hits.push(e);
            }
        });
    }
    for e in hits {
        arena.replace_expr(e, make());
    }
}

fn literal_type(v: crate::contract_static::Val) -> Type {
    use crate::contract_static::{Fam, Val};
    match v {
        Val::B(_) | Val::Unit => Type::Bool,
        Val::N(Fam::I32, _) => Type::I32,
        Val::N(Fam::U32, _) => Type::U32,
        Val::N(Fam::W(k), _) => Type::Int(k),
    }
}

fn bind_literal(
    p: &mut Program,
    name: SymbolId,
    ty: &Type,
    v: crate::contract_static::Val,
    pos: usize,
) {
    let Program {
        arena, functions, ..
    } = p;
    for f in functions.iter_mut() {
        // A parameter of the same name shadows the const (S7 bound the const
        // over the parameter: fixed in SEP-W5R).
        if f.params.iter().any(|(p, _)| *p == name) || !mentions(arena, f, name) {
            continue;
        }
        substitute_in_clauses(arena, f, name, || literal_of(v));
        let lit = arena.alloc_expr(literal_of(v));
        arena.set_expr_anchor(lit, pos);
        let stmt = arena.alloc_stmt(Stmt::Const {
            name,
            ty: Some(ty.clone()),
            value: lit,
        });
        f.body.insert(0, stmt);
    }
}

/// The expanded token stream rendered as canonical, reparsable source
/// (`smc expand`); deterministic. Hygienic renames follow
/// [`canonicalize_hygiene`].
pub fn render_expanded(input: &str) -> Result<String, FrontendError> {
    render_tokens(input, true)
}

/// SEP-W5S / RO-09-2: the debug view of the expansion, with hygiene marks
/// (`name#rK`, K = expansion number) kept visible; not reparsable.
pub fn render_expanded_debug(input: &str) -> Result<String, FrontendError> {
    render_tokens(input, false)
}

/// SEP-W5S / RO-09-2 identity rule: the hygienic name `name#rK` becomes
/// `name__hK`, or `name__hK_N` with the smallest N >= 1 when the program
/// already uses that identifier. Distinct marks map to distinct names and no
/// mapped name equals any other identifier, so every binding keeps its
/// referents (alpha-renaming).
fn canonicalize_hygiene(tokens: &mut [Token]) {
    let mut taken: BTreeSet<String> = tokens
        .iter()
        .filter(|t| t.kind == K::Ident && !t.text.contains('#'))
        .map(|t| t.text.clone())
        .collect();
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for t in tokens.iter_mut().filter(|t| t.kind == K::Ident) {
        let Some((base, k)) = t
            .text
            .split_once("#r")
            .or_else(|| t.text.split_once("#m"))
            .filter(|(base, k)| {
                *base != "const" && !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit())
            })
        else {
            continue;
        };
        let name = match map.get(&t.text) {
            Some(n) => n.clone(),
            None => {
                let stem = format!("{base}__h{k}");
                let mut cand = stem.clone();
                let mut n = 1;
                while taken.contains(&cand) {
                    cand = format!("{stem}_{n}");
                    n += 1;
                }
                taken.insert(cand.clone());
                map.insert(t.text.clone(), cand.clone());
                cand
            }
        };
        t.text = name;
    }
}

fn render_tokens(input: &str, canonical: bool) -> Result<String, FrontendError> {
    let mut tokens = expand_tokens(crate::lexer::lex_tokens(input)?)?;
    if canonical {
        canonicalize_hygiene(&mut tokens);
    }
    let mut s = String::new();
    let mut depth = 0usize;
    let mut fresh = true;
    for t in tokens.iter().filter(|t| !is_layout(t.kind)) {
        if t.kind == K::RBrace {
            depth = depth.saturating_sub(1);
            if !fresh {
                s.push('\n');
            }
            fresh = true;
        }
        if fresh {
            s.push_str(&"    ".repeat(depth));
        } else {
            s.push(' ');
        }
        s.push_str(&t.text);
        fresh = false;
        if matches!(t.kind, K::LBrace | K::Semi | K::RBrace) {
            if t.kind == K::LBrace {
                depth += 1;
            }
            s.push('\n');
            fresh = true;
        }
    }
    Ok(s)
}

// ---------------------------------------------------------------- user derives

/// SEP-W5R / GAP-09 R9.1/R9.2: the typed syntax carrier a user derive
/// receives. Injected once into any program that declares a `derive_macro`.
pub const DERIVE_PRELUDE: &str = "record DeriveTypeNode { kind: text, name: text, arity: i32 }\n\
record DeriveField { name: text, ty: text, tree: Sequence(DeriveTypeNode) }\n\
record DeriveVariant { name: text, payload: Sequence(text), trees: Sequence(DeriveTypeNode) }\n\
record DeriveItem { kind: text, name: text, params: Sequence(text), \
fields: Sequence(DeriveField), variants: Sequence(DeriveVariant) }\n";

/// Upper bound on the text all user derives of one program may generate.
pub const MAX_DERIVED_BYTES: usize = 1 << 20;

/// One use of a user derive: its transformer's output is the staged const
/// `const_name` of the meta program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserDeriveOutput {
    pub const_name: String,
    pub derive: String,
    pub item: String,
    /// Byte offset of the `derive(...)` attribute in the input.
    pub pos: usize,
    /// The transformer function the derive is declared with.
    pub transformer: String,
}

/// How to expand a program's user derives (see [`plan_user_derives`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserDerivePlan {
    /// The input with `derive_macro` declarations and user derive names
    /// blanked by spaces: every byte offset of the input is preserved.
    pub stripped: String,
    /// Prelude + the items the transformers need (records, enums, macros and
    /// the functions/consts reachable from the transformers) + one staged
    /// const per use, `const <name>: text = <transformer>(<DeriveItem>);`.
    pub meta: String,
    pub outputs: Vec<UserDeriveOutput>,
}

/// `derive_macro Name = transformer;` declares a user derive. A use
/// `derive(Name) record|enum ...` calls `transformer(item: DeriveItem) -> text`
/// at compile time (pure, bounded: it is a staged const) and appends the text,
/// which is then parsed and type-checked like user code. Programs without
/// `derive_macro` yield `None` and are untouched.
pub fn plan_user_derives(input: &str) -> Result<Option<UserDerivePlan>, FrontendError> {
    if !input.contains("derive_macro") {
        return Ok(None);
    }
    let t = crate::lexer::lex_tokens(input)?;
    let end_of = |k: usize| t[k].pos + t[k].text.len();
    let mut blank: Vec<(usize, usize, String)> = Vec::new();
    // Pass 1: declarations.
    let mut decls: BTreeMap<String, (String, usize)> = BTreeMap::new();
    let mut depth = 0i32;
    let mut i = 0;
    while i < t.len() {
        match t[i].kind {
            K::LBrace => depth += 1,
            K::RBrace => depth -= 1,
            _ => {}
        }
        if depth == 0 && is_ident(&t, i, "derive_macro") {
            let n = nx(&t, i + 1);
            let eq = nx(&t, n + 1);
            let f = nx(&t, eq + 1);
            let semi = nx(&t, f + 1);
            let ok = kind_at(&t, n) == Some(K::Ident)
                && t.get(eq).is_some_and(|x| x.text == "=")
                && kind_at(&t, f) == Some(K::Ident)
                && kind_at(&t, semi) == Some(K::Semi);
            if !ok {
                return Err(err(
                    t[i].pos,
                    "expected 'derive_macro Name = transformer;'".to_string(),
                ));
            }
            if matches!(
                t[n].text.as_str(),
                "Show" | "Eq" | "Schema" | "Reflect" | "Codec"
            ) {
                return Err(err(
                    t[i].pos,
                    format!("'{}' is a built-in derive", t[n].text),
                ));
            }
            if decls
                .insert(t[n].text.clone(), (t[f].text.clone(), t[i].pos))
                .is_some()
            {
                return Err(err(
                    t[i].pos,
                    format!("derive_macro '{}' is declared twice", t[n].text),
                ));
            }
            blank.push((t[i].pos, end_of(semi), String::new()));
            i = semi + 1;
            continue;
        }
        i += 1;
    }
    if decls.is_empty() {
        return Ok(None);
    }
    // Pass 2: uses.
    let mut uses: Vec<(String, Decl, usize)> = Vec::new();
    depth = 0;
    i = 0;
    while i < t.len() {
        match t[i].kind {
            K::LBrace => depth += 1,
            K::RBrace => depth -= 1,
            _ => {}
        }
        let j = nx(&t, i + 1);
        let after_fn = i > 0
            && t[..i]
                .iter()
                .rev()
                .find(|x| !is_layout(x.kind))
                .is_some_and(|p| p.kind == K::KwFn);
        if depth == 0 && !after_fn && is_ident(&t, i, "derive") && kind_at(&t, j) == Some(K::LParen)
        {
            let rp = close_of(&t, j)?;
            let names: Vec<String> = split_commas(&t, j + 1, rp)
                .into_iter()
                .filter_map(|p| match p.as_slice() {
                    [tok] => Some(tok.text.clone()),
                    _ => None,
                })
                .collect();
            let (user, builtin): (Vec<String>, Vec<String>) =
                names.into_iter().partition(|n| decls.contains_key(n));
            if !user.is_empty() {
                let d = nx(&t, rp + 1);
                let decl = parse_decl(&t, d).ok_or_else(|| {
                    err(t[i].pos, "derive must precede a record or enum".to_string())
                })?;
                for u in user {
                    uses.push((u, decl.clone(), t[i].pos));
                }
                let keep = if builtin.is_empty() {
                    String::new()
                } else {
                    format!("derive({})", builtin.join(", "))
                };
                blank.push((t[i].pos, end_of(rp), keep));
            }
            i = rp + 1;
            continue;
        }
        i += 1;
    }
    let mut stripped = input.to_string();
    for (a, b, keep) in &blank {
        let mut fill: String = input[*a..*b]
            .chars()
            .map(|c| if c == '\n' { '\n' } else { ' ' })
            .collect();
        fill.replace_range(..keep.len(), keep);
        stripped.replace_range(*a..*b, &fill);
    }
    let prefix = (0..)
        .map(|k| format!("DERIVE_OUT{}_", "_".repeat(k)))
        .find(|p| !input.contains(p.as_str()))
        .expect("a fresh prefix");
    let mut outputs = Vec::new();
    let mut wrappers = String::new();
    for (k, (derive, decl, pos)) in uses.iter().enumerate() {
        let (transformer, _) = &decls[derive];
        let const_name = format!("{prefix}{k}");
        wrappers.push_str(&format!(
            "const {const_name}: text = {transformer}({});\n",
            item_literal(decl)
        ));
        outputs.push(UserDeriveOutput {
            const_name,
            derive: derive.clone(),
            item: decl.name.clone(),
            pos: *pos,
            transformer: transformer.clone(),
        });
    }
    let roots: Vec<(String, usize)> = decls.values().cloned().collect();
    let meta = format!(
        "{DERIVE_PRELUDE}{}\n{wrappers}",
        meta_slice(&stripped, &roots)?
    );
    Ok(Some(UserDerivePlan {
        stripped,
        meta,
        outputs,
    }))
}

fn text_lit(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn seq_lit(items: Vec<String>) -> String {
    format!("[{}]", items.join(", "))
}

/// SEP-W5S / RO-09-3: one node of a structured type carrier.
type TypeNode = (String, String, usize);

/// Built-in type constructors (kind `ctor`); other applications are `named`.
const TYPE_CTORS: [&str; 5] = ["Sequence", "Map", "Option", "Result", "Closure"];

/// SEP-W5S / RO-09-3: the structured carrier of a type, as its preorder node
/// list `(kind, name, arity)`; each node is followed by its `arity`
/// children. Kinds: `prim`, `param` (a generic parameter of the item),
/// `named` (nominal, with type arguments as children), `ctor`, `tuple`,
/// `measured` (children: base, `unit` leaf whose name is the unit text).
/// Validated: a type that does not parse completely is one `opaque` leaf
/// holding its text, never a partial tree.
fn type_tree(ty: &[String], tparams: &[String]) -> Vec<TypeNode> {
    let mut out = Vec::new();
    match tree_at(ty, 0, tparams, &mut out) {
        Some(end) if end == ty.len() => out,
        _ => vec![("opaque".to_string(), pretty(ty), 0)],
    }
}

fn tree_at(ty: &[String], i: usize, tp: &[String], out: &mut Vec<TypeNode>) -> Option<usize> {
    let head = ty.get(i)?;
    let slot = out.len();
    out.push((String::new(), String::new(), 0));
    let mut j;
    if head == "(" {
        let (n, e) = args_at(ty, i + 1, ")", tp, out)?;
        out[slot] = ("tuple".to_string(), String::new(), n);
        j = e;
    } else {
        if !head.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return None;
        }
        j = i + 1;
        let close = match ty.get(j).map(String::as_str) {
            Some("(") => Some(")"),
            Some("<") => Some(">"),
            _ => None,
        };
        if let Some(close) = close {
            let (n, e) = args_at(ty, j + 1, close, tp, out)?;
            let kind = if TYPE_CTORS.contains(&head.as_str()) {
                "ctor"
            } else {
                "named"
            };
            out[slot] = (kind.to_string(), head.clone(), n);
            j = e;
        } else {
            let kind = if tp.contains(head) {
                "param"
            } else if SHOW_PRIMS.contains(&head.as_str())
                || matches!(head.as_str(), "text" | "fx" | "bytes" | "unit")
            {
                "prim"
            } else {
                "named"
            };
            out[slot] = (kind.to_string(), head.clone(), 0);
        }
    }
    if ty.get(j).map(String::as_str) == Some("[") {
        let end = j + ty[j..].iter().position(|t| t == "]")?;
        out.insert(slot, ("measured".to_string(), String::new(), 2));
        out.push(("unit".to_string(), ty[j + 1..end].concat(), 0));
        j = end + 1;
    }
    Some(j)
}

fn args_at(
    ty: &[String],
    i: usize,
    close: &str,
    tp: &[String],
    out: &mut Vec<TypeNode>,
) -> Option<(usize, usize)> {
    if ty.get(i)? == close {
        return Some((0, i + 1));
    }
    let (mut j, mut n) = (i, 0);
    loop {
        j = tree_at(ty, j, tp, out)?;
        n += 1;
        match ty.get(j)?.as_str() {
            "," | "->" => j += 1,
            t if t == close => return Some((n, j + 1)),
            _ => return None,
        }
    }
}

fn node_lit(n: &TypeNode) -> String {
    format!(
        "DeriveTypeNode {{ kind: {}, name: {}, arity: {} }}",
        text_lit(&n.0),
        text_lit(&n.1),
        n.2
    )
}

/// The `DeriveItem` value describing `d`, as source text.
fn item_literal(d: &Decl) -> String {
    let (fields, variants) = if d.is_enum {
        let vs = d
            .members
            .iter()
            .map(|(v, payload)| {
                format!(
                    "DeriveVariant {{ name: {}, payload: {}, trees: {} }}",
                    text_lit(v),
                    seq_lit(payload.iter().map(|ty| text_lit(&pretty(ty))).collect()),
                    seq_lit(
                        payload
                            .iter()
                            .flat_map(|ty| type_tree(ty, &d.tparams))
                            .map(|n| node_lit(&n))
                            .collect()
                    )
                )
            })
            .collect();
        (Vec::new(), vs)
    } else {
        let fs = d
            .members
            .iter()
            .map(|(f, ty)| {
                let tokens = ty.first().cloned().unwrap_or_default();
                format!(
                    "DeriveField {{ name: {}, ty: {}, tree: {} }}",
                    text_lit(f),
                    text_lit(&pretty(&tokens)),
                    seq_lit(
                        type_tree(&tokens, &d.tparams)
                            .iter()
                            .map(node_lit)
                            .collect()
                    )
                )
            })
            .collect();
        (fs, Vec::new())
    };
    format!(
        "DeriveItem {{ kind: {}, name: {}, params: {}, fields: {}, variants: {} }}",
        text_lit(if d.is_enum { "enum" } else { "record" }),
        text_lit(&d.name),
        seq_lit(d.tparams.iter().map(|p| text_lit(p)).collect()),
        seq_lit(fields),
        seq_lit(variants)
    )
}

/// The top-level items of `src` a meta program needs: every type and macro
/// declaration, plus the functions and consts reachable from `roots`.
fn meta_slice(src: &str, roots: &[(String, usize)]) -> Result<String, FrontendError> {
    let t = crate::lexer::lex_tokens(src)?;
    struct Seg {
        start: usize,
        end: usize,
        kind: String,
        name: String,
        idents: BTreeSet<String>,
    }
    let mut segs: Vec<Seg> = Vec::new();
    let mut i = nx(&t, 0);
    while i < t.len() {
        let start = t[i].pos;
        // An attribute `derive(...)` belongs to the item after it.
        let mut k = i;
        if is_ident(&t, k, "derive") && kind_at(&t, nx(&t, k + 1)) == Some(K::LParen) {
            k = nx(&t, close_of(&t, nx(&t, k + 1))? + 1);
        }
        let kind = t.get(k).map(|x| x.text.clone()).unwrap_or_default();
        let name = t
            .get(nx(&t, k + 1))
            .map(|x| x.text.clone())
            .unwrap_or_default();
        let semi_only = matches!(kind.as_str(), "const" | "use" | "import");
        let (mut d, mut j) = (0i32, k);
        let mut idents = BTreeSet::new();
        while j < t.len() {
            match t[j].kind {
                K::LBrace | K::LParen | K::LBracket => d += 1,
                K::RBrace | K::RParen | K::RBracket => d -= 1,
                K::Ident => {
                    idents.insert(t[j].text.clone());
                }
                _ => {}
            }
            if d == 0 && (t[j].kind == K::Semi || (!semi_only && t[j].kind == K::RBrace)) {
                break;
            }
            j += 1;
        }
        let end = t.get(j).map(|x| x.pos + x.text.len()).unwrap_or(src.len());
        segs.push(Seg {
            start,
            end,
            kind,
            name,
            idents,
        });
        i = nx(&t, j + 1);
    }
    let callable = |s: &Seg| s.kind == "fn" || s.kind == "const";
    let mut reached: BTreeSet<String> = roots.iter().map(|(r, _)| r.clone()).collect();
    loop {
        let before = reached.len();
        let more: Vec<String> = segs
            .iter()
            .filter(|s| callable(s) && reached.contains(&s.name))
            .flat_map(|s| s.idents.iter().cloned())
            .collect();
        reached.extend(more);
        if reached.len() == before {
            break;
        }
    }
    for (r, pos) in roots {
        if !segs.iter().any(|s| s.kind == "fn" && &s.name == r) {
            return Err(err(
                *pos,
                format!("derive_macro transformer '{r}' is not a function"),
            ));
        }
    }
    let mut out = String::new();
    for s in &segs {
        let keep = if callable(s) {
            reached.contains(&s.name) && s.name != "main"
        } else {
            matches!(
                s.kind.as_str(),
                "record" | "enum" | "macro" | "derive" | "schema"
            )
        };
        if keep {
            out.push_str(&src[s.start..s.end]);
            out.push('\n');
        }
    }
    out.push_str("fn main() { return; }\n");
    Ok(out)
}

// ------------------------------------------------------------ macro_rules!

/// Upper bound on matcher steps per invocation: matching backtracks, and the
/// budget keeps ambiguous patterns bounded.
pub const MAX_MATCH_STEPS: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Frag {
    Expr,
    Ident,
    Ty,
    Tt,
    Literal,
}

/// A pattern or template element.
#[derive(Clone)]
enum Pat {
    Tok(Token),
    Var(String, Frag),
    /// `$( ... ) sep? op` with op one of `*`, `+`, `?`.
    Rep(Vec<Pat>, Option<Token>, u8),
}

#[derive(Clone)]
enum Bound {
    One(Frag, Vec<Token>),
    Many(Vec<Bindings>),
}
type Bindings = BTreeMap<String, Bound>;
type Arm = (Vec<Pat>, Vec<Pat>);

fn frag_of(s: &str) -> Option<Frag> {
    Some(match s {
        "expr" => Frag::Expr,
        "ident" => Frag::Ident,
        "ty" => Frag::Ty,
        "tt" => Frag::Tt,
        "literal" => Frag::Literal,
        _ => return None,
    })
}

fn parse_pat(t: &[Token], pattern: bool) -> Result<Vec<Pat>, String> {
    let mut v = Vec::new();
    let mut i = 0;
    let op_of = |x: &Token| match x.kind {
        K::Star => Some(b'*'),
        K::Plus => Some(b'+'),
        K::Question => Some(b'?'),
        _ => None,
    };
    while i < t.len() {
        if t[i].kind != K::Dollar {
            v.push(Pat::Tok(t[i].clone()));
            i += 1;
            continue;
        }
        match t.get(i + 1).map(|x| x.kind) {
            Some(K::Ident) => {
                let name = t[i + 1].text.clone();
                if pattern {
                    let frag = t
                        .get(i + 3)
                        .filter(|_| t.get(i + 2).is_some_and(|c| c.kind == K::Colon))
                        .and_then(|x| frag_of(&x.text))
                        .ok_or_else(|| {
                            format!("'${name}' needs a fragment: expr, ident, ty, tt or literal")
                        })?;
                    v.push(Pat::Var(name, frag));
                    i += 4;
                } else {
                    v.push(Pat::Var(name, Frag::Tt));
                    i += 2;
                }
            }
            Some(K::LParen) => {
                let close = close_of(t, i + 1).map_err(|e| e.message)?;
                let inner = parse_pat(&t[i + 2..close], pattern)?;
                if inner.is_empty() {
                    return Err("empty repetition".to_string());
                }
                let mut j = close + 1;
                let mut sep = None;
                let op = match t.get(j).and_then(op_of) {
                    Some(op) => op,
                    None => {
                        sep = t.get(j).cloned();
                        j += 1;
                        t.get(j)
                            .and_then(op_of)
                            .ok_or("a repetition needs '*', '+' or '?'")?
                    }
                };
                v.push(Pat::Rep(inner, sep, op));
                i = j + 1;
            }
            _ => return Err("'$' must be followed by a name or '('".to_string()),
        }
    }
    Ok(v)
}

fn parse_arms(b: &[Token]) -> Result<Vec<Arm>, String> {
    let mut arms = Vec::new();
    let mut i = 0;
    let open = |k: Option<K>| matches!(k, Some(K::LParen | K::LBracket | K::LBrace));
    while i < b.len() {
        if !open(kind_at(b, i)) {
            return Err("expected '(' to start a rule".to_string());
        }
        let pc = close_of(b, i).map_err(|e| e.message)?;
        if kind_at(b, pc + 1) != Some(K::FatArrow) || !open(kind_at(b, pc + 2)) {
            return Err("expected '=> { template }' after a pattern".to_string());
        }
        let tc = close_of(b, pc + 2).map_err(|e| e.message)?;
        arms.push((
            parse_pat(&b[i + 1..pc], true)?,
            parse_pat(&b[pc + 3..tc], false)?,
        ));
        i = tc + 1;
        if kind_at(b, i) == Some(K::Semi) {
            i += 1;
        }
    }
    if arms.is_empty() {
        return Err("needs at least one rule".to_string());
    }
    Ok(arms)
}

fn vars_of(ps: &[Pat], out: &mut BTreeSet<String>) {
    for p in ps {
        match p {
            Pat::Var(n, _) => {
                out.insert(n.clone());
            }
            Pat::Rep(inner, _, _) => vars_of(inner, out),
            Pat::Tok(_) => {}
        }
    }
}

struct Matcher {
    steps: usize,
}

impl Matcher {
    fn tick(&mut self) -> Result<(), String> {
        self.steps += 1;
        if self.steps > MAX_MATCH_STEPS {
            return Err(format!(
                "matching exceeds {MAX_MATCH_STEPS} steps (ambiguous pattern?)"
            ));
        }
        Ok(())
    }

    /// End of the token tree starting at `at` (exclusive), if one starts there.
    fn tree(inp: &[Token], at: usize) -> Option<usize> {
        match inp.get(at)?.kind {
            K::LParen | K::LBracket | K::LBrace => close_of(inp, at).ok().map(|c| c + 1),
            K::RParen | K::RBracket | K::RBrace => None,
            _ => Some(at + 1),
        }
    }

    /// Every way `ps` matches a prefix of `inp[at..]`, preferred first.
    fn seq(
        &mut self,
        ps: &[Pat],
        inp: &[Token],
        at: usize,
    ) -> Result<Vec<(Bindings, usize)>, String> {
        let Some((p, rest)) = ps.split_first() else {
            return Ok(vec![(Bindings::new(), at)]);
        };
        let mut out = Vec::new();
        for (b1, p1) in self.one(p, inp, at)? {
            for (b2, p2) in self.seq(rest, inp, p1)? {
                self.tick()?;
                let mut b = b1.clone();
                b.extend(b2);
                out.push((b, p2));
            }
        }
        Ok(out)
    }

    fn one(&mut self, p: &Pat, inp: &[Token], at: usize) -> Result<Vec<(Bindings, usize)>, String> {
        self.tick()?;
        let bind = |n: &str, f: Frag, a: usize, e: usize| {
            let mut b = Bindings::new();
            b.insert(n.to_string(), Bound::One(f, inp[a..e].to_vec()));
            (b, e)
        };
        Ok(match p {
            Pat::Tok(t) => match inp.get(at) {
                Some(x) if x.kind == t.kind && x.text == t.text => vec![(Bindings::new(), at + 1)],
                _ => vec![],
            },
            Pat::Var(n, f) => match f {
                Frag::Ident => match inp.get(at) {
                    Some(x) if x.kind == K::Ident => vec![bind(n, *f, at, at + 1)],
                    _ => vec![],
                },
                Frag::Literal => match inp.get(at).map(|x| x.kind) {
                    Some(
                        K::Num
                        | K::String
                        | K::ByteLit
                        | K::KwTrue
                        | K::KwFalse
                        | K::QuadN
                        | K::QuadF
                        | K::QuadT
                        | K::QuadS,
                    ) => vec![bind(n, *f, at, at + 1)],
                    _ => vec![],
                },
                Frag::Tt => Self::tree(inp, at)
                    .map(|e| vec![bind(n, *f, at, e)])
                    .unwrap_or_default(),
                Frag::Expr | Frag::Ty => {
                    let stop = |k: K| {
                        matches!(k, K::Comma | K::Semi | K::FatArrow)
                            || (*f == Frag::Ty && matches!(k, K::Assign | K::LBrace | K::Colon))
                    };
                    let mut ends = Vec::new();
                    let mut e = at;
                    while inp.get(e).is_some_and(|x| !stop(x.kind)) {
                        let Some(next) = Self::tree(inp, e) else {
                            break;
                        };
                        e = next;
                        ends.push(e);
                    }
                    ends.into_iter().rev().map(|e| bind(n, *f, at, e)).collect()
                }
            },
            Pat::Rep(inner, sep, op) => {
                let mut names = BTreeSet::new();
                vars_of(inner, &mut names);
                let mut done: Vec<(Vec<Bindings>, usize)> = Vec::new();
                let mut frontier: Vec<(Vec<Bindings>, usize)> = vec![(Vec::new(), at)];
                while !frontier.is_empty() {
                    let mut next = Vec::new();
                    for (iters, pos) in &frontier {
                        if *op == b'?' && iters.len() == 1 {
                            continue;
                        }
                        let start = match (iters.is_empty(), sep) {
                            (false, Some(s)) => match inp.get(*pos) {
                                Some(x) if x.kind == s.kind && x.text == s.text => pos + 1,
                                _ => continue,
                            },
                            _ => *pos,
                        };
                        for (b, e) in self.seq(inner, inp, start)? {
                            if e > start {
                                let mut it = iters.clone();
                                it.push(b);
                                next.push((it, e));
                            }
                        }
                    }
                    done.append(&mut frontier);
                    frontier = next;
                }
                done.into_iter()
                    .rev()
                    .filter(|(it, _)| *op != b'+' || !it.is_empty())
                    .map(|(it, e)| {
                        let b = names
                            .iter()
                            .map(|n| (n.clone(), Bound::Many(it.clone())))
                            .collect();
                        (b, e)
                    })
                    .collect()
            }
        })
    }
}

struct Transcriber<'a> {
    origin: &'a Token,
    /// Template-introduced binders renamed for hygiene (empty in item position).
    hygienic: BTreeSet<String>,
    k: usize,
}

impl Transcriber<'_> {
    fn run(&self, tm: &[Pat], b: &Bindings, out: &mut Vec<Token>) -> Result<(), String> {
        for (idx, p) in tm.iter().enumerate() {
            match p {
                Pat::Tok(t) => {
                    let mut t = t.clone();
                    t.pos = self.origin.pos;
                    t.mark = self.origin.mark;
                    if t.kind == K::Ident && self.hygienic.contains(&t.text) {
                        let mut prev_iter = out.iter().rev().filter(|x| !is_layout(x.kind));
                        let prev = prev_iter.next();
                        let prev2 = prev_iter.next();
                        let binder = prev.is_some_and(|x| matches!(x.kind, K::KwLet | K::KwFor))
                            || (prev.is_some_and(|x| x.kind == K::Ident && x.text == "mut")
                                && prev2.is_some_and(|x| x.kind == K::KwLet));
                        let next_kind = tm[idx + 1..].iter().find_map(|np| match np {
                            Pat::Tok(nt) if !is_layout(nt.kind) => Some(nt.kind),
                            Pat::Tok(_) => None,
                            _ => Some(K::Ident),
                        });
                        let skip_member = !binder
                            && (prev.is_some_and(|x| matches!(x.kind, K::Dot | K::PathSep))
                                || matches!(next_kind, Some(K::Bang | K::PathSep | K::Colon)));
                        if !skip_member {
                            t.text = format!("{}#r{}", t.text, self.k);
                        }
                    }
                    out.push(t);
                }
                Pat::Var(n, _) => match b.get(n) {
                    Some(Bound::One(f, toks)) => {
                        let wrap = *f == Frag::Expr && toks.len() > 1;
                        if wrap {
                            out.push(self.tok(K::LParen, "("));
                        }
                        out.extend(toks.iter().cloned());
                        if wrap {
                            out.push(self.tok(K::RParen, ")"));
                        }
                    }
                    Some(Bound::Many(_)) => {
                        return Err(format!("'${n}' repeats here; use it inside '$( ... )'"))
                    }
                    None => return Err(format!("unbound '${n}' in a template")),
                },
                Pat::Rep(inner, sep, _) => {
                    let mut names = BTreeSet::new();
                    vars_of(inner, &mut names);
                    let lens: BTreeSet<usize> = names
                        .iter()
                        .filter_map(|n| match b.get(n) {
                            Some(Bound::Many(v)) => Some(v.len()),
                            _ => None,
                        })
                        .collect();
                    let n = match lens.len() {
                        0 => {
                            return Err(
                                "a template repetition uses no repeating variable".to_string()
                            )
                        }
                        1 => *lens.first().expect("one length"),
                        _ => return Err("repetition length mismatch".to_string()),
                    };
                    for i in 0..n {
                        if let (true, Some(s)) = (i > 0, sep) {
                            out.push(self.tok(s.kind, &s.text));
                        }
                        let mut layer = b.clone();
                        for name in &names {
                            if let Some(Bound::Many(v)) = b.get(name) {
                                layer.extend(v[i].clone());
                            }
                        }
                        self.run(inner, &layer, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn tok(&self, kind: K, text: &str) -> Token {
        Token {
            kind,
            text: text.to_string(),
            pos: self.origin.pos,
            mark: self.origin.mark,
        }
    }
}

/// Identifiers a template binds with `let`, `let mut` or `for`.
fn template_binders(tm: &[Pat], out: &mut BTreeSet<String>) {
    let mut prev: Vec<&Token> = Vec::new();
    for p in tm {
        match p {
            Pat::Tok(t) => {
                if t.kind == K::Ident && t.text != "mut" {
                    let n = prev.len();
                    let bound = matches!(prev.last().map(|x| x.kind), Some(K::KwLet | K::KwFor))
                        || (n >= 2 && prev[n - 1].text == "mut" && prev[n - 2].kind == K::KwLet);
                    if bound {
                        out.insert(t.text.clone());
                    }
                }
                prev.push(t);
            }
            Pat::Rep(inner, _, _) => template_binders(inner, out),
            Pat::Var(..) => prev.clear(),
        }
    }
}

fn apply_rules(
    arms: &[Arm],
    args: &[Token],
    item: bool,
    k: usize,
    origin: &Token,
) -> Result<Vec<Token>, String> {
    let mut m = Matcher { steps: 0 };
    for (pat, tm) in arms {
        let Some((b, _)) = m
            .seq(pat, args, 0)?
            .into_iter()
            .find(|(_, e)| *e == args.len())
        else {
            continue;
        };
        let mut hygienic = BTreeSet::new();
        if !item {
            template_binders(tm, &mut hygienic);
        }
        let tr = Transcriber {
            origin,
            hygienic,
            k,
        };
        let mut body = Vec::new();
        tr.run(tm, &b, &mut body)?;
        if body.iter().any(|t| t.text == "macro_rules") {
            return Err("an expansion may not define macro_rules!".to_string());
        }
        if item {
            return Ok(body);
        }
        let mut v = vec![tr.tok(K::LParen, "("), tr.tok(K::LBrace, "{")];
        v.extend(body);
        v.push(tr.tok(K::RBrace, "}"));
        v.push(tr.tok(K::RParen, ")"));
        return Ok(v);
    }
    Err("no rule matches this invocation".to_string())
}

/// SEP-W5R / GAP-09 R9.3: `macro_rules! name { (pattern) => { template }; ... }`.
/// Rules are tried in order; fragments `$x:expr|ident|ty|tt|literal`,
/// repetitions `$( ... ) sep? *|+|?`. An invocation `name!(...)` at the top
/// level is an item macro (its expansion is spliced as items, an optional `;`
/// is consumed); elsewhere it is an expression `({ ... })` whose `let`/`for`
/// binders are renamed (hygiene). Expansion is bounded by
/// [`MAX_MACRO_EXPANSIONS`], [`MAX_EXPANDED_TOKENS`] and [`MAX_MATCH_STEPS`].
fn expand_macro_rules(t: Vec<Token>) -> Result<Vec<Token>, FrontendError> {
    if !t
        .iter()
        .any(|x| x.kind == K::Ident && x.text == "macro_rules")
    {
        return Ok(t);
    }
    let mut rules: BTreeMap<String, Vec<Arm>> = BTreeMap::new();
    let mut out = Vec::with_capacity(t.len());
    let mut depth = 0i32;
    let mut i = 0;
    while i < t.len() {
        let bang = nx(&t, i + 1);
        if depth == 0 && is_ident(&t, i, "macro_rules") && kind_at(&t, bang) == Some(K::Bang) {
            let n = nx(&t, bang + 1);
            if kind_at(&t, n) != Some(K::Ident) {
                return Err(err(t[i].pos, "macro_rules!: expected a name".to_string()));
            }
            let name = t[n].text.clone();
            let lb = nx(&t, n + 1);
            if kind_at(&t, lb) != Some(K::LBrace) {
                return Err(err(t[i].pos, format!("macro_rules! {name}: expected '{{'")));
            }
            let rb = close_of(&t, lb)?;
            let body: Vec<Token> = t[lb + 1..rb]
                .iter()
                .filter(|x| !is_layout(x.kind))
                .cloned()
                .collect();
            let arms = parse_arms(&body)
                .map_err(|m| err(t[i].pos, format!("macro_rules! {name}: {m}")))?;
            if rules.insert(name.clone(), arms).is_some() {
                return Err(err(t[i].pos, format!("macro '{name}' is defined twice")));
            }
            i = rb + 1;
            continue;
        }
        match t[i].kind {
            K::LBrace => depth += 1,
            K::RBrace => depth -= 1,
            _ => {}
        }
        out.push(t[i].clone());
        i += 1;
    }
    let mut count = 0usize;
    depth = 0;
    i = 0;
    while i < out.len() {
        let b = nx(&out, i + 1);
        let lp = nx(&out, b + 1);
        if out[i].kind == K::Ident
            && kind_at(&out, b) == Some(K::Bang)
            && matches!(kind_at(&out, lp), Some(K::LParen | K::LBracket | K::LBrace))
        {
            if let Some(arms) = rules.get(&out[i].text) {
                let origin = out[i].clone();
                let rp = close_of(&out, lp)?;
                let args: Vec<Token> = out[lp + 1..rp]
                    .iter()
                    .filter(|x| !is_layout(x.kind))
                    .cloned()
                    .collect();
                count += 1;
                if count > MAX_MACRO_EXPANSIONS {
                    return Err(err(
                        origin.pos,
                        format!("macro expansion limit ({MAX_MACRO_EXPANSIONS}) exceeded (recursive macro?)"),
                    ));
                }
                let item = depth == 0;
                let exp = apply_rules(arms, &args, item, count, &origin)
                    .map_err(|m| err(origin.pos, format!("macro '{}': {m}", origin.text)))?;
                let mut end = rp;
                let s = nx(&out, rp + 1);
                if item && kind_at(&out, s) == Some(K::Semi) {
                    end = s;
                }
                out.splice(i..=end, exp);
                if out.len() > MAX_EXPANDED_TOKENS {
                    return Err(err(
                        origin.pos,
                        format!("expanded program exceeds {MAX_EXPANDED_TOKENS} tokens"),
                    ));
                }
                continue;
            }
        }
        match out[i].kind {
            K::LBrace => depth += 1,
            K::RBrace => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exp(src: &str) -> Result<String, String> {
        render_expanded(src).map_err(|e| e.message)
    }

    #[test]
    fn plain_programs_are_untouched() {
        let src = "fn main() { let a = 1; return; }\n";
        let toks = crate::lexer::lex_tokens(src).unwrap();
        assert_eq!(expand_tokens(toks.clone()).unwrap(), toks);
    }

    #[test]
    fn macro_hygiene_renames_template_locals_and_binds_args_once() {
        let src =
            "macro twice(x) { let t = x; t + t }\nfn main() { let t = 5; let r = twice!(t + 1); return; }\n";
        let dbg = render_expanded_debug(src).unwrap();
        assert!(dbg.contains("let x#m1 = ( t + 1 ) ;"), "{dbg}");
        assert!(dbg.contains("let t#m1 = x#m1 ;"), "{dbg}");
        assert!(dbg.contains("t#m1 + t#m1"), "{dbg}");
        let canon = render_expanded(src).unwrap();
        assert!(!canon.contains('#'), "canonical export leaked '#': {canon}");
        assert!(canon.contains("let x__h1 = ( t + 1 ) ;"), "{canon}");
        assert!(canon.contains("let t__h1 = x__h1 ;"), "{canon}");
        assert!(canon.contains("t__h1 + t__h1"), "{canon}");
        assert_eq!(render_expanded(&canon).unwrap(), canon);
    }

    #[test]
    fn type_tree_malformed_tokens_yield_single_opaque_leaf() {
        let empty: Vec<String> = Vec::new();
        assert_eq!(
            type_tree(&[], &empty),
            vec![("opaque".to_string(), String::new(), 0)]
        );
        let malformed = vec![
            "Sequence".to_string(),
            "(".to_string(),
            "i32".to_string(),
            ",".to_string(),
        ];
        let nodes = type_tree(&malformed, &empty);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].0, "opaque");
        assert_eq!(nodes[0].2, 0);
    }

    #[test]
    fn mangled_codec_ty_nesting_is_depth_bounded() {
        let deep = format!("Box__{}i32_encode", "Seq__".repeat(80));
        let src = format!(
            "derive(Codec) record Box<T> {{ v: T }}\nfn main() {{ let _ = {deep}; return; }}\n"
        );
        let err = render_expanded(&src).unwrap_err();
        assert!(
            err.message.contains("outside the codec domain"),
            "{}",
            err.message
        );
    }

    #[test]
    fn macro_errors_are_reported_at_the_invocation() {
        let src = "macro m(a) { a }\nfn main() { let r = m!(1, 2); return; }\n";
        let e = render_expanded(src).unwrap_err();
        assert!(
            e.message.contains("takes 1 argument(s), got 2"),
            "{}",
            e.message
        );
        assert_eq!(e.pos, src.find("m!(").unwrap());
        let e = exp("fn main() { let r = nope!(1); return; }\n").unwrap_err();
        assert!(e.contains("unknown macro 'nope'"), "{e}");
        let e = exp("macro r(a) { r!(a) }\nfn main() { let x = r!(1); return; }\n").unwrap_err();
        assert!(e.contains("expansion limit"), "{e}");
    }

    #[test]
    fn expansion_is_deterministic() {
        let src = "derive(Show, Eq, Schema) record P { x: i32, y: text }\nmacro sq(a) { a * a }\nfn main() { let z = sq!(sq!(2)); return; }\n";
        assert_eq!(exp(src).unwrap(), exp(src).unwrap());
    }

    #[test]
    fn derive_generates_functions_and_rejects_unsupported_fields() {
        let out = exp("derive(Show, Schema) record P<T> { x: T, y: i32 }\nfn main() { return; }\n")
            .unwrap();
        assert!(
            out.contains(
                "fn P_show < T > ( v : P < T > , show_T : Closure ( T -> text ) ) -> text"
            ),
            "{out}"
        );
        assert!(out.contains("\"record P<T> { x: T, y: i32 }\""), "{out}");
        let e =
            exp("derive(Show) record Q { s: Sequence(i32) }\nfn main() { return; }\n").unwrap_err();
        assert!(e.contains("has no Show"), "{e}");
        let e = exp("derive(Debug) record Q { a: i32 }\nfn main() { return; }\n").unwrap_err();
        assert!(
            e.contains("only Show, Eq, Schema, Reflect and Codec"),
            "{e}"
        );
    }
}
