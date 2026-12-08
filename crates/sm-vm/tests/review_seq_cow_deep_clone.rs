//! Independent review regression (SEMANTIC-GM-FINAL-QUALIFICATION-001, finding GM-R-01).
//! Invariant: copy-on-write of a *shared* sequence buffer must not recurse on the
//! host stack in proportion to the inline depth of its elements. A guest can build
//! an arbitrarily deep inline value (a closure capturing the previous closure).
//! Each program asserts in-guest that the alias kept its old contents, proving the
//! copy-on-write path really ran.
use sm_verify::verify_semcode_token;
use sm_vm::run_verified_entry_semcode;

// Fixed, platform-independent host stack for the VM thread.
const VM_STACK: usize = 1 << 20;
// Within the default verified-local Steps budget (100_000).
const DEEP: u32 = 4_000;

fn program(depth: u32, op: &str) -> String {
    let tail = match op {
        "push" => "let ys: Sequence(Closure(i32 -> i32)) = push(xs, f);\n    assert(len(ys) == 2);",
        "prepend" => {
            "let ys: Sequence(Closure(i32 -> i32)) = prepend(xs, f);\n    assert(len(ys) == 2);"
        }
        "pop" => "let ys: Sequence(Closure(i32 -> i32)) = pop(xs);\n    assert(len(ys) == 0);",
        _ => unreachable!(),
    };
    format!(
        "fn main() {{
    let mut f: Closure(i32 -> i32) = (x => x + 1);
    let mut i: i32 = 0;
    while i < {depth} {{
        let g: Closure(i32 -> i32) = f;
        f = (x => {{ let h: Closure(i32 -> i32) = g; x }});
        i = i + 1;
    }}
    let xs: Sequence(Closure(i32 -> i32)) = [f];
    {tail}
    assert(len(xs) == 1);
    return;
}}
"
    )
}

fn run_on_fixed_stack(src: String) {
    std::thread::Builder::new()
        .stack_size(VM_STACK)
        .spawn(move || {
            let bytes = sm_emit::compile_program_to_semcode(&src).expect("compile");
            let token = verify_semcode_token(&bytes).expect("verify");
            let entry = token.require_entry("main").expect("entry");
            run_verified_entry_semcode(&entry).expect("verified execution must complete");
        })
        .expect("spawn")
        .join()
        .expect("VM thread must not panic");
}

#[test]
fn review_cow_positive_control_shallow_push_prepend_pop() {
    for op in ["push", "prepend", "pop"] {
        run_on_fixed_stack(program(10, op));
    }
}

#[test]
fn review_cow_shared_push_of_deep_closure_chain_is_stack_bounded() {
    run_on_fixed_stack(program(DEEP, "push"));
}

#[test]
fn review_cow_shared_prepend_of_deep_closure_chain_is_stack_bounded() {
    run_on_fixed_stack(program(DEEP, "prepend"));
}

#[test]
fn review_cow_shared_pop_of_deep_closure_chain_is_stack_bounded() {
    run_on_fixed_stack(program(DEEP, "pop"));
}
