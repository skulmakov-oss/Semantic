use std::collections::BTreeMap;

use sm_emit::{compile_program_to_semcode_with_options, CompileProfile, OptLevel};
use sm_format::semcode_format::{CallableValueFamily, CAP_STRUCTURAL_MAP_KEYS, MAGIC27, MAGIC28};
use sm_ir::{emit_ir_to_semcode, IrFunction, IrInstr};
use sm_runtime_core::RecordCarrier;
use sm_verify::{verify_semcode_token, VerificationCode};
use sm_vm::{run_verified_function_semcode_with_args, RuntimeError, SemMap, Value};

fn compile(source: &str, opt: OptLevel) -> Result<Vec<u8>, String> {
    compile_program_to_semcode_with_options(
        &format!("{source}\nfn main() {{ return; }}\n"),
        CompileProfile::RustLike,
        opt,
    )
    .map_err(|error| error.to_string())
}

fn run(bytes: &[u8], args: Vec<Value>) -> Result<Value, RuntimeError> {
    let token = verify_semcode_token(bytes).expect("admit exact bytes");
    assert_eq!(token.artifact_hash(), sm_format::sha256::sha256(bytes));
    let entry = token.require_entry("probe").expect("probe entry");
    run_verified_function_semcode_with_args(&entry, args)
}

fn record(name: &str, fields: Vec<Value>) -> Value {
    Value::Record(RecordCarrier {
        type_name: name.into(),
        slots: fields,
    })
}

#[test]
fn keyv1_uses_all_fields_order_and_exact_text_bytes() {
    let entries = [
        (("a", "b:c", "d", 0), 1),
        (("a:b", "c", "d", 0), 2),
        (("a", "b:c", "é", 0), 3),
        (("a", "b:c", "é", 0), 4),
        (("a", "b:c", "d", i32::MAX), 5),
        (("a", "b:c", "d", i32::MIN), 6),
        (("b", "b:c", "d", 0), 7),
        (("a", "x", "d", 0), 8),
        (("a", "b:c", "x", 0), 9),
        (("a", "b:c", "d", 0), 0),
    ];
    let mut source = String::from(
        r#"
record KeyV1 { scope: text, subject: text, predicate: text, epoch: i32 }
fn probe() -> Sequence(KeyV1) {
    let mut m: Map(KeyV1, i32) = map_empty();
    assert(map_len(m) == 0);
"#,
    );
    let source_key = |(scope, subject, predicate, epoch)| {
        let epoch = if epoch == i32::MIN {
            "-2147483647 - 1".into()
        } else {
            i32::to_string(&epoch)
        };
        format!(
            r#"KeyV1 {{ epoch: {epoch}, predicate: "{predicate}", scope: "{scope}", subject: "{subject}" }}"#
        )
    };
    let mut expected = BTreeMap::new();
    for (key, value) in entries {
        source.push_str(&format!("m = map_set(m, {}, {value});\n", source_key(key)));
        expected.insert(key, value);
    }
    source.push_str(&format!("assert(map_len(m) == {});\n", expected.len()));
    for (key, value) in &expected {
        let key = source_key(*key);
        source.push_str(&format!(
            "assert(map_contains(m, {key}));\nassert(map_get(m, {key}, -1) == {value});\n"
        ));
    }
    source.push_str(
        r#"
    let old = m;
    let keys = map_keys(m);
    assert(map_get(m, keys[0], -1) >= 0);
    m = map_set(m, keys[0], 100);
    assert(map_get(m, keys[0], -1) == 100);
    assert(map_get(old, keys[0], -1) != 100);
    return keys;
}
"#,
    );
    let expected: Vec<_> = expected
        .keys()
        .map(|(scope, subject, predicate, epoch)| {
            record(
                "KeyV1",
                vec![
                    Value::Text((*scope).into()),
                    Value::Text((*subject).into()),
                    Value::Text((*predicate).into()),
                    Value::I32(*epoch),
                ],
            )
        })
        .collect();
    for opt in [OptLevel::O0, OptLevel::O1] {
        let bytes = compile(&source, opt).unwrap();
        assert_eq!(&bytes[..8], &MAGIC28);
        assert_eq!(bytes, compile(&source, opt).unwrap());
        let Value::Sequence(items) = run(&bytes, vec![]).unwrap() else {
            panic!("result family")
        };
        assert_eq!(items.as_ref(), &expected);
    }
}

#[test]
fn structural_order_supports_quad_boolean_and_unsigned_fields() {
    let source = r#"
record K { state: quad, flag: bool, index: u32 }
fn probe() -> bool {
    let mut m: Map(K, i32) = map_empty();
    m = map_set(m, K { state: S, flag: false, index: 0u32 }, 0);
    m = map_set(m, K { state: T, flag: false, index: 0u32 }, 0);
    m = map_set(m, K { state: F, flag: false, index: 0u32 }, 0);
    m = map_set(m, K { state: N, flag: true, index: 0u32 }, 0);
    m = map_set(m, K { state: N, flag: false, index: 4294967295u32 }, 0);
    m = map_set(m, K { state: N, flag: false, index: 2147483648u32 }, 0);
    let keys = map_keys(m);
    let k0 = keys[0]; let k1 = keys[1]; let k2 = keys[2];
    let k3 = keys[3]; let k4 = keys[4]; let k5 = keys[5];
    return map_len(m) == 6 && k0.index == 2147483648u32
        && k1.index == 4294967295u32 && k2.flag
        && k3.state == F && k4.state == T && k5.state == S;
}
"#;
    for opt in [OptLevel::O0, OptLevel::O1] {
        let bytes = compile(source, opt).unwrap();
        assert_eq!(run(&bytes, vec![]).unwrap(), Value::Bool(true));
    }
}

#[test]
fn unsupported_shape_and_nominal_mismatch_are_rejected_in_source() {
    for source in [
        "record K { field: Sequence(i32) } fn probe() { let m: Map(K,i32) = map_empty(); let _ = m; return; }",
        "record Inner { leaf: i32 } record K { field: Inner } fn probe() { let m: Map(K,i32) = map_empty(); let _ = m; return; }",
        "record K { field: f64 } fn probe(m: Map(K,i32)) -> Sequence(K) { return map_keys(m); }",
        "record K { a:i32, b:i32, c:i32, d:i32, e:i32, f:i32, g:i32, h:i32, i:i32 } fn probe() { let m: Map(K,i32) = map_empty(); let _ = m; return; }",
    ] {
        let error = compile(source, OptLevel::O0).expect_err(source);
        assert!(error.contains("one to eight scalar fields"), "{error}");
    }
    let mismatch = r#"
record A { value: i32 }
record B { value: i32 }
fn probe() -> bool {
    let m: Map(A, i32) = map_empty();
    return map_contains(m, B { value: 0 });
}
"#;
    assert!(compile(mismatch, OptLevel::O0)
        .unwrap_err()
        .contains("does not match"));
}

fn raw(name: &str, arity: u16, params: Vec<CallableValueFamily>) -> Vec<u8> {
    emit_ir_to_semcode(
        &[IrFunction {
            name: "probe".into(),
            params,
            instrs: vec![
                IrInstr::Call {
                    dst: Some(3),
                    name: name.into(),
                    args: (0..arity).collect(),
                },
                IrInstr::Ret { src: Some(3) },
            ],
            ownership_events: vec![],
        }],
        false,
    )
    .unwrap()
}

#[test]
fn structural_capability_arity_and_runtime_shape_are_authoritative() {
    let contains = raw(
        "$map_record_contains",
        2,
        vec![CallableValueFamily::Map, CallableValueFamily::Record],
    );
    assert_eq!(&contains[..8], &MAGIC28);
    assert_eq!(CAP_STRUCTURAL_MAP_KEYS.bits(), 1u64 << 31);
    let mut downgraded = contains.clone();
    downgraded[..8].copy_from_slice(&MAGIC27);
    let error = verify_semcode_token(&downgraded).expect_err("downgrade");
    assert!(error
        .diagnostics
        .iter()
        .any(|d| d.code == VerificationCode::CapabilityViolation));
    let bad_arity = raw("$map_record_contains", 1, vec![CallableValueFamily::Map]);
    let error = verify_semcode_token(&bad_arity).expect_err("missing key");
    assert!(error
        .diagnostics
        .iter()
        .any(|d| d.code == VerificationCode::CallArgumentCountMismatch));
    let set = raw(
        "$map_record_set",
        3,
        vec![
            CallableValueFamily::Map,
            CallableValueFamily::Record,
            CallableValueFamily::I32,
        ],
    );
    let map = run(
        &set,
        vec![
            Value::Map(SemMap::new()),
            record("A", vec![Value::I32(7)]),
            Value::I32(42),
        ],
    )
    .unwrap();
    assert_eq!(
        run(
            &contains,
            vec![map.clone(), record("A", vec![Value::I32(7)])]
        )
        .unwrap(),
        Value::Bool(true)
    );
    for wrong in [
        record("B", vec![Value::I32(7)]),
        record("A", vec![Value::U32(7)]),
        record("A", vec![record("Other", vec![Value::I32(7)])]),
        record("A", vec![]),
        record("A", vec![Value::I32(0); 9]),
    ] {
        assert!(matches!(
            run(&contains, vec![map.clone(), wrong]),
            Err(RuntimeError::TypeMismatchRuntime(_))
        ));
    }

    let fresh = Value::Map(SemMap::new());
    let exact = record("A", vec![Value::Text("x".repeat(16_374))]);
    assert!(run(&set, vec![fresh.clone(), exact, Value::I32(0)]).is_ok());
    let overflow = record("A", vec![Value::Text("x".repeat(16_375))]);
    assert!(matches!(
        run(&set, vec![fresh, overflow, Value::I32(0)]),
        Err(RuntimeError::QuotaExceeded(q)) if q.limit == 16_384 && q.used == 16_385
    ));
}
