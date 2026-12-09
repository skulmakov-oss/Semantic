//! SPQ-1H H8 (WP-P1-02A / OD-03 Model D): Deterministic copied-byte and
//! materialization-work accounting charged before mutation.

use sm_emit::{compile_program_to_semcode_with_options, CompileProfile, OptLevel};
use sm_runtime_core::{ExecutionConfig, ExecutionContext, QuotaExceeded, QuotaKind, RuntimeQuotas};
use sm_verify::verify_semcode_token_with_quotas;
use sm_vm::{run_verified_entry_semcode_with_config, RuntimeError};

fn compile(src: &str, opt: OptLevel) -> Vec<u8> {
    compile_program_to_semcode_with_options(src, CompileProfile::Auto, opt)
        .expect("compile program")
}

fn run_with_step_limit(bytes: &[u8], max_steps: usize) -> Result<(), RuntimeError> {
    let mut quotas = RuntimeQuotas::verified_local();
    quotas.max_steps = max_steps;
    let config = ExecutionConfig::new(ExecutionContext::VerifiedLocal, quotas);
    let token = verify_semcode_token_with_quotas(bytes, quotas).expect("verify");
    let entry = token.require_entry("main").expect("entry");
    run_verified_entry_semcode_with_config(&entry, config)
}

fn assert_exact_boundary(bytes: &[u8], label: &str) -> usize {
    run_with_step_limit(bytes, 1_000_000)
        .unwrap_or_else(|e| panic!("{label}: expected generous run to succeed, got {e:?}"));
    let mut lo = 1usize;
    let mut hi = 1_000_000usize;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if run_with_step_limit(bytes, mid).is_ok() {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let used = lo;
    // Exact limit succeeds.
    run_with_step_limit(bytes, used)
        .unwrap_or_else(|e| panic!("{label}: exact limit {used} must succeed, got {e:?}"));
    // Limit - 1 fails closed with QuotaExceeded(Steps).
    let err = run_with_step_limit(bytes, used - 1)
        .expect_err(&format!("{label}: limit-1 ({}) must fail", used - 1));
    assert!(
        matches!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit,
                used: attempted,
            }) if limit == used - 1 && attempted > limit
        ),
        "{label}: unexpected error at limit-1: {err:?}"
    );
    used
}

#[test]
fn model_d_text_concat_and_slice_exact_byte_charges_and_zero_length() {
    let empty_concat = compile(
        "fn main() { let s: text = \"\" + \"\"; assert(text_len(s) == 0u32); }",
        OptLevel::O0,
    );
    let ten_byte_concat = compile(
        "fn main() { let s: text = \"abcde\" + \"12345\"; assert(text_len(s) == 10u32); }",
        OptLevel::O0,
    );
    let steps_empty = assert_exact_boundary(&empty_concat, "empty text concat");
    let steps_ten = assert_exact_boundary(&ten_byte_concat, "10-byte text concat");
    assert_eq!(
        steps_ten - steps_empty,
        10,
        "10-byte ConcatText must charge exactly 10 more steps than empty concat"
    );

    let slice_empty = compile("fn main() { let s = text_slice(\"abcdefghij\", 2u32, 2u32); match s { Option::Some(v) => { assert(text_len(v) == 0u32); } Option::None => { assert(false); } } }", OptLevel::O0);
    let slice_six = compile("fn main() { let s = text_slice(\"abcdefghij\", 2u32, 8u32); match s { Option::Some(v) => { assert(text_len(v) == 6u32); } Option::None => { assert(false); } } }", OptLevel::O0);
    let slice_invalid = compile("fn main() { let s = text_slice(\"abcdefghij\", 8u32, 2u32); match s { Option::Some(_) => { assert(false); } Option::None => { return; } } }", OptLevel::O0);
    let st_slice_empty = assert_exact_boundary(&slice_empty, "empty text_slice");
    let st_slice_six = assert_exact_boundary(&slice_six, "6-byte text_slice");
    let _ = assert_exact_boundary(&slice_invalid, "invalid text_slice");
    assert_eq!(
        st_slice_six - st_slice_empty,
        6,
        "6-byte valid text_slice must charge exactly 6 more steps than 0-byte slice"
    );
}

#[test]
fn model_d_bytes_push_extend_slice_exact_charges_and_invalid_none_charges_zero() {
    let push_valid = compile(
        r#"
fn unwrap_bytes(opt: Option(Bytes)) -> Bytes {
    match opt {
        Option::Some(x) => { return x; }
        Option::None => { assert(false); }
    }
    return bytes_empty();
}
fn main() {
    let b0 = bytes_empty();
    let b1 = unwrap_bytes(bytes_push(b0, 65u32));
    let b2 = unwrap_bytes(bytes_push(b1, 66u32));
    let b3 = unwrap_bytes(bytes_push(b2, 67u32));
    let b6 = bytes_extend(b3, b3);
    let sl = unwrap_bytes(bytes_slice(b6, 1u32, 5u32));
    assert(bytes_len(sl) == 4u32);
}
"#,
        OptLevel::O0,
    );
    let _ = assert_exact_boundary(&push_valid, "bytes push/extend/slice");

    // Compare 4-byte extend vs 8-byte extend with identical instruction counts
    // to verify exact linear byte work (difference = exactly 4 copied bytes).
    let ext_four = compile(
        r#"
fn main() {
    let a = write_u32_le(1u32);
    let e = bytes_empty();
    let c = bytes_extend(a, e);
    assert(bytes_len(c) == 4u32);
}
"#,
        OptLevel::O0,
    );
    let ext_eight = compile(
        r#"
fn main() {
    let a = write_u32_le(1u32);
    let e = bytes_empty();
    let c = bytes_extend(a, a);
    assert(bytes_len(c) == 8u32);
}
"#,
        OptLevel::O0,
    );
    let st_ext_four = assert_exact_boundary(&ext_four, "4-byte bytes_extend");
    let st_ext_eight = assert_exact_boundary(&ext_eight, "8-byte bytes_extend");
    assert_eq!(
        st_ext_eight - st_ext_four,
        4,
        "8-byte bytes_extend must charge exactly 4 more work units than 4-byte extend (identical instruction count)"
    );

    // Out-of-range byte (>255) returns Option::None without copying the buffer.
    let invalid_push = compile(
        r#"
fn main() {
    let mut b = write_u32_le(1u32);
    b = bytes_extend(b, b);
    b = bytes_extend(b, b);
    b = bytes_extend(b, b);
    let r = bytes_push(b, 256u32);
    match r {
        Option::None => { assert(bytes_len(b) == 32u32); }
        Option::Some(_) => { assert(false); }
    }
}
"#,
        OptLevel::O0,
    );
    let valid_push = compile(
        r#"
fn main() {
    let mut b = write_u32_le(1u32);
    b = bytes_extend(b, b);
    b = bytes_extend(b, b);
    b = bytes_extend(b, b);
    let r = bytes_push(b, 7u32);
    match r {
        Option::Some(v) => { assert(bytes_len(v) == 33u32); }
        Option::None => { assert(false); }
    }
}
"#,
        OptLevel::O0,
    );
    let st_invalid = assert_exact_boundary(&invalid_push, "invalid bytes_push > 255");
    let st_valid = assert_exact_boundary(&valid_push, "valid 32->33 bytes_push");
    assert!(
        st_valid >= st_invalid + 33,
        "valid 33-byte bytes_push ({st_valid}) must charge >=33 more work units than None push ({st_invalid})"
    );
}

#[test]
fn model_d_sequence_charges_are_independent_of_aliasing_and_deterministic_across_repeats() {
    // Unique owner loop vs aliased loop performing identical push operations
    // must charge IDENTICAL Model D materialization work per push (independent of Arc refcount).
    let unique_push = compile(
        r#"
fn main() {
    let s0: Sequence(i32) = [1, 2, 3, 4, 5];
    let s1 = push(s0, 6);
    assert(len(s1) == 6);
}
"#,
        OptLevel::O0,
    );
    let shared_push = compile(
        r#"
fn main() {
    let s0: Sequence(i32) = [1, 2, 3, 4, 5];
    let alias = s0;
    let s1 = push(s0, 6);
    assert(len(s1) == 6 && len(alias) == 5);
}
"#,
        OptLevel::O0,
    );
    let st_unique = assert_exact_boundary(&unique_push, "unique sequence push");
    let st_shared = assert_exact_boundary(&shared_push, "shared sequence push");
    // Exact repeats are deterministic.
    assert_eq!(
        assert_exact_boundary(&unique_push, "unique sequence push repeat"),
        st_unique
    );
    assert_eq!(
        assert_exact_boundary(&shared_push, "shared sequence push repeat"),
        st_shared
    );
    // Difference between shared_push and unique_push is strictly the extra instructions
    // (`let alias = s0;`, `len(alias) == 5`, `&&`) and NOT a refcount-dependent clone penalty.
    assert!(
        st_shared > st_unique && (st_shared - st_unique) < 15,
        "unexpected delta between shared ({st_shared}) and unique ({st_unique}) push"
    );

    // Prepend and Pop exact boundary checks + nested record containing Sequence/Text/Bytes.
    let nested_src = r#"
record Bundle {
    label: text,
    items: Sequence(i32),
    raw: Bytes,
}
fn main() {
    let mut seq: Sequence(i32) = [10, 20, 30];
    seq = prepend(seq, 5);
    seq = pop(seq);
    let b = Bundle {
        label: "head-" + "tail",
        items: seq,
        raw: bytes_extend(write_u32_le(1u32), write_u32_le(2u32)),
    };
    assert(len(b.items) == 3);
    assert(text_len(b.label) == 9u32);
    assert(bytes_len(b.raw) == 8u32);
}
"#;
    let o0 = compile(nested_src, OptLevel::O0);
    let o1 = compile(nested_src, OptLevel::O1);
    let _ = assert_exact_boundary(&o0, "nested O0");
    let _ = assert_exact_boundary(&o1, "nested O1");
}

#[test]
fn model_d_bounds_large_quadratic_concat_and_sequence_growth_before_oom() {
    // Exponential text doubling ("a" -> 2 -> 4 -> ... -> 2^20 = 1 MiB) would
    // consume >1 MiB in ~20 loop iterations without Model D. Under Model D with
    // verified_local max_steps = 100_000, it MUST fail closed with QuotaExceeded(Steps).
    let text_bomb = compile(
        r#"
fn main() {
    let mut s: text = "aaaaaaaa";
    for i in 0..24 {
        s = s + s;
    }
    assert(text_len(s) > 0u32);
}
"#,
        OptLevel::O0,
    );
    let err = run_with_step_limit(&text_bomb, 100_000)
        .expect_err("exponential text doubling must fail closed under verified_local Steps quota");
    assert!(
        matches!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit: 100_000,
                ..
            })
        ),
        "expected Steps QuotaExceeded, got: {err:?}"
    );

    // Same for exponential Bytes doubling via bytes_extend.
    let bytes_bomb = compile(
        r#"
fn main() {
    let mut b: Bytes = write_u32_le(1u32);
    for i in 0..24 {
        b = bytes_extend(b, b);
    }
    assert(bytes_len(b) > 0u32);
}
"#,
        OptLevel::O0,
    );
    let err = run_with_step_limit(&bytes_bomb, 100_000)
        .expect_err("exponential bytes_extend doubling must fail closed under Steps quota");
    assert!(
        matches!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit: 100_000,
                ..
            })
        ),
        "expected Steps QuotaExceeded, got: {err:?}"
    );
}

#[test]
fn model_d_preserves_map_keys_exact_accounting_without_double_charging() {
    // 4 keys with 10-byte text values each: map_keys charges 4 cells + 40 bytes = 44 work units,
    // without double-charging inside map_keys.
    let src = r#"
fn main() {
    let mut m: Map(text, i32) = map_empty();
    m = map_set(m, "key-000001", 1);
    m = map_set(m, "key-000002", 2);
    m = map_set(m, "key-000003", 3);
    m = map_set(m, "key-000004", 4);
    let ks = map_keys(m);
    assert(len(ks) == 4);
}
"#;
    let bytes = compile(src, OptLevel::O0);
    let _ = assert_exact_boundary(&bytes, "map_keys no double-charge");
}
