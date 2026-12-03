use std::sync::Arc;

use sm_emit::{compile_program_to_semcode_with_options, CompileProfile, OptLevel};
use sm_format::semcode_format::{
    CallableValueFamily, CAP_MAP_OBSERVATION, MAGIC22, MAGIC25, MAGIC26, MAGIC27,
};
use sm_ir::{emit_ir_to_semcode, IrFunction, IrInstr};
use sm_runtime_core::{ExecutionConfig, ExecutionContext, QuotaKind};
use sm_verify::{verify_semcode_token, VerificationCode};
use sm_vm::{
    run_verified_function_semcode_with_args, run_verified_function_semcode_with_args_and_config,
    MapKey, RuntimeError, SemMap, Value,
};

fn with_main(source: &str) -> String {
    format!("{source}\nfn main() {{ return; }}\n")
}

fn compile(src: &str, opt: OptLevel) -> Vec<u8> {
    compile_program_to_semcode_with_options(&with_main(src), CompileProfile::RustLike, opt)
        .unwrap_or_else(|error| panic!("compile {opt:?}: {error}"))
}

fn run(bytes: &[u8], args: Vec<Value>) -> Result<Value, RuntimeError> {
    let token = verify_semcode_token(bytes).expect("verifier admission");
    assert_eq!(token.artifact_hash(), sm_format::sha256::sha256(bytes));
    let entry = token.require_entry("probe").expect("probe entry");
    run_verified_function_semcode_with_args(&entry, args)
}

fn outcome(src: &str) -> Value {
    let mut results = [OptLevel::O0, OptLevel::O1].map(|opt| {
        let bytes = compile(src, opt);
        assert_eq!(bytes, compile(src, opt), "repeated {opt:?} build");
        assert_eq!(&bytes[..8], &MAGIC27);
        run(&bytes, vec![]).expect("verified execution")
    });
    assert_eq!(results[0], results[1]);
    std::mem::replace(&mut results[0], Value::Unit)
}

fn sequence(values: impl IntoIterator<Item = Value>) -> Value {
    Value::Sequence(Arc::new(values.into_iter().collect()))
}

#[test]
fn native_observation_is_ordered_exact_and_persistent() {
    let numbers = outcome(
        r#"
fn probe() -> Sequence(i32) {
    let mut m: Map(i32, i32) = map_empty();
    m = map_set(m, 2147483647, 0);
    m = map_set(m, -2147483647 - 1, 2);
    m = map_set(m, 0, 0);
    let before = m;
    let keys = map_keys(m);
    m = map_set(m, -1, 0);
    m = map_set(m, 0, 9);
    assert(map_len(before) == 3);
    assert(map_len(m) == 4);
    assert(len(keys) == 3);
    assert(map_contains(m, -1));
    assert(map_get(m, 0, 7) == 9);
    return map_keys(m);
}
"#,
    );
    assert_eq!(
        numbers,
        sequence([i32::MIN, -1, 0, i32::MAX].map(Value::I32))
    );
    let unsigned = outcome(
        r#"
fn probe() -> Sequence(u32) {
    let mut m: Map(u32, i32) = map_empty();
    assert(map_len(m) == 0);
    assert(len(map_keys(m)) == 0);
    m = map_set(m, 4294967295u32, 0);
    m = map_set(m, 2147483648u32, 0);
    m = map_set(m, 0u32, 0);
    return map_keys(m);
}
"#,
    );
    assert_eq!(
        unsigned,
        sequence([0, 2_147_483_648, u32::MAX].map(Value::U32))
    );
    assert_eq!(
        outcome(
            r#"
fn probe() -> Sequence(bool) {
    let mut m: Map(bool, i32) = map_empty();
    m = map_set(m, true, 0);
    m = map_set(m, false, 0);
    return map_keys(m);
}
"#
        ),
        sequence([false, true].map(Value::Bool))
    );
    assert_eq!(
        outcome(
            r#"
fn probe() -> bool {
    let mut m: Map(quad, i32) = map_empty();
    m = map_set(m, S, 0);
    m = map_set(m, T, 0);
    m = map_set(m, N, 0);
    m = map_set(m, F, 0);
    let keys = map_keys(m);
    return keys[0] == N && keys[1] == F && keys[2] == T && keys[3] == S;
}
"#
        ),
        Value::Bool(true)
    );
    let texts = ["b", "", "a", "ab", "é", "é", "Z", "𐀀", "a"];
    let mut src =
        String::from("fn probe() -> Sequence(text) { let mut m: Map(text, i32) = map_empty();\n");
    for text in texts {
        src.push_str(&format!("m = map_set(m, \"{text}\", 0);\n"));
    }
    src.push_str("return map_keys(m); }");
    let mut expected = texts.to_vec();
    expected.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    expected.dedup();
    assert_eq!(
        outcome(&src),
        sequence(expected.into_iter().map(|key| Value::Text(key.into())))
    );
}

#[test]
fn source_types_and_existing_user_functions_are_preserved() {
    for (source, required) in [
        (
            "fn probe() -> i32 { return map_len(1); }",
            "argument must be Map",
        ),
        (
            "fn probe() -> i32 { return map_len(); }",
            "takes exactly one positional",
        ),
        (
            "fn probe(m: Map(fx, i32)) -> i32 { return len(map_keys(m)); }",
            "does not support key type",
        ),
        (
            "fn probe(m: Map(i32, i32)) -> i32 { return map_len(m = m); }",
            "takes exactly one positional",
        ),
        (
            "fn probe(m: Map(i32, i32)) -> Sequence(u32) { return map_keys(m); }",
            "type mismatch",
        ),
    ] {
        let result = compile_program_to_semcode_with_options(
            &with_main(source),
            CompileProfile::RustLike,
            OptLevel::O0,
        );
        assert!(
            result.expect_err(source).to_string().contains(required),
            "{source}"
        );
    }
    let legacy = r#"
fn map_len(x: i32) -> i32 { return x + 1; }
fn map_keys(x: i32) -> i32 { return x + 2; }
fn probe() -> i32 { return map_len(map_keys(4)); }
"#;
    let bytes = compile(legacy, OptLevel::O0);
    assert_eq!(&bytes[..8], &MAGIC22);
    assert_eq!(run(&bytes, vec![]).unwrap(), Value::I32(7));
}

fn raw_call(name: &str, args: Vec<u16>, params: Vec<CallableValueFamily>) -> Vec<u8> {
    emit_ir_to_semcode(
        &[IrFunction {
            name: "probe".into(),
            params,
            instrs: vec![
                IrInstr::Call {
                    dst: Some(1),
                    name: name.into(),
                    args,
                },
                IrInstr::Ret { src: Some(1) },
            ],
            ownership_events: vec![],
        }],
        false,
    )
    .expect("emit call")
}

#[test]
fn header_and_verifier_bind_capability_and_arity() {
    let bytes = raw_call("map_len", vec![0], vec![CallableValueFamily::Map]);
    assert_eq!(&bytes[..8], &MAGIC27);
    assert_eq!(CAP_MAP_OBSERVATION.bits(), 1u64 << 30);
    for old in [MAGIC22, MAGIC25] {
        let mut downgraded = bytes.clone();
        downgraded[..8].copy_from_slice(&old);
        let report = verify_semcode_token(&downgraded).expect_err("downgraded builtin");
        assert!(report
            .diagnostics
            .iter()
            .any(|diag| diag.code == VerificationCode::CapabilityViolation));
    }
    let mut structural = bytes;
    structural[..8].copy_from_slice(&MAGIC26);
    assert!(verify_semcode_token(&structural).is_err());
    for name in ["map_len", "map_keys"] {
        let no_args = raw_call(name, vec![], vec![]);
        let report = verify_semcode_token(&no_args).expect_err("missing argument");
        assert!(report
            .diagnostics
            .iter()
            .any(|diag| diag.code == VerificationCode::CallArgumentCountMismatch));
        let wrong_family = raw_call(name, vec![0], vec![CallableValueFamily::I32]);
        assert!(matches!(
            run(&wrong_family, vec![Value::I32(7)]),
            Err(RuntimeError::TypeMismatchRuntime(_))
        ));
    }
}

#[test]
fn map_keys_charges_exact_cell_and_byte_work() {
    let artifact = raw_call("map_keys", vec![0], vec![CallableValueFamily::Map]);
    let token = verify_semcode_token(&artifact).unwrap();
    let entry = token.require_entry("probe").unwrap();
    let mut map = SemMap::new();
    map.insert(MapKey::Text("aa".into()), Value::Unit);
    map.insert(MapKey::Text("b".into()), Value::Unit);
    let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
    config.quotas.max_steps = 7; // CALL + RET + two cells + three text bytes.
    let result = run_verified_function_semcode_with_args_and_config(
        &entry,
        vec![Value::Map(map.clone())],
        config,
    );
    assert_eq!(
        result.unwrap(),
        sequence(["aa", "b"].map(|s| Value::Text(s.into())))
    );
    config.quotas.max_steps = 6;
    let error =
        run_verified_function_semcode_with_args_and_config(&entry, vec![Value::Map(map)], config)
            .unwrap_err();
    assert!(
        matches!(error, RuntimeError::QuotaExceeded(q) if q.kind == QuotaKind::Steps && q.limit == 6 && q.used == 7)
    );
}

#[test]
fn map_keys_bounds_output_and_rejects_heterogeneous_raw_keys() {
    let artifact = raw_call("map_keys", vec![0], vec![CallableValueFamily::Map]);
    let mut wide = SemMap::new();
    wide.insert(MapKey::Text("x".repeat(1_048_577)), Value::Unit);
    assert!(matches!(run(&artifact, vec![Value::Map(wide)]),
        Err(RuntimeError::QuotaExceeded(q)) if q.limit == 1_048_576 && q.used == 1_048_577));
    let mut large = SemMap::new();
    for key in 0..65_537 {
        large.insert(MapKey::I32(key), Value::Unit);
    }
    assert!(matches!(run(&artifact, vec![Value::Map(large)]),
        Err(RuntimeError::QuotaExceeded(q)) if q.limit == 65_536 && q.used == 65_537));
    let mut mixed = SemMap::new();
    mixed.insert(MapKey::I32(1), Value::Unit);
    mixed.insert(MapKey::Text("1".into()), Value::Unit);
    assert!(matches!(
        run(&artifact, vec![Value::Map(mixed)]),
        Err(RuntimeError::TypeMismatchRuntime(_))
    ));
}
