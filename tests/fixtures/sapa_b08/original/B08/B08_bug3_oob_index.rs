fn main() {
    let xs = vec![10, 20];
    let idx = std::env::args().len() + 4;
    let v = xs[idx];
    println!("{}", v);
}
