//! SEP-W5T / RO-07-4: bit-precise IEEE 754 binary64 over the CNF builder.
//!
//! Each operation is the exact VM operation (Rust `f64`, round to nearest,
//! ties to even; no traps). Subnormals, infinities and signed zero are exact. A
//! NaN result is the canonical quiet NaN: the VM exposes no NaN payload or sign
//! (no bit casts; `to_text` prints every NaN as `NaN`), so a payload is
//! deliberately left unspecified, not frozen. Bit vectors are little-endian:
//! bits 0..52 fraction, 52..63 exponent, 63 sign.

use crate::sat::{not, Cnf, Lit, FALSE, TRUE};

/// Width of the signed exponent arithmetic.
const EW: usize = 16;
const CANONICAL_NAN: u64 = 0x7ff8_0000_0000_0000;

struct Unpacked {
    sign: Lit,
    nan: Lit,
    inf: Lit,
    zero: Lit,
    /// The significand with the hidden bit (53 bits).
    m: Vec<Lit>,
    /// The exponent of the significand's least significant bit (signed).
    e: Vec<Lit>,
}

fn or_all(c: &mut Cnf, xs: &[Lit]) -> Lit {
    xs.iter().fold(FALSE, |acc, l| c.or(acc, *l))
}

fn konst(v: i64) -> Vec<Lit> {
    Cnf::constant(v as u64, EW)
}

fn unpack(c: &mut Cnf, x: &[Lit]) -> Unpacked {
    let (frac, exp) = (&x[..52], &x[52..63]);
    let exp_any = or_all(c, exp);
    let exp_all = exp.iter().fold(TRUE, |acc, l| c.and(acc, *l));
    let frac_any = or_all(c, frac);
    let mut m = frac.to_vec();
    m.push(exp_any);
    // A subnormal has the exponent of the smallest normal (1 - 1075).
    let mut ef = exp.to_vec();
    ef[0] = c.or(ef[0], not(exp_any));
    ef.resize(EW, FALSE);
    let e = c.sub(&ef, &konst(1075)).0;
    Unpacked {
        sign: x[63],
        nan: c.and(exp_all, frac_any),
        inf: c.and(exp_all, not(frac_any)),
        zero: c.and(not(exp_any), not(frac_any)),
        m,
        e,
    }
}

/// `x >> amt` (unsigned `amt`), OR-ing every shifted-out bit into bit 0.
fn shr_jam(c: &mut Cnf, x: &[Lit], amt: &[Lit]) -> Vec<Lit> {
    let n = x.len();
    let mut cur = x.to_vec();
    let mut big = FALSE;
    for (k, a) in amt.iter().enumerate() {
        let s = 1usize.checked_shl(k as u32).unwrap_or(usize::MAX);
        if s >= n {
            big = c.or(big, *a);
            continue;
        }
        let lost = or_all(c, &cur[..s]);
        let mut sh: Vec<Lit> = (0..n)
            .map(|i| if i + s < n { cur[i + s] } else { FALSE })
            .collect();
        sh[0] = c.or(sh[0], lost);
        cur = c.mux(*a, &sh, &cur);
    }
    let all = or_all(c, x);
    let mut gone = vec![FALSE; n];
    gone[0] = all;
    c.mux(big, &gone, &cur)
}

/// Shifts `x` left until its top bit is set; returns it and the shift
/// (unspecified when `x` is zero).
fn normalize(c: &mut Cnf, x: &[Lit]) -> (Vec<Lit>, Vec<Lit>) {
    let n = x.len();
    let mut cur = x.to_vec();
    let mut count = vec![FALSE; EW];
    let mut k = (usize::BITS - (n - 1).leading_zeros()) as usize;
    while k > 0 {
        k -= 1;
        let s = 1usize << k;
        if s >= n {
            continue;
        }
        let top_zero = not(or_all(c, &cur[n - s..]));
        let sh: Vec<Lit> = (0..n)
            .map(|i| if i >= s { cur[i - s] } else { FALSE })
            .collect();
        cur = c.mux(top_zero, &sh, &cur);
        count[k] = top_zero;
    }
    (cur, count)
}

/// Rounds `m * 2^e` (`m` of at least 55 bits, `e` signed) to binary64,
/// ties to even. Returns the bits and whether the result is inexact.
fn round_pack(c: &mut Cnf, sign: Lit, e: &[Lit], m: &[Lit]) -> (Vec<Lit>, Lit) {
    let k = m.len();
    let (mn, lz) = normalize(c, m);
    // Biased exponent of the leading bit: e - lz + (k - 1) + 1023.
    let b = c.sub(e, &lz).0;
    let b = c.add(&b, &konst(k as i64 - 1 + 1023), FALSE).0;
    let normal = not(c.slt(&b, &konst(1)));
    let sub_amt = c.sub(&konst(1), &b).0;
    let amt = c.mux(normal, &konst(0), &sub_amt);
    let mj = shr_jam(c, &mn, &amt);
    let kept = mj[k - 53..].to_vec();
    let guard = mj[k - 54];
    let sticky = or_all(c, &mj[..k - 54]);
    let lsb_or_sticky = c.or(sticky, kept[0]);
    let up = c.and(guard, lsb_or_sticky);
    let mut sum = kept.clone();
    sum.push(FALSE);
    let sum = c.add(&sum, &Cnf::constant(0, 54), up).0;
    // packed = (base << 52) + sum, base = b - 1 (normal) or 0 (subnormal).
    let bm1 = c.sub(&b, &konst(1)).0;
    let base = c.mux(normal, &bm1, &konst(0));
    let mut hi = vec![FALSE; 52];
    hi.extend(base);
    let mut lo = sum;
    lo.resize(52 + EW, FALSE);
    let packed = c.add(&hi, &lo, FALSE).0;
    let top = packed[52..].to_vec();
    let overflow = c.ult(&konst(2046), &top);
    let inf = {
        let mut v = Cnf::constant(0x7ff0_0000_0000_0000, 63);
        v.push(sign);
        v
    };
    let mut fin = packed[..63].to_vec();
    fin.push(sign);
    let out = c.mux(overflow, &inf, &fin);
    let gs = c.or(guard, sticky);
    let inexact = c.or(gs, overflow);
    let zero = not(or_all(c, m));
    let mut z = vec![FALSE; 63];
    z.push(sign);
    (c.mux(zero, &z, &out), c.and(inexact, not(zero)))
}

/// Applies the special cases: NaN, then an infinity of sign `inf_sign`, then a
/// zero of sign `sign`, else `fin`.
#[allow(clippy::too_many_arguments)]
fn special(
    c: &mut Cnf,
    nan: Lit,
    inf: Lit,
    inf_sign: Lit,
    zero: Lit,
    sign: Lit,
    fin: (Vec<Lit>, Lit),
) -> (Vec<Lit>, Lit) {
    let mut iv = Cnf::constant(0x7ff0_0000_0000_0000, 63);
    iv.push(inf_sign);
    let mut zv = vec![FALSE; 63];
    zv.push(sign);
    let r = c.mux(zero, &zv, &fin.0);
    let r = c.mux(inf, &iv, &r);
    let r = c.mux(nan, &Cnf::constant(CANONICAL_NAN, 64), &r);
    let exact = c.or(nan, inf);
    let exact = c.or(exact, zero);
    (r, c.and(fin.1, not(exact)))
}

/// `a + b` (or `a - b`), as the VM.
pub(crate) fn add(c: &mut Cnf, a: &[Lit], b: &[Lit], subtract: bool) -> (Vec<Lit>, Lit) {
    let x = unpack(c, a);
    let mut y = unpack(c, b);
    if subtract {
        y.sign = not(y.sign);
    }
    let swap = c.slt(&x.e, &y.e);
    let (eb, es) = (c.mux(swap, &y.e, &x.e), c.mux(swap, &x.e, &y.e));
    let (mb, ms) = (c.mux(swap, &y.m, &x.m), c.mux(swap, &x.m, &y.m));
    let (sb, ss) = (c.ite(swap, y.sign, x.sign), c.ite(swap, x.sign, y.sign));
    let widen = |m: &[Lit]| {
        let mut v = vec![FALSE; 3];
        v.extend_from_slice(m);
        v.push(FALSE);
        v
    };
    let (mb, ms) = (widen(&mb), widen(&ms));
    let d = c.sub(&eb, &es).0;
    let ms = shr_jam(c, &ms, &d);
    let same = not(c.xor(sb, ss));
    let sum = c.add(&mb, &ms, FALSE).0;
    let (diff, no_borrow) = c.sub(&mb, &ms);
    let ndiff = c.neg(&diff);
    let mag_diff = c.mux(no_borrow, &diff, &ndiff);
    let mag = c.mux(same, &sum, &mag_diff);
    // A difference takes the larger magnitude's sign.
    let dsign = c.ite(no_borrow, sb, ss);
    let sign = c.ite(same, sb, dsign);
    let e = c.sub(&eb, &konst(3)).0;
    let mag_zero = not(or_all(c, &mag));
    // An exact zero sum is +0 unless both addends are -0 (ties to even).
    let zsign = c.and(x.sign, y.sign);
    let sign = c.ite(mag_zero, zsign, sign);
    let fin = round_pack(c, sign, &e, &mag);
    let opp_inf = {
        let both = c.and(x.inf, y.inf);
        let differ = c.xor(x.sign, y.sign);
        c.and(both, differ)
    };
    let nan = c.or(x.nan, y.nan);
    let nan = c.or(nan, opp_inf);
    let inf = c.or(x.inf, y.inf);
    let inf_sign = c.ite(x.inf, x.sign, y.sign);
    special(c, nan, inf, inf_sign, FALSE, FALSE, fin)
}

/// `a * b`, as the VM.
pub(crate) fn mul(c: &mut Cnf, a: &[Lit], b: &[Lit]) -> (Vec<Lit>, Lit) {
    let (x, y) = (unpack(c, a), unpack(c, b));
    let sign = c.xor(x.sign, y.sign);
    let m = c.mul(&x.m, &y.m, 106);
    let e = c.add(&x.e, &y.e, FALSE).0;
    let fin = round_pack(c, sign, &e, &m);
    let zi = c.and(x.zero, y.inf);
    let iz = c.and(x.inf, y.zero);
    let nan = c.or(x.nan, y.nan);
    let nan = c.or(nan, zi);
    let nan = c.or(nan, iz);
    let inf = c.or(x.inf, y.inf);
    special(c, nan, inf, sign, FALSE, sign, fin)
}

/// `a / b`, as the VM.
pub(crate) fn div(c: &mut Cnf, a: &[Lit], b: &[Lit]) -> (Vec<Lit>, Lit) {
    let (x, y) = (unpack(c, a), unpack(c, b));
    let sign = c.xor(x.sign, y.sign);
    let (na, la) = normalize(c, &x.m);
    let (nb, lb) = normalize(c, &y.m);
    // Restoring division: q = floor(na * 2^55 / nb), na, nb in [2^52, 2^53).
    let mut r = na.clone();
    r.resize(55, FALSE);
    let mut d = nb.clone();
    d.resize(55, FALSE);
    let mut q = vec![FALSE; 56];
    for i in (0..56).rev() {
        let (diff, ge) = c.sub(&r, &d);
        r = c.mux(ge, &diff, &r);
        q[i] = ge;
        if i > 0 {
            r.insert(0, FALSE);
            r.truncate(55);
        }
    }
    let rem = or_all(c, &r);
    q[0] = c.or(q[0], rem);
    let ea = c.sub(&x.e, &la).0;
    let eb = c.sub(&y.e, &lb).0;
    let e = c.sub(&ea, &eb).0;
    let e = c.sub(&e, &konst(55)).0;
    let fin = round_pack(c, sign, &e, &q);
    let zz = c.and(x.zero, y.zero);
    let ii = c.and(x.inf, y.inf);
    let nan = c.or(x.nan, y.nan);
    let nan = c.or(nan, zz);
    let nan = c.or(nan, ii);
    let div0 = c.and(y.zero, not(x.zero));
    let inf = c.or(x.inf, div0);
    let zero = c.or(x.zero, y.inf);
    special(c, nan, inf, sign, zero, sign, fin)
}

/// `sqrt(a)`, as the VM (Rust `f64::sqrt`, which IEEE 754 and Rust specify
/// as correctly rounded: host-independent, unlike `sin`/`cos`/`tan`/`pow`).
/// `sqrt(-0) = -0`, a negative non-zero (or `-inf`) gives NaN,
/// `sqrt(+inf) = +inf`. Digit-by-digit integer square root of the
/// significand scaled to 114 bits (57 result bits), remainder as sticky.
pub(crate) fn sqrt(c: &mut Cnf, a: &[Lit]) -> (Vec<Lit>, Lit) {
    let x = unpack(c, a);
    let (nm, lz) = normalize(c, &x.m);
    let e = c.sub(&x.e, &lz).0;
    // Make the exponent even: an odd one moves a factor 2 into the significand.
    let odd = e[0];
    let mut shifted = vec![FALSE];
    shifted.extend_from_slice(&nm);
    let mut kept = nm.clone();
    kept.push(FALSE);
    let m = c.mux(odd, &shifted, &kept);
    let mut one = vec![odd];
    one.resize(EW, FALSE);
    let e = c.sub(&e, &one).0;
    // value = m * 2^e = (m * 2^60) * 2^(e - 60); sqrt = isqrt(m * 2^60) * 2^(e/2 - 30).
    let mut rad = vec![FALSE; 60];
    rad.extend_from_slice(&m);
    const W: usize = 62;
    let mut rem = vec![FALSE; W];
    let mut q: Vec<Lit> = Vec::new();
    for i in (0..rad.len() / 2).rev() {
        let mut r = vec![rad[2 * i], rad[2 * i + 1]];
        r.extend_from_slice(&rem[..W - 2]);
        let mut t = vec![TRUE, FALSE];
        t.extend_from_slice(&q);
        t.resize(W, FALSE);
        let (diff, ge) = c.sub(&r, &t);
        rem = c.mux(ge, &diff, &r);
        q.insert(0, ge);
    }
    let sticky = or_all(c, &rem);
    q[0] = c.or(q[0], sticky);
    let mut half = e[1..].to_vec();
    half.push(e[EW - 1]);
    let er = c.sub(&half, &konst(30)).0;
    let fin = round_pack(c, FALSE, &er, &q);
    let negative = c.and(x.sign, not(x.zero));
    let nan = c.or(x.nan, negative);
    special(c, nan, x.inf, FALSE, x.zero, x.sign, fin)
}

/// IEEE `==`: false on NaN, and `-0 == +0`.
pub(crate) fn eq(c: &mut Cnf, a: &[Lit], b: &[Lit]) -> Lit {
    let (x, y) = (unpack(c, a), unpack(c, b));
    let same = c.eq(a, b);
    let zz = c.and(x.zero, y.zero);
    let e = c.or(same, zz);
    let ordered = c.or(x.nan, y.nan);
    c.and(e, not(ordered))
}

/// IEEE `<` (`le`: `<=`): false whenever an operand is NaN.
pub(crate) fn lt(c: &mut Cnf, a: &[Lit], b: &[Lit], le: bool) -> Lit {
    let (x, y) = (unpack(c, a), unpack(c, b));
    let (ma, mb) = (&a[..63], &b[..63]);
    let pos = c.ult(ma, mb);
    let neg = c.ult(mb, ma);
    let both_neg = c.and(x.sign, y.sign);
    let same_sign = not(c.xor(x.sign, y.sign));
    let mag = c.ite(both_neg, neg, pos);
    let strict = c.ite(same_sign, mag, x.sign);
    let zz = c.and(x.zero, y.zero);
    let strict = c.and(strict, not(zz));
    let r = if le {
        let e = eq(c, a, b);
        c.or(strict, e)
    } else {
        strict
    };
    let unordered = c.or(x.nan, y.nan);
    c.and(r, not(unordered))
}

/// Whether `a` or `b` is a NaN (an unordered comparison).
pub(crate) fn unordered(c: &mut Cnf, a: &[Lit], b: &[Lit]) -> Lit {
    let (x, y) = (unpack(c, a), unpack(c, b));
    c.or(x.nan, y.nan)
}

/// Whether `r` is a NaN, and whether it is an infinity.
pub(crate) fn exceptional(c: &mut Cnf, r: &[Lit]) -> (Lit, Lit) {
    let u = unpack(c, r);
    (u.nan, u.inf)
}

/// `abs`: clears the sign bit (a NaN stays a NaN; its sign is unobservable).
pub(crate) fn abs(a: &[Lit]) -> Vec<Lit> {
    let mut v = a.to_vec();
    v[63] = FALSE;
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(c: &mut Cnf, v: f64) -> Vec<Lit> {
        let _ = c;
        Cnf::constant(v.to_bits(), 64)
    }

    fn value(v: &[Lit]) -> u64 {
        v.iter().enumerate().fold(0, |acc, (i, l)| {
            assert!(*l == TRUE || *l == FALSE, "not folded");
            acc | (u64::from(*l == TRUE) << i)
        })
    }

    fn same(got: u64, want: f64) -> bool {
        let g = f64::from_bits(got);
        if want.is_nan() {
            g.is_nan()
        } else {
            got == want.to_bits()
        }
    }

    /// The encoding, on constant inputs (folded to constants by the builder),
    /// agrees bit-for-bit with Rust `f64` (the VM's arithmetic) on an edge grid
    /// and on deterministic pseudo-random operands, including the inexact flag.
    #[test]
    fn binary64_encoding_agrees_with_native_f64() {
        let mut grid = vec![
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            1.5,
            2.0,
            3.0,
            0.1,
            -0.1,
            1.0 / 3.0,
            f64::MAX,
            -f64::MAX,
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE,
            f64::MIN_POSITIVE / 2.0,
            5e-324,
            -5e-324,
            f64::EPSILON,
            1.0 + f64::EPSILON,
            1e308,
            1e-308,
            4503599627370496.0,
            9007199254740993.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..600 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            grid.push(f64::from_bits(s));
        }
        let mut checked = 0;
        for (i, a) in grid.iter().enumerate() {
            for b in grid.iter().skip(if i < 27 { 0 } else { i }).take(40) {
                let mut c = Cnf::new();
                let (x, y) = (bits(&mut c, *a), bits(&mut c, *b));
                for (name, want, (r, inexact)) in [
                    ("+", a + b, add(&mut c, &x, &y, false)),
                    ("-", a - b, add(&mut c, &x, &y, true)),
                    ("*", a * b, mul(&mut c, &x, &y)),
                    ("/", a / b, div(&mut c, &x, &y)),
                ] {
                    let got = value(&r);
                    assert!(
                        same(got, want),
                        "{a:e} {name} {b:e}: {:e} != {want:e}",
                        f64::from_bits(got)
                    );
                    // Inexact iff the exact result is not representable, checked
                    // by error-free transformations (TwoSum; fma residuals).
                    let normal = want.is_normal() && want.abs() > 1e-290 && want.abs() < 1e290;
                    let err = match name {
                        "+" | "-" if want.is_finite() && a.is_finite() && b.is_finite() => {
                            let b2 = if name == "-" { -b } else { *b };
                            let bb = want - a;
                            Some((a - (want - bb)) + (b2 - bb))
                        }
                        "*" if normal => Some(a.mul_add(*b, -want)),
                        // (the residual of `/` underflows unless `a` is well inside the range)
                        "/" if normal && b.is_normal() && a.abs() > 1e-290 => {
                            Some(want.mul_add(*b, -a))
                        }
                        _ => None,
                    };
                    if let Some(err) = err {
                        assert_eq!(
                            value(&[inexact]) == 1,
                            err != 0.0,
                            "{a:e} {name} {b:e} inexact"
                        );
                    }
                }
                assert_eq!(value(&[eq(&mut c, &x, &y)]) == 1, a == b, "{a:e} == {b:e}");
                assert_eq!(
                    value(&[lt(&mut c, &x, &y, false)]) == 1,
                    a < b,
                    "{a:e} < {b:e}"
                );
                assert_eq!(
                    value(&[lt(&mut c, &x, &y, true)]) == 1,
                    a <= b,
                    "{a:e} <= {b:e}"
                );
                assert!(same(value(&abs(&x)), a.abs()));
                checked += 1;
            }
        }
        assert!(checked > 10_000, "{checked}");
    }

    /// `sqrt` agrees bit-for-bit with Rust `f64::sqrt` (the VM builtin) on
    /// the edge grid, every exponent parity, subnormals, perfect squares and
    /// pseudo-random operands; inexact iff `r*r != a` exactly (fma residual).
    #[test]
    fn sqrt_is_correctly_rounded_like_the_vm() {
        let mut grid = vec![
            0.0,
            -0.0,
            1.0,
            -1.0,
            2.0,
            3.0,
            4.0,
            0.25,
            0.5,
            9.0,
            1e-300,
            1e300,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::MIN_POSITIVE / 2.0,
            5e-324,
            1e-320,
            f64::EPSILON,
            1.0 + f64::EPSILON,
            1.0 - f64::EPSILON / 2.0,
            4503599627370497.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            -5e-324,
        ];
        for k in -60..60 {
            grid.push(2f64.powi(k));
            grid.push(2f64.powi(k) * 3.0);
        }
        for n in 1..200u64 {
            grid.push((n * n) as f64);
            grid.push((n * n + 1) as f64);
        }
        let mut s = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..3000 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            grid.push(f64::from_bits(s));
            grid.push(f64::from_bits(s >> 12)); // subnormal / small
        }
        let mut inexact_checked = 0;
        for a in &grid {
            let mut c = Cnf::new();
            let x = bits(&mut c, *a);
            let (r, inexact) = sqrt(&mut c, &x);
            let want = a.sqrt();
            let got = value(&r);
            assert!(
                same(got, want),
                "sqrt({a:e}) = {:e}, want {want:e}",
                f64::from_bits(got)
            );
            // (the fma residual underflows to 0 for tiny operands: well-scaled only)
            if want.is_finite() && *a > 1e-280 && *a < 1e280 {
                let residual = want.mul_add(want, -a);
                assert_eq!(
                    value(&[inexact]) == 1,
                    residual != 0.0,
                    "sqrt({a:e}) inexact"
                );
                inexact_checked += 1;
            }
        }
        assert!(
            grid.len() > 6000 && inexact_checked > 2000,
            "{} {inexact_checked}",
            grid.len()
        );
    }
}
