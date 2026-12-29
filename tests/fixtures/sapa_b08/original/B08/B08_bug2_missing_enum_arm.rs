enum Mode { Idle, Run, Fault }
fn code(m: Mode) -> i32 {
    match m {
        Mode::Idle => 0,
        Mode::Run => 1,
    }
}
fn main() { let _ = code(Mode::Fault); }
