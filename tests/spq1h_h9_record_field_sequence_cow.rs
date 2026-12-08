//! SPQ-1H H9 (WP-P1-02B): Record-field `Sequence` copy-on-write optimization
//! preserving persistent-value aliasing, `#2045` loop tuple-destructuring
//! ownership soundness, and Model D deterministic accounting with zero ISA change.

use sm_emit::{compile_program_to_semcode_with_options, CompileProfile, OptLevel};
use sm_runtime_core::{ExecutionConfig, ExecutionContext, RuntimeQuotas};
use sm_verify::verify_semcode_token_with_quotas;
use sm_vm::run_verified_entry_semcode_with_config;

fn compile_and_run_both(src: &str, max_steps: usize) {
    for opt in [OptLevel::O0, OptLevel::O1] {
        let bytes = compile_program_to_semcode_with_options(src, CompileProfile::Auto, opt)
            .unwrap_or_else(|e| panic!("compile {opt:?} failed: {e:?}"));
        let mut quotas = RuntimeQuotas::verified_local();
        quotas.max_steps = max_steps;
        let token = verify_semcode_token_with_quotas(&bytes, quotas).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let config = ExecutionConfig::new(ExecutionContext::VerifiedLocal, quotas);
        run_verified_entry_semcode_with_config(&entry, config)
            .unwrap_or_else(|e| panic!("run {opt:?} failed: {e:?}"));
    }
}

#[test]
fn record_field_sequence_cow_preserves_aliasing_and_sibling_records() {
    let src = r#"
record Box {
    xs: Sequence(i32),
    tag: i32,
}

fn step(b: Box, x: i32) -> Box {
    return Box { xs: push(b.xs, x), tag: b.tag + 1 };
}

fn main() {
    let other: Box = Box { xs: [100, 200], tag: 7 };
    let mut b: Box = Box { xs: [1], tag: 0 };
    let snap0: Box = b;
    let mut i: i32 = 0;
    while i < 64 {
        b = Box { xs: push(b.xs, i), tag: b.tag + 1 };
        i = i + 1;
    }
    let snap64: Box = b;
    while i < 128 {
        b = step(b, i);
        i = i + 1;
    }
    assert(len(other.xs) == 2 && other.xs[1] == 200 && other.tag == 7);
    assert(len(snap0.xs) == 1 && snap0.xs[0] == 1 && snap0.tag == 0);
    assert(len(snap64.xs) == 65 && snap64.xs[64] == 63 && snap64.tag == 64);
    assert(len(b.xs) == 129 && b.xs[128] == 127 && b.tag == 128);
}
"#;
    compile_and_run_both(src, 500_000);
}

#[test]
fn record_field_sequence_cow_preserves_issue_2045_tuple_destructuring_loop_and_branches() {
    let src = r#"
record Acc {
    items: Sequence(i32),
    sum: i32,
}

fn advance(a: Acc, x: i32) -> (Acc, i32) {
    let next: Acc = Acc { items: push(a.items, x), sum: a.sum + x };
    return (next, x + 1);
}

fn main() {
    let mut a: Acc = Acc { items: [], sum: 0 };
    let mut k: i32 = 0;
    while k < 40 {
        if k % 2 == 0 {
            let (next_a, next_k): (Acc, i32) = advance(a, k);
            a = next_a;
            k = next_k;
        } else {
            a = Acc { items: push(a.items, k * 10), sum: a.sum + k * 10 };
            k = k + 1;
        }
    }
    assert(len(a.items) == 40);
    assert(a.items[0] == 0);
    assert(a.items[1] == 10);
    assert(a.items[38] == 38);
    assert(a.items[39] == 390);
}
"#;
    compile_and_run_both(src, 500_000);
}
