enum Quad { N, F, T, S }
fn main() {
    let sensor = Quad::S;
    if sensor { println!("ON"); }
}
