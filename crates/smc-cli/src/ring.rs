//! SEP-W5T / RO-07-4: word-level ring normalization over Z/2^32.
//!
//! Every 32-bit integer value built by `+`, `-` and `*` gets a canonical
//! polynomial with coefficients mod 2^32 over *atoms*: any other 32-bit value
//! (a parameter, a quotient, a load, a call result) is an opaque atom, named
//! by its literal vector. Two values whose polynomials are equal are equal as
//! 32-bit words for every input, because polynomial identity in
//! (Z/2^32)[atoms] is identity of the functions mod 2^32. This holds for the
//! wrapping i32 operations and for the low words of u32 operations (a u32
//! overflow traps and ends the path, so the value is only observed where it
//! equals the word). It never makes two distinct values equal; it only lets
//! `a * (b + c) == a * b + a * c` be decided without a multiplier search.

use std::collections::{BTreeMap, HashMap};

use crate::sat::{Lit, FALSE, TRUE};

/// A monomial: sorted atom ids (with repetition for powers).
type Mono = Vec<u32>;
/// A polynomial: monomial -> non-zero coefficient mod 2^32.
pub(crate) type Poly = BTreeMap<Mono, u32>;

/// Polynomials larger than this are not kept (the value stays a word).
const MAX_TERMS: usize = 256;
const MAX_DEGREE: usize = 8;

#[derive(Clone, Copy)]
pub(crate) enum Op {
    Add,
    Sub,
    Mul,
}

#[derive(Default)]
pub(crate) struct Ring {
    atoms: HashMap<Vec<Lit>, u32>,
    of: HashMap<Vec<Lit>, Poly>,
}

fn constant(bits: &[Lit]) -> Option<u32> {
    let mut v = 0u32;
    for (i, l) in bits.iter().enumerate() {
        match *l {
            TRUE => v |= 1 << i,
            FALSE => {}
            _ => return None,
        }
    }
    Some(v)
}

fn add_term(p: &mut Poly, m: Mono, c: u32) {
    let e = p.entry(m.clone()).or_insert(0);
    *e = e.wrapping_add(c);
    if *e == 0 {
        p.remove(&m);
    }
}

impl Ring {
    /// The polynomial of a 32-bit word: recorded, a constant, or a new atom.
    fn poly(&mut self, bits: &[Lit]) -> Poly {
        if let Some(p) = self.of.get(bits) {
            return p.clone();
        }
        let mut p = Poly::new();
        if let Some(k) = constant(bits) {
            if k != 0 {
                p.insert(Vec::new(), k);
            }
            return p;
        }
        let n = self.atoms.len() as u32;
        let id = *self.atoms.entry(bits.to_vec()).or_insert(n);
        p.insert(vec![id], 1);
        p
    }

    /// Notes that the word `r` is `a op b` (mod 2^32).
    pub(crate) fn record(&mut self, r: &[Lit], op: Op, a: &[Lit], b: &[Lit]) {
        if r.len() != 32 || a.len() != 32 || b.len() != 32 || self.of.contains_key(r) {
            return;
        }
        let (pa, pb) = (self.poly(a), self.poly(b));
        let mut p = pa.clone();
        match op {
            Op::Add => pb.into_iter().for_each(|(m, c)| add_term(&mut p, m, c)),
            Op::Sub => pb
                .into_iter()
                .for_each(|(m, c)| add_term(&mut p, m, c.wrapping_neg())),
            Op::Mul => {
                p = Poly::new();
                if pa.len() * pb.len() > MAX_TERMS * 4 {
                    return;
                }
                for (ma, ca) in &pa {
                    for (mb, cb) in &pb {
                        let mut m: Mono = ma.iter().chain(mb).copied().collect();
                        if m.len() > MAX_DEGREE {
                            return;
                        }
                        m.sort_unstable();
                        add_term(&mut p, m, ca.wrapping_mul(*cb));
                    }
                }
            }
        }
        if p.len() <= MAX_TERMS {
            self.of.insert(r.to_vec(), p);
        }
    }

    /// Whether the words `a` and `b` are provably equal for every input.
    pub(crate) fn same(&mut self, a: &[Lit], b: &[Lit]) -> bool {
        if a.len() != 32 || b.len() != 32 {
            return false;
        }
        let known = |r: &Ring, x: &[Lit]| r.of.contains_key(x) || constant(x).is_some();
        known(self, a) && known(self, b) && self.poly(a) == self.poly(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sat::Cnf;

    enum E {
        Var(usize),
        K(u32),
        Bin(Op, Box<E>, Box<E>),
    }

    fn gen(next: &mut dyn FnMut(u64) -> u64, depth: u32) -> E {
        if depth == 0 || next(3) == 0 {
            return if next(4) < 3 {
                E::Var(next(3) as usize)
            } else {
                E::K(next(5) as u32)
            };
        }
        let op = [Op::Add, Op::Sub, Op::Mul][next(3) as usize];
        E::Bin(
            op,
            Box::new(gen(next, depth - 1)),
            Box::new(gen(next, depth - 1)),
        )
    }

    /// Builds `e` over `vars`; with `ring`, records every operation.
    fn build(c: &mut Cnf, ring: &mut Option<&mut Ring>, vars: &[Vec<Lit>], e: &E) -> Vec<Lit> {
        match e {
            E::Var(i) => vars[*i].clone(),
            E::K(k) => Cnf::constant(u64::from(*k), 32),
            E::Bin(op, a, b) => {
                let (a, b) = (build(c, ring, vars, a), build(c, ring, vars, b));
                let r = match op {
                    Op::Add => c.add(&a, &b, FALSE).0,
                    Op::Sub => c.sub(&a, &b).0,
                    Op::Mul => c.mul(&a, &b, 32),
                };
                if let Some(ring) = ring {
                    ring.record(&r, *op, &a, &b);
                }
                r
            }
        }
    }

    fn word(bits: &[Lit]) -> u32 {
        constant(bits).expect("folded to a constant")
    }

    /// Soundness: whenever the ring calls two random expressions equal, their
    /// circuits, evaluated on constant inputs (the builder folds), agree on
    /// random words. Distributivity and commutativity are recognized; distinct
    /// atoms and non-identities are not merged.
    #[test]
    fn equal_polynomials_are_equal_words() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let (mut agreed, mut differ) = (0, 0);
        for _ in 0..3000 {
            let (ex, ey) = (gen(&mut next, 3), gen(&mut next, 3));
            let mut c = Cnf::new();
            let mut ring = Ring::default();
            let vars: Vec<Vec<Lit>> = (0..3).map(|_| c.fresh_bv(32)).collect();
            let x = build(&mut c, &mut Some(&mut ring), &vars, &ex);
            let y = build(&mut c, &mut Some(&mut ring), &vars, &ey);
            let same = ring.same(&x, &y);
            let mut all_equal = true;
            for _ in 0..16 {
                let vals: Vec<Vec<Lit>> =
                    (0..3).map(|_| Cnf::constant(next(1 << 32), 32)).collect();
                let mut k = Cnf::new();
                let (vx, vy) = (
                    build(&mut k, &mut None, &vals, &ex),
                    build(&mut k, &mut None, &vals, &ey),
                );
                if word(&vx) != word(&vy) {
                    all_equal = false;
                }
            }
            if same {
                assert!(all_equal, "ring called distinct words equal");
                agreed += 1;
            } else if !all_equal {
                differ += 1;
            }
        }
        assert!(agreed > 10 && differ > 500, "{agreed} {differ}");
        // a*(b+c) == a*b + c*a.
        let mut c = Cnf::new();
        let mut ring = Ring::default();
        let v: Vec<Vec<Lit>> = (0..3).map(|_| c.fresh_bv(32)).collect();
        let dist = E::Bin(
            Op::Mul,
            Box::new(E::Var(0)),
            Box::new(E::Bin(Op::Add, Box::new(E::Var(1)), Box::new(E::Var(2)))),
        );
        let expanded = E::Bin(
            Op::Add,
            Box::new(E::Bin(Op::Mul, Box::new(E::Var(0)), Box::new(E::Var(1)))),
            Box::new(E::Bin(Op::Mul, Box::new(E::Var(2)), Box::new(E::Var(0)))),
        );
        let l = build(&mut c, &mut Some(&mut ring), &v, &dist);
        let r = build(&mut c, &mut Some(&mut ring), &v, &expanded);
        assert!(ring.same(&l, &r));
        assert!(!ring.same(&v[0], &v[1]), "distinct atoms are never merged");
        // Unrecorded words are never claimed equal.
        let mut fresh = Ring::default();
        assert!(!fresh.same(&l, &r));
    }
}
