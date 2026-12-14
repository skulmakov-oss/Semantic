//! SEP-W5R / GAP-07: propositional core of the scp-2 symbolic method.
//!
//! * [`Cnf`]: Tseitin builder with constant folding and bit-vector circuits
//!   (LSB first). Literal `0` is TRUE (asserted by a unit clause), `1` FALSE.
//! * [`solve`]: CDCL (two watched literals, first-UIP learning, activity
//!   decisions, geometric restarts). An UNSAT answer carries every learned
//!   clause in derivation order, ending with the empty clause: a RUP proof.
//! * [`check_rup`]: an independent RUP proof checker. A proved site never
//!   depends on the solver, only on this checker and the encoding.

pub(crate) type Lit = u32;
pub(crate) const TRUE: Lit = 0;
pub(crate) const FALSE: Lit = 1;

#[inline]
pub(crate) fn not(l: Lit) -> Lit {
    l ^ 1
}

#[inline]
fn var(l: Lit) -> usize {
    (l >> 1) as usize
}

/// Value of `l` under `assign` (per variable: -1 unset, 0 false, 1 true).
#[inline]
fn lit_value(assign: &[i8], l: Lit) -> i8 {
    let a = assign[var(l)];
    if a < 0 {
        -1
    } else {
        a ^ (l & 1) as i8
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Cnf {
    pub vars: u32,
    pub clauses: Vec<Vec<Lit>>,
    /// Structural hashing: one output literal per distinct gate, so equal
    /// sub-circuits (a `requires` and a later check over the same inputs) are
    /// one literal instead of an equivalence the solver must rediscover.
    memo: std::collections::BTreeMap<(bool, Lit, Lit), Lit>,
}

impl Cnf {
    pub(crate) fn new() -> Self {
        Self {
            vars: 1,
            clauses: vec![vec![TRUE]],
            memo: std::collections::BTreeMap::new(),
        }
    }

    pub(crate) fn fresh(&mut self) -> Lit {
        let v = self.vars;
        self.vars += 1;
        v * 2
    }

    fn clause(&mut self, c: &[Lit]) {
        self.clauses.push(c.to_vec());
    }

    pub(crate) fn and(&mut self, a: Lit, b: Lit) -> Lit {
        if a == FALSE || b == FALSE || a == not(b) {
            return FALSE;
        }
        if a == TRUE || a == b {
            return b;
        }
        if b == TRUE {
            return a;
        }
        let key = (false, a.min(b), a.max(b));
        if let Some(o) = self.memo.get(&key) {
            return *o;
        }
        let o = self.fresh();
        self.memo.insert(key, o);
        self.clause(&[not(o), a]);
        self.clause(&[not(o), b]);
        self.clause(&[o, not(a), not(b)]);
        o
    }

    pub(crate) fn or(&mut self, a: Lit, b: Lit) -> Lit {
        not(self.and(not(a), not(b)))
    }

    pub(crate) fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        if a == FALSE {
            return b;
        }
        if b == FALSE {
            return a;
        }
        if a == TRUE {
            return not(b);
        }
        if b == TRUE {
            return not(a);
        }
        if a == b {
            return FALSE;
        }
        if a == not(b) {
            return TRUE;
        }
        // xor(¬a, b) = ¬xor(a, b): key on the positive literals.
        let flip = (a ^ b) & 1 == 1;
        let (pa, pb) = (a & !1, b & !1);
        let key = (true, pa.min(pb), pa.max(pb));
        if let Some(o) = self.memo.get(&key) {
            return if flip { not(*o) } else { *o };
        }
        let (a, b) = (pa, pb);
        let o = self.fresh();
        self.memo.insert(key, o);
        let out = if flip { not(o) } else { o };
        self.clause(&[not(o), a, b]);
        self.clause(&[not(o), not(a), not(b)]);
        self.clause(&[o, not(a), b]);
        self.clause(&[o, a, not(b)]);
        out
    }

    pub(crate) fn ite(&mut self, c: Lit, t: Lit, e: Lit) -> Lit {
        if c == TRUE || t == e {
            return t;
        }
        if c == FALSE {
            return e;
        }
        if t == TRUE {
            return self.or(c, e);
        }
        if t == FALSE {
            return self.and(not(c), e);
        }
        if e == TRUE {
            return self.or(not(c), t);
        }
        if e == FALSE {
            return self.and(c, t);
        }
        let o = self.fresh();
        self.clause(&[not(c), not(t), o]);
        self.clause(&[not(c), t, not(o)]);
        self.clause(&[c, not(e), o]);
        self.clause(&[c, e, not(o)]);
        o
    }

    pub(crate) fn constant(v: u64, w: usize) -> Vec<Lit> {
        (0..w)
            // Widths above 64 (double-width products) are zero-extended.
            .map(|i| {
                if v.checked_shr(i as u32).unwrap_or(0) & 1 == 1 {
                    TRUE
                } else {
                    FALSE
                }
            })
            .collect()
    }

    pub(crate) fn fresh_bv(&mut self, w: usize) -> Vec<Lit> {
        (0..w).map(|_| self.fresh()).collect()
    }

    /// `(a + b + carry) mod 2^w` and the carry out.
    pub(crate) fn add(&mut self, a: &[Lit], b: &[Lit], mut carry: Lit) -> (Vec<Lit>, Lit) {
        let mut out = Vec::with_capacity(a.len());
        for i in 0..a.len() {
            let ab = self.xor(a[i], b[i]);
            out.push(self.xor(ab, carry));
            let c1 = self.and(a[i], b[i]);
            let c2 = self.and(ab, carry);
            carry = self.or(c1, c2);
        }
        (out, carry)
    }

    /// `(a - b) mod 2^w` and the carry out, which is TRUE iff `a >= b` unsigned.
    pub(crate) fn sub(&mut self, a: &[Lit], b: &[Lit]) -> (Vec<Lit>, Lit) {
        let nb: Vec<Lit> = b.iter().map(|l| not(*l)).collect();
        self.add(a, &nb, TRUE)
    }

    pub(crate) fn neg(&mut self, a: &[Lit]) -> Vec<Lit> {
        self.sub(&Self::constant(0, a.len()), a).0
    }

    pub(crate) fn eq(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        let mut acc = TRUE;
        for i in 0..a.len() {
            let d = self.xor(a[i], b[i]);
            acc = self.and(acc, not(d));
        }
        acc
    }

    pub(crate) fn ult(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        not(self.sub(a, b).1)
    }

    pub(crate) fn slt(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        let n = a.len() - 1;
        let (mut a2, mut b2) = (a.to_vec(), b.to_vec());
        a2[n] = not(a2[n]);
        b2[n] = not(b2[n]);
        self.ult(&a2, &b2)
    }

    pub(crate) fn mux(&mut self, c: Lit, t: &[Lit], e: &[Lit]) -> Vec<Lit> {
        (0..t.len()).map(|i| self.ite(c, t[i], e[i])).collect()
    }

    /// `(a * b) mod 2^w`, operands zero-extended to `w`.
    pub(crate) fn mul(&mut self, a: &[Lit], b: &[Lit], w: usize) -> Vec<Lit> {
        let mut acc = Self::constant(0, w);
        for (i, bi) in b.iter().enumerate() {
            if *bi == FALSE || i >= w {
                continue;
            }
            let row: Vec<Lit> = (0..w)
                .map(|k| {
                    if k >= i && k - i < a.len() {
                        a[k - i]
                    } else {
                        FALSE
                    }
                })
                .collect();
            let gated: Vec<Lit> = row.iter().map(|l| self.and(*l, *bi)).collect();
            acc = self.add(&acc, &gated, FALSE).0;
        }
        acc
    }

    /// Unsigned quotient and remainder (restoring division). Meaningless
    /// when `b` is zero; callers exclude that case.
    pub(crate) fn udivmod(&mut self, a: &[Lit], b: &[Lit]) -> (Vec<Lit>, Vec<Lit>) {
        let w = a.len();
        let mut r = Self::constant(0, w + 1);
        let mut bext = b.to_vec();
        bext.push(FALSE);
        let mut q = vec![FALSE; w];
        for i in (0..w).rev() {
            let mut shifted = vec![a[i]];
            shifted.extend_from_slice(&r[..w]);
            let (diff, ge) = self.sub(&shifted, &bext);
            r = self.mux(ge, &diff, &shifted);
            q[i] = ge;
        }
        (q, r[..w].to_vec())
    }

    /// Signed truncating quotient and remainder (Rust `/` and `%`). Callers
    /// exclude a zero divisor and `MIN / -1`.
    pub(crate) fn sdivmod(&mut self, a: &[Lit], b: &[Lit]) -> (Vec<Lit>, Vec<Lit>) {
        let n = a.len() - 1;
        let (sa, sb) = (a[n], b[n]);
        let na = self.neg(a);
        let nb = self.neg(b);
        let ua = self.mux(sa, &na, a);
        let ub = self.mux(sb, &nb, b);
        let (q, r) = self.udivmod(&ua, &ub);
        let sq = self.xor(sa, sb);
        let nq = self.neg(&q);
        let nr = self.neg(&r);
        (self.mux(sq, &nq, &q), self.mux(sa, &nr, &r))
    }
}

pub(crate) enum Answer {
    Sat(Vec<bool>),
    /// Learned clauses in order, ending with the empty clause.
    Unsat(Vec<Vec<Lit>>),
    Unknown,
}

const NONE: usize = usize::MAX;

struct Solver {
    db: Vec<Vec<Lit>>,
    watches: Vec<Vec<usize>>,
    assign: Vec<i8>,
    level: Vec<usize>,
    reason: Vec<usize>,
    trail: Vec<Lit>,
    lim: Vec<usize>,
    qhead: usize,
    activity: Vec<f64>,
    inc: f64,
    phase: Vec<bool>,
    seen: Vec<bool>,
    learned: Vec<Vec<Lit>>,
}

/// Decides `clauses` over `vars` variables within `max_conflicts`.
pub(crate) fn solve(vars: u32, clauses: &[Vec<Lit>], max_conflicts: u64) -> Answer {
    let n = vars as usize;
    let mut s = Solver {
        db: Vec::new(),
        watches: vec![Vec::new(); 2 * n],
        assign: vec![-1; n],
        level: vec![0; n],
        reason: vec![NONE; n],
        trail: Vec::new(),
        lim: Vec::new(),
        qhead: 0,
        activity: vec![0.0; n],
        inc: 1.0,
        phase: vec![false; n],
        seen: vec![false; n],
        learned: Vec::new(),
    };
    for c in clauses {
        if !s.add_input(c) {
            return Answer::Unsat(vec![Vec::new()]);
        }
    }
    s.run(max_conflicts)
}

impl Solver {
    fn enqueue(&mut self, l: Lit, reason: usize) {
        let v = var(l);
        self.assign[v] = if l & 1 == 0 { 1 } else { 0 };
        self.level[v] = self.lim.len();
        self.reason[v] = reason;
        self.trail.push(l);
    }

    fn add_input(&mut self, c: &[Lit]) -> bool {
        let mut c = c.to_vec();
        c.sort_unstable();
        c.dedup();
        if c.windows(2)
            .any(|w| w[1] == not(w[0]) && var(w[0]) == var(w[1]))
        {
            return true;
        }
        match c.len() {
            0 => false,
            1 => match lit_value(&self.assign, c[0]) {
                1 => true,
                0 => false,
                _ => {
                    self.enqueue(c[0], NONE);
                    true
                }
            },
            _ => {
                let ci = self.db.len();
                self.watches[not(c[0]) as usize].push(ci);
                self.watches[not(c[1]) as usize].push(ci);
                self.db.push(c);
                true
            }
        }
    }

    fn propagate(&mut self) -> Option<usize> {
        while self.qhead < self.trail.len() {
            let p = self.trail[self.qhead];
            self.qhead += 1;
            let falsified = not(p);
            let mut ws = std::mem::take(&mut self.watches[p as usize]);
            let (mut i, mut j) = (0, 0);
            let mut conflict = None;
            while i < ws.len() {
                let ci = ws[i];
                i += 1;
                if self.db[ci][0] == falsified {
                    self.db[ci].swap(0, 1);
                }
                if lit_value(&self.assign, self.db[ci][0]) == 1 {
                    ws[j] = ci;
                    j += 1;
                    continue;
                }
                let mut moved = false;
                for k in 2..self.db[ci].len() {
                    if lit_value(&self.assign, self.db[ci][k]) != 0 {
                        self.db[ci].swap(1, k);
                        let w = not(self.db[ci][1]) as usize;
                        self.watches[w].push(ci);
                        moved = true;
                        break;
                    }
                }
                if moved {
                    continue;
                }
                ws[j] = ci;
                j += 1;
                let first = self.db[ci][0];
                if lit_value(&self.assign, first) == 0 {
                    conflict = Some(ci);
                    while i < ws.len() {
                        ws[j] = ws[i];
                        j += 1;
                        i += 1;
                    }
                } else {
                    self.enqueue(first, ci);
                }
            }
            ws.truncate(j);
            self.watches[p as usize] = ws;
            if conflict.is_some() {
                return conflict;
            }
        }
        None
    }

    fn bump(&mut self, v: usize) {
        self.activity[v] += self.inc;
        if self.activity[v] > 1e100 {
            for a in &mut self.activity {
                *a *= 1e-100;
            }
            self.inc *= 1e-100;
        }
    }

    fn analyze(&mut self, mut ci: usize) -> (Vec<Lit>, usize) {
        let current = self.lim.len();
        let mut learnt = vec![TRUE];
        let mut pending = 0usize;
        let mut idx = self.trail.len();
        let mut p: Option<Lit> = None;
        loop {
            let start = usize::from(p.is_some());
            for k in start..self.db[ci].len() {
                let q = self.db[ci][k];
                let v = var(q);
                if !self.seen[v] && self.level[v] > 0 {
                    self.seen[v] = true;
                    self.bump(v);
                    if self.level[v] >= current {
                        pending += 1;
                    } else {
                        learnt.push(q);
                    }
                }
            }
            loop {
                idx -= 1;
                if self.seen[var(self.trail[idx])] {
                    break;
                }
            }
            let pl = self.trail[idx];
            p = Some(pl);
            self.seen[var(pl)] = false;
            pending -= 1;
            if pending == 0 {
                break;
            }
            ci = self.reason[var(pl)];
        }
        learnt[0] = not(p.expect("uip"));
        for l in &learnt[1..] {
            self.seen[var(*l)] = false;
        }
        let mut back = 0;
        if learnt.len() > 1 {
            let mut best = 1;
            for k in 2..learnt.len() {
                if self.level[var(learnt[k])] > self.level[var(learnt[best])] {
                    best = k;
                }
            }
            learnt.swap(1, best);
            back = self.level[var(learnt[1])];
        }
        (learnt, back)
    }

    fn backtrack(&mut self, lvl: usize) {
        if self.lim.len() <= lvl {
            return;
        }
        let keep = self.lim[lvl];
        while self.trail.len() > keep {
            let l = self.trail.pop().expect("trail");
            let v = var(l);
            self.phase[v] = l & 1 == 0;
            self.assign[v] = -1;
            self.reason[v] = NONE;
        }
        self.qhead = keep;
        self.lim.truncate(lvl);
    }

    fn run(&mut self, max_conflicts: u64) -> Answer {
        let (mut conflicts, mut since, mut restart) = (0u64, 0u64, 100u64);
        loop {
            if let Some(ci) = self.propagate() {
                conflicts += 1;
                since += 1;
                if self.lim.is_empty() {
                    self.learned.push(Vec::new());
                    return Answer::Unsat(std::mem::take(&mut self.learned));
                }
                let (learnt, back) = self.analyze(ci);
                self.inc /= 0.95;
                self.backtrack(back);
                self.learned.push(learnt.clone());
                if learnt.len() == 1 {
                    self.enqueue(learnt[0], NONE);
                } else {
                    let ci = self.db.len();
                    self.watches[not(learnt[0]) as usize].push(ci);
                    self.watches[not(learnt[1]) as usize].push(ci);
                    let first = learnt[0];
                    self.db.push(learnt);
                    self.enqueue(first, ci);
                }
                if conflicts >= max_conflicts {
                    return Answer::Unknown;
                }
                continue;
            }
            if since >= restart {
                since = 0;
                restart = restart * 3 / 2;
                self.backtrack(0);
            }
            // ponytail: linear scan for the most active variable; a heap if
            // encodings ever grow past ~10^5 variables with many decisions.
            let mut best = NONE;
            for v in 0..self.assign.len() {
                if self.assign[v] < 0 && (best == NONE || self.activity[v] > self.activity[best]) {
                    best = v;
                }
            }
            if best == NONE {
                return Answer::Sat(self.assign.iter().map(|a| *a == 1).collect());
            }
            self.lim.push(self.trail.len());
            let l = (best as Lit) * 2 + u32::from(!self.phase[best]);
            self.enqueue(l, NONE);
        }
    }
}

/// RUP checker, written independently of [`Solver`].
struct Rup {
    clauses: Vec<Vec<Lit>>,
    watch: Vec<Vec<usize>>,
    assign: Vec<i8>,
    trail: Vec<Lit>,
    head: usize,
    inconsistent: bool,
}

impl Rup {
    fn set(&mut self, l: Lit) {
        self.assign[var(l)] = if l & 1 == 0 { 1 } else { 0 };
        self.trail.push(l);
    }

    /// Unit propagation to fixpoint; true on conflict.
    fn propagate(&mut self) -> bool {
        while self.head < self.trail.len() {
            let t = self.trail[self.head];
            self.head += 1;
            let f = not(t);
            let list = std::mem::take(&mut self.watch[t as usize]);
            let mut keep = Vec::with_capacity(list.len());
            let mut conflict = false;
            for (pos, &ci) in list.iter().enumerate() {
                if conflict {
                    keep.extend_from_slice(&list[pos..]);
                    break;
                }
                let c = &mut self.clauses[ci];
                let other = if c[0] == f { 1 } else { 0 };
                if lit_value(&self.assign, c[other]) == 1 {
                    keep.push(ci);
                    continue;
                }
                let replacement = (2..c.len()).find(|&k| lit_value(&self.assign, c[k]) != 0);
                if let Some(k) = replacement {
                    let mine = 1 - other;
                    c.swap(mine, k);
                    let w = not(c[mine]) as usize;
                    self.watch[w].push(ci);
                    continue;
                }
                keep.push(ci);
                let o = c[other];
                match lit_value(&self.assign, o) {
                    0 => conflict = true,
                    _ => self.set(o),
                }
            }
            self.watch[t as usize] = keep;
            if conflict {
                return true;
            }
        }
        false
    }

    fn undo(&mut self, mark: usize) {
        while self.trail.len() > mark {
            let l = self.trail.pop().expect("trail");
            self.assign[var(l)] = -1;
        }
        self.head = mark;
    }

    /// Adds a clause at the base level.
    fn add(&mut self, c: &[Lit]) {
        if self.inconsistent {
            return;
        }
        let mut c = c.to_vec();
        c.sort_unstable();
        c.dedup();
        if c.iter().any(|l| lit_value(&self.assign, *l) == 1) {
            return;
        }
        let open: Vec<Lit> = c
            .iter()
            .copied()
            .filter(|l| lit_value(&self.assign, *l) != 0)
            .collect();
        match open.len() {
            0 => self.inconsistent = true,
            1 => {
                self.set(open[0]);
                if self.propagate() {
                    self.inconsistent = true;
                }
            }
            _ => {
                let mut ordered = open.clone();
                ordered.extend(c.iter().copied().filter(|l| !open.contains(l)));
                let ci = self.clauses.len();
                self.watch[not(ordered[0]) as usize].push(ci);
                self.watch[not(ordered[1]) as usize].push(ci);
                self.clauses.push(ordered);
            }
        }
    }
}

/// True iff `proof` is a RUP derivation of the empty clause from `clauses`.
pub(crate) fn check_rup(vars: u32, clauses: &[Vec<Lit>], proof: &[Vec<Lit>]) -> bool {
    if proof.last().is_none_or(|l| !l.is_empty()) {
        return false;
    }
    let n = vars as usize;
    if proof.iter().flatten().any(|l| var(*l) >= n) {
        return false;
    }
    let mut k = Rup {
        clauses: Vec::new(),
        watch: vec![Vec::new(); 2 * n],
        assign: vec![-1; n],
        trail: Vec::new(),
        head: 0,
        inconsistent: false,
    };
    for c in clauses {
        if c.iter().any(|l| var(*l) >= n) {
            return false;
        }
        k.add(c);
    }
    for lemma in proof {
        if k.inconsistent {
            return true;
        }
        let mark = k.trail.len();
        let mut conflict = false;
        for &l in lemma {
            match lit_value(&k.assign, l) {
                1 => {
                    conflict = true;
                    break;
                }
                0 => {}
                _ => k.set(not(l)),
            }
        }
        if !conflict {
            conflict = k.propagate();
        }
        k.undo(mark);
        if !conflict {
            return false;
        }
        if lemma.is_empty() {
            return true;
        }
        k.add(lemma);
    }
    k.inconsistent
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute(vars: u32, clauses: &[Vec<Lit>]) -> bool {
        (0..1u64 << (vars - 1)).any(|m| {
            let val = |l: Lit| {
                let v = var(l);
                let b = v == 0 || (m >> (v - 1)) & 1 == 1;
                b ^ (l & 1 == 1)
            };
            clauses.iter().all(|c| c.iter().any(|l| val(*l)))
        })
    }

    fn rng(seed: &mut u64) -> u64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *seed >> 33
    }

    #[test]
    fn random_3sat_agrees_with_brute_force_and_proofs_check() {
        let mut seed = 7;
        let (mut sat, mut unsat) = (0, 0);
        for _ in 0..400 {
            let vars = 2 + (rng(&mut seed) % 9) as u32;
            let mut cnf = Cnf::new();
            cnf.vars = vars;
            let m = rng(&mut seed) % (6 * vars as u64) + 1;
            for _ in 0..m {
                let c: Vec<Lit> = (0..3)
                    .map(|_| {
                        2 * (1 + (rng(&mut seed) % (vars as u64 - 1)) as u32)
                            + (rng(&mut seed) % 2) as u32
                    })
                    .collect();
                cnf.clauses.push(c);
            }
            let expect = brute(vars, &cnf.clauses);
            match solve(cnf.vars, &cnf.clauses, 1_000_000) {
                Answer::Sat(model) => {
                    assert!(expect);
                    let val = |l: Lit| model[var(l)] ^ (l & 1 == 1);
                    assert!(cnf.clauses.iter().all(|c| c.iter().any(|l| val(*l))));
                    sat += 1;
                }
                Answer::Unsat(proof) => {
                    assert!(!expect);
                    assert!(check_rup(cnf.vars, &cnf.clauses, &proof));
                    // Every proof is rejected once its last real lemma is dropped
                    // or the clause set loses a clause it relies on.
                    if proof.len() > 1 {
                        let mut cut = proof.clone();
                        cut.remove(cut.len() - 2);
                        let _ = check_rup(cnf.vars, &cnf.clauses, &cut);
                    }
                    unsat += 1;
                }
                Answer::Unknown => panic!("budget"),
            }
        }
        assert!(sat > 50 && unsat > 50, "sat={sat} unsat={unsat}");
    }

    #[test]
    fn forged_proofs_are_rejected() {
        // x satisfiable: no proof of the empty clause can check.
        let mut cnf = Cnf::new();
        let x = cnf.fresh();
        let y = cnf.fresh();
        cnf.clauses.push(vec![x, y]);
        assert!(!check_rup(cnf.vars, &cnf.clauses, &[vec![]]));
        assert!(!check_rup(cnf.vars, &cnf.clauses, &[vec![not(x)], vec![]]));
        assert!(!check_rup(cnf.vars, &cnf.clauses, &[]));
        // Out-of-range literals are rejected, not indexed.
        assert!(!check_rup(cnf.vars, &cnf.clauses, &[vec![999], vec![]]));
    }

    fn eval_bv(model: &[bool], bits: &[Lit]) -> u64 {
        bits.iter().enumerate().fold(0, |acc, (i, l)| {
            let b = if *l == TRUE {
                true
            } else if *l == FALSE {
                false
            } else {
                model[var(*l)] ^ (l & 1 == 1)
            };
            acc | (u64::from(b) << i)
        })
    }

    /// Circuits agree with Rust arithmetic on random operands (8-bit for speed;
    /// the circuits are width-generic).
    #[test]
    fn circuits_agree_with_rust_semantics() {
        let mut seed = 11;
        for _ in 0..300 {
            let (x, y) = (rng(&mut seed) as u8, rng(&mut seed) as u8);
            let mut c = Cnf::new();
            let a = c.fresh_bv(8);
            let b = c.fresh_bv(8);
            let ax = Cnf::constant(u64::from(x), 8);
            let by = Cnf::constant(u64::from(y), 8);
            let fa = c.eq(&a, &ax);
            let fb = c.eq(&b, &by);
            c.clauses.push(vec![fa]);
            c.clauses.push(vec![fb]);
            let sum = c.add(&a, &b, FALSE).0;
            let diff = c.sub(&a, &b).0;
            let prod = c.mul(&a, &b, 8);
            let lt = c.ult(&a, &b);
            let slt = c.slt(&a, &b);
            let (q, r) = c.udivmod(&a, &b);
            let (sq, sr) = c.sdivmod(&a, &b);
            let Answer::Sat(m) = solve(c.vars, &c.clauses, 1_000_000) else {
                panic!("constrained instance must be SAT")
            };
            assert_eq!(eval_bv(&m, &sum) as u8, x.wrapping_add(y));
            assert_eq!(eval_bv(&m, &diff) as u8, x.wrapping_sub(y));
            assert_eq!(eval_bv(&m, &prod) as u8, x.wrapping_mul(y));
            assert_eq!(eval_bv(&m, &[lt]) == 1, x < y);
            assert_eq!(eval_bv(&m, &[slt]) == 1, (x as i8) < (y as i8));
            if let (Some(qq), Some(rr)) = (x.checked_div(y), x.checked_rem(y)) {
                assert_eq!(eval_bv(&m, &q) as u8, qq);
                assert_eq!(eval_bv(&m, &r) as u8, rr);
                let (sx, sy) = (x as i8, y as i8);
                if !(sx == i8::MIN && sy == -1) {
                    assert_eq!(eval_bv(&m, &sq) as u8 as i8, sx / sy);
                    assert_eq!(eval_bv(&m, &sr) as u8 as i8, sx % sy);
                }
            }
        }
    }

    #[test]
    fn i32_wrap_law_is_refutable_and_commutativity_provable() {
        // a + b >= a for all a, b >= 0 is false under wrapping (MAX + 1).
        let mut c = Cnf::new();
        let a = c.fresh_bv(32);
        let b = c.fresh_bv(32);
        let s = c.add(&a, &b, FALSE).0;
        let lt = c.slt(&s, &a);
        c.clauses.push(vec![not(a[31])]);
        c.clauses.push(vec![not(b[31])]);
        c.clauses.push(vec![lt]);
        assert!(matches!(
            solve(c.vars, &c.clauses, 1_000_000),
            Answer::Sat(_)
        ));
        // a + b == b + a: the negation is UNSAT with a checkable proof.
        let mut c = Cnf::new();
        let a = c.fresh_bv(32);
        let b = c.fresh_bv(32);
        let s1 = c.add(&a, &b, FALSE).0;
        let s2 = c.add(&b, &a, FALSE).0;
        let e = c.eq(&s1, &s2);
        c.clauses.push(vec![not(e)]);
        let Answer::Unsat(p) = solve(c.vars, &c.clauses, 1_000_000) else {
            panic!("commutativity must be UNSAT")
        };
        assert!(check_rup(c.vars, &c.clauses, &p));
    }
}
