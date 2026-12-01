use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct Key {
    scope: String,
    subject: String,
    predicate: String,
    epoch: i32,
}

impl Key {
    fn parse(fields: &[&str]) -> Self {
        assert_eq!(fields.len(), 4);
        Self {
            scope: fields[0].into(),
            subject: fields[1].into(),
            predicate: fields[2].into(),
            epoch: fields[3].parse().unwrap(),
        }
    }

    fn render(&self) -> String {
        format!(
            "{}{}{}{}",
            frame(&self.scope),
            frame(&self.subject),
            frame(&self.predicate),
            self.epoch,
        )
    }
}

#[derive(Clone, Default, Eq, PartialEq)]
struct Planes {
    truth: BTreeSet<i32>,
    falsity: BTreeSet<i32>,
}

impl Planes {
    fn add(&mut self, next: &Self, rule: u8) {
        match rule {
            0 => {
                self.truth.extend(&next.truth);
                self.falsity.extend(&next.falsity);
            }
            1 => {
                self.truth.extend(&next.falsity);
                self.falsity.extend(&next.truth);
            }
            2 => self.truth.extend(&next.truth),
            3 => self.falsity.extend(&next.falsity),
            _ => panic!("rule outside closed domain"),
        }
    }

    fn state(&self) -> usize {
        2 * usize::from(!self.truth.is_empty()) + usize::from(!self.falsity.is_empty())
    }
}

fn frame(value: &str) -> String {
    format!("{}:{value}", value.len())
}

fn int_list(values: &BTreeSet<i32>) -> String {
    let parts: Vec<_> = values.iter().map(|x| x.to_string()).collect();
    if parts.is_empty() {
        "-".into()
    } else {
        format!("-,{}", parts.join(","))
    }
}

fn solve(input: &str) -> String {
    let mut nodes = BTreeSet::<Key>::new();
    let mut edges = Vec::<(Key, Key, u8)>::new();
    let mut seeds = Vec::<(Key, u8, i32)>::new();
    let mut cap = 0;
    for line in input.lines() {
        let f: Vec<_> = line.split('\t').collect();
        match f[0] {
            "cap" => cap = f[1].parse().unwrap(),
            "node" => assert!(nodes.insert(Key::parse(&f[1..]))),
            "seed" => seeds.push((
                Key::parse(&f[1..5]),
                f[5].parse().unwrap(),
                f[6].parse().unwrap(),
            )),
            "edge" => edges.push((
                Key::parse(&f[1..5]),
                Key::parse(&f[5..9]),
                f[9].parse().unwrap(),
            )),
            _ => panic!("record"),
        }
    }

    let mut at_seed: BTreeMap<_, _> = nodes.into_iter().map(|k| (k, Planes::default())).collect();
    for (key, state, token) in seeds {
        let cell = at_seed.get_mut(&key).unwrap();
        if state & 2 != 0 {
            cell.truth.insert(token);
        }
        if state & 1 != 0 {
            cell.falsity.insert(token);
        }
    }
    let mut prev = at_seed.clone();
    for n in 1..=cap {
        let mut step = at_seed.clone();
        for (a, b, rule) in &edges {
            step.get_mut(b).unwrap().add(&prev[a], *rule);
        }
        if step == prev {
            return observe(n, step);
        }
        prev = step;
    }
    "F1 UNKNOWN".into()
}

fn observe(checks: usize, cells: BTreeMap<Key, Planes>) -> String {
    let mut out = format!("F1 {checks}");
    let mut scopes = BTreeSet::new();
    let mut predicates = BTreeMap::<String, usize>::new();
    let mut states = [0_usize; 4];
    for (k, p) in cells {
        let q = p.state();
        states[q] += 1;
        out.push_str(&format!(
            " {}={}:{}:{}",
            k.render(),
            "NFTS".as_bytes()[q] as char,
            int_list(&p.truth),
            int_list(&p.falsity),
        ));
        scopes.insert(k.scope);
        *predicates.entry(k.predicate).or_default() += 1;
    }
    out.push_str(" |scopes -");
    for scope in scopes {
        out.push(',');
        out.push_str(&frame(&scope));
    }
    out.push_str(" |predicates");
    for (k, v) in predicates {
        out.push_str(&format!(" {}={v}", frame(&k)));
    }
    out.push_str(" |states");
    for (q, n) in "NFTS".chars().zip(states) {
        if n != 0 {
            out.push_str(&format!(" {q}={n}"));
        }
    }
    out
}

fn compare(input: &str) -> String {
    // Keep the leading marker so an empty string is a real row.
    let items: Vec<_> = input
        .lines()
        .map(|line| line.strip_prefix("v\t").unwrap())
        .collect();
    let mut out = String::from("F1 -");
    for s in &items {
        out.push_str(&format!(",{}", s.len()));
    }
    out.push(' ');
    for a in &items {
        for b in &items {
            out.push(if a.as_bytes() < b.as_bytes() {
                '1'
            } else {
                '0'
            });
        }
    }
    out
}

fn map_case(input: &str) -> String {
    let mut lines = input.lines();
    let header: Vec<_> = lines.next().unwrap().split('\t').collect();
    let kind = header[0];
    let mode = header[1];
    let rows: Vec<_> = lines.map(|line| line.split_once('\t').unwrap()).collect();
    let old: BTreeMap<_, _> = rows.iter().copied().collect();
    let value_text = |value: &str| match kind {
        "text" => frame(value),
        "i32" => value.parse::<i32>().unwrap().to_string(),
        "quad" => {
            assert!(matches!(value, "N" | "F" | "T" | "S"));
            value.to_owned()
        }
        _ => panic!("map type"),
    };
    if mode == "insert" {
        return old.len().to_string();
    }
    if mode == "lookup" {
        let mut out = String::from("F1-");
        for (key, _) in rows {
            out.push_str(&format!(",{}", value_text(old[key])));
        }
        return out;
    }
    let reversed: BTreeMap<_, _> = rows.iter().rev().copied().collect();
    let mut changed = old.clone();
    let new = match kind {
        "i32" => "-123",
        "text" => "updated",
        _ => "S",
    };
    changed.insert("", new);
    let mut restored = changed.clone();
    restored.insert("", old[""]);
    let mut inventory: Vec<_> = old.keys().copied().collect();
    inventory.push("");
    let malformed_equal =
        inventory.iter().copied().collect::<BTreeSet<_>>().len() == inventory.len();
    let missing_well_formed = old.contains_key("absent");
    let mut out = format!(
        "F1 {} {} {} {} {} {} some={} none some={} some={}",
        old.len(),
        old == reversed,
        old == restored,
        malformed_equal,
        missing_well_formed,
        old == changed,
        value_text(old[""]),
        value_text(changed[""]),
        value_text(restored[""]),
    );
    for (k, v) in old {
        out.push_str(&format!(" {}={}", frame(k), value_text(v)));
    }
    out
}

fn main() -> io::Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let (mode, rest) = input.split_once('\n').expect("mode");
    let result = match mode {
        "graph" => solve(rest),
        "compare" => compare(rest),
        "map" => map_case(rest),
        _ => panic!("unknown request"),
    };
    print!("{result}");
    Ok(())
}
