"""Materialize typed Semantic fixture data. Endpoint resolution stays in the guest."""
from itertools import permutations


IMPORT = 'Import "../lib/foundation_observe.sm"\n'
MAP_TYPES={"i32":("ti","P2TextI32Map",1),"text":("tt","P2TextTextMap",2),"quad":("tq","P2TextQuadMap",3)}


def text(v):
    assert all(ord(c)>=32 and c not in '\\"' for c in v), repr(v)
    return '"'+v+'"'


def literal(kind, v):
    if kind=="text":
        return text(v)
    if kind=="i32" and v==-2147483648:
        return "(-2147483647 - 1)"
    return str(v)


def key(v):
    return f"KeyV1 {{ scope: {text(v[0])}, subject: {text(v[1])}, predicate: {text(v[2])}, epoch: {literal('i32',v[3])} }}"


def sequence(name, ty, values, chunk=8):
    lines=[]
    method=[]
    for start in range(0,len(values),chunk):
        fn=f"{name}_chunk{start//chunk}"
        items=", ".join(values[start:start+chunk])
        lines.append(f"fn {fn}() -> Sequence({ty}) = [{items}];")
        method.append(f"    for row in {fn}() {{ out = push(out, row); }}")
    lines.extend([f"fn {name}() -> Sequence({ty}) {{",f"    let mut out: Sequence({ty}) = [];",
                  *method,"    return out;","}"])
    return "\n".join(lines)+"\n"


def graph_program(g):
    nodes=sequence("fixture_nodes","KeyV1",list(map(key,g["nodes"])))
    seeds=sequence("fixture_seeds","FoundationSeed",[
        f"FoundationSeed {{ key: {key(k)}, state: {'NFTS'[q]}, origin: {t} }}" for k,q,t in g["seeds"]])
    edges=sequence("fixture_edges","FoundationEdge",[
        f"FoundationEdge {{ source: {key(a)}, target: {key(b)}, rule: {r} }}" for a,b,r in g["edges"]])
    return IMPORT+nodes+seeds+edges+f"""
fn main() {{
    let mode = args_read(0u32);
    let mut g = FoundationGraph {{ nodes: fixture_nodes(), seeds: fixture_seeds(), edges: fixture_edges() }};
    if mode == "reverse" {{ g = fl_graph_reverse(g); }}
    stdout_write(fl_graph_output(g, {g["cap"]}));
}}
"""


def small_set_program(kind, universe):
    sample="["+", ".join(literal(kind,x) for x in universe)+"]"
    template="""
fn mask(s: Sequence(TYPE), u: Sequence(TYPE)) -> i32 {
    let mut code = 0;
    let mut place = 1;
    for x in u {
        if fl_TYPE_contains(s, x) { code = code + place; }
        place = place * 2;
    }
    return code;
}

fn inventory_ok(s: Sequence(TYPE), u: Sequence(TYPE)) -> bool {
    let mut expected = fl_TYPE_empty();
    for x in u {
        if fl_TYPE_contains(s, x) { expected = push(expected, x); }
    }
    return fl_TYPE_items(s) == expected && fl_TYPE_len(s) == len(expected);
}

fn reversed_twice(s: Sequence(TYPE)) -> Sequence(TYPE) {
    let mut i = len(s);
    let mut out = fl_TYPE_empty();
    while i > 0 {
        i = i - 1;
        out = fl_TYPE_insert(out, s[i]);
        out = fl_TYPE_insert(out, s[i]);
    }
    return out;
}

fn main() {
    let marker = args_read(0u32);
    let universe = SAMPLE;
    let empty = fl_TYPE_empty();
    let mut all = [empty];
    for x in universe {
        let previous = all;
        for s in previous { all = push(all, fl_TYPE_insert(s, x)); }
    }
    let mut results = "F1 -";
    let mut unaries = 0;
    let mut pairs = 0;
    let mut triples = 0;
    let mut failures = 0;
    for i in 0..len(all) {
        let a = all[i];
        let reverse = reversed_twice(a);
        let extended = fl_TYPE_insert(a, universe[0]);
        if !fl_TYPE_equal(a, reverse) || !inventory_ok(a, universe) || !inventory_ok(reverse, universe)
            || !fl_TYPE_equal(a, fl_TYPE_union(a, empty)) || !fl_TYPE_equal(a, fl_TYPE_union(empty, a))
            || !fl_TYPE_equal(a, fl_TYPE_union(a, a)) || mask(a, universe) != i
            || mask(extended, universe) != mask(fl_TYPE_union(a, [universe[0]]), universe) {
            failures = failures + 1;
        }
        unaries = unaries + 1;
        for j in 0..len(all) {
            let b = reversed_twice(all[j]);
            let ab = fl_TYPE_union(a, b);
            if !fl_TYPE_equal(ab, fl_TYPE_union(b, a)) || fl_TYPE_equal(a, b) != (i == j)
                || !inventory_ok(ab, universe) { failures = failures + 1; }
            results = results + "," + to_text(mask(ab, universe));
            pairs = pairs + 1;
            for c in all {
                if !fl_TYPE_equal(fl_TYPE_union(ab, c), fl_TYPE_union(a, fl_TYPE_union(b, c))) {
                    failures = failures + 1;
                }
                triples = triples + 1;
            }
        }
    }
    assert(marker == "forward");
    stdout_write(results + " " + to_text(unaries) + " " + to_text(pairs)
        + " " + to_text(triples) + " " + to_text(failures));
}
"""
    return IMPORT+template.replace("TYPE",kind).replace("SAMPLE",sample)


HISTORIES=[list(p) for n in range(5) for p in permutations(range(4),n)]


def histories_program(kind, universe):
    schedule=sequence("fixture_histories","Sequence(i32)",["["+", ".join(map(str,p))+"]" for p in HISTORIES])
    sample="["+", ".join(literal(kind,x) for x in universe)+"]"
    template="""
fn main() {
    assert(args_read(0u32) == "forward");
    let u = SAMPLE;
    let mut output = "F1";
    for path in fixture_histories() {
        let mut s = fl_TYPE_empty();
        for k in path {
            let before = s;
            let earlier = fl_TYPE_len(before);
            let with_one = fl_TYPE_insert(s, u[k]);
            s = fl_TYPE_insert(with_one, u[k]);
            assert(fl_TYPE_len(before) == earlier);
            assert(fl_TYPE_equal(s, with_one));
        }
        output = output + " " + fl_render_TYPE(fl_TYPE_items(s));
    }
    stdout_write(output);
}
"""
    return IMPORT+schedule+template.replace("TYPE",kind).replace("SAMPLE",sample)


def large_set_program(kind,data):
    arrays="".join(sequence("fixture_"+name,kind,[literal(kind,x) for x in vals],16)
                   for name,vals in data.items())
    template="""
fn build_set(input: Sequence(TYPE), reverse: bool) -> Sequence(TYPE) {
    let mut result = fl_TYPE_empty();
    for i in 0..len(input) {
        let mut at = i;
        if reverse { at = len(input) - 1 - i; }
        result = fl_TYPE_insert(result, input[at]);
    }
    return result;
}

fn main() {
    let reverse = args_read(0u32) == "reverse";
    let input_a = fixture_a();
    let a = build_set(input_a, reverse);
    let b = build_set(fixture_b(), reverse);
    let merged = fl_TYPE_union(a, b);
    let exact = fl_TYPE_equal(merged, fl_TYPE_union(b, a))
        && fl_TYPE_contains(merged, input_a[0]);
    stdout_write("F1 " + fl_render_TYPE(fl_TYPE_items(a)) + " " + fl_render_TYPE(fl_TYPE_items(b))
        + " " + fl_render_TYPE(fl_TYPE_items(merged)) + " " + to_text(fl_TYPE_len(merged))
        + " " + to_text(exact));
}
"""
    return IMPORT+arrays+template.replace("TYPE",kind)


def identity_program(keys, missing):
    array=sequence("fixture_keys","KeyV1",list(map(key,keys)))
    return IMPORT+array+f"""
fn position(keys: Sequence(KeyV1), key: KeyV1) -> i32 {{
    match fl_key_find(keys, key) {{
        Option::Some(i) => {{ return i; }}
        Option::None => {{ return -1; }}
    }}
    return -1;
}}

fn main() {{
    assert(args_read(0u32) == "forward");
    let keys = fixture_keys();
    let mut out = "F1 ";
    for a in keys {{
        for b in keys {{
            if fl_key_equal(a, b) {{ out = out + "1"; }} else {{ out = out + "0"; }}
        }}
    }}
    out = out + "-";
    for a in keys {{ out = out + "," + to_text(position(keys, a)); }}
    out = out + " " + to_text(position(keys, {key(missing)}))
        + " " + to_text(fl_keys_unique(keys))
        + " " + to_text(fl_keys_unique(push(keys, keys[0])));
    out = out + "-";
    for k in fl_key_items(keys) {{ out = out + "," + fl_key_frame(k); }}
    stdout_write(out);
}}
"""


def compare_program(texts):
    values=[]
    runtime=False
    for value in texts:
        if len(value.encode("utf-8"))<=1022:
            values.append(text(value))
        else:
            prefix=len(value)-len(value.lstrip("p"))
            assert prefix>=1022
            runtime=True
            values.append(f"fixture_pad({prefix}) + {text(value[prefix:])}")
    pad="""
fn fixture_pad(count: i32) -> text {
    let mut out = "";
    for i in 0..count { out = out + "p"; }
    return out;
}
""" if runtime else ""
    return IMPORT+pad+sequence("fixture_texts","text",values)+"""
fn main() {
    assert(args_read(0u32) == "forward");
    let values = fixture_texts();
    let mut out = "F1 -";
    let none: Option(u32) = Option::None;
    for s in values {
        let n = text_len(s);
        out = out + "," + to_text(n);
        assert(text_byte_at(s, n) == none);
    }
    out = out + " ";
    for a in values {
        for b in values {
            if fl_text_less(a, b) { out = out + "1"; } else { out = out + "0"; }
        }
    }
    stdout_write(out);
}
"""


def map_program(kind,rows):
    code, rec, ix = MAP_TYPES[kind]
    render="fl_frame(v)" if kind=="text" else "to_text(v)"
    update=literal(kind,{"i32":-123,"text":"updated","quad":"S"}[kind])
    row_type="FixtureMapEntry"
    vals=[f'{row_type} {{ key: {text(r[0])}, value: {literal(kind,r[ix])} }}' for r in rows]
    return IMPORT+f"record {row_type} {{ key: text, value: {kind} }}\n"+sequence("fixture_entries",row_type,vals)+f"""
fn some_value(x: Option({kind})) -> text {{
    match x {{
        Option::Some(v) => {{ return "some=" + {render}; }}
        Option::None => {{ return "none"; }}
    }}
    return "none";
}}

fn observe_value(x: Option({kind})) -> text {{
    match x {{
        Option::Some(v) => {{ return {render}; }}
        Option::None => {{ return "none"; }}
    }}
    return "none";
}}

fn populate(input: Sequence({row_type}), reverse: bool) -> {rec} {{
    let mut values = fl_{code}_empty();
    for i in 0..len(input) {{
        let mut at = i;
        if reverse {{ at = len(input) - 1 - i; }}
        let row = input[at];
        values = fl_{code}_put(values, row.key, row.value);
    }}
    return values;
}}

fn main() {{
    let mode = args_read(0u32);
    let input = fixture_entries();
    let saved = populate(input, mode == "reverse");
    if mode == "insert" {{
        stdout_write(to_text(fl_{code}_size(saved)));
        return;
    }}
    if mode == "lookup" {{
        let mut out = "F1-";
        for row in input {{ out = out + "," + observe_value(fl_{code}_get_present(saved, row.key)); }}
        stdout_write(out);
        return;
    }}
    let other = populate(input, mode != "reverse");
    let changed = fl_{code}_put(saved, "", {update});
    let restored = fl_{code}_put(changed, "", {literal(kind, next(r[ix] for r in rows if r[0]==""))});
    let bad = saved with {{ inventory: push(saved.inventory, "") }};
    let unstored = saved with {{ inventory: push(saved.inventory, "absent") }};
    let mut out = "F1 " + to_text(fl_{code}_size(saved)) + " " + to_text(fl_{code}_equal(saved, other))
        + " " + to_text(fl_{code}_equal(saved, restored)) + " " + to_text(fl_{code}_equal(bad, bad))
        + " " + to_text(fl_{code}_well_formed(unstored)) + " " + to_text(fl_{code}_equal(saved, changed))
        + " " + some_value(fl_{code}_get_present(saved, ""))
        + " " + some_value(fl_{code}_get_present(saved, "absent"))
        + " " + some_value(fl_{code}_get_present(changed, ""))
        + " " + some_value(fl_{code}_get_present(restored, ""));
    for k in fl_{code}_keys(saved) {{ out = out + " " + fl_frame(k) + "=" + observe_value(fl_{code}_get_present(saved, k)); }}
    stdout_write(out);
}}
"""


def sequence_program(size):
    return IMPORT+f"""
fn option_items(x: Option(Sequence(i32))) -> text {{
    match x {{
        Option::Some(items) => {{ return fl_render_i32(items); }}
        Option::None => {{ return "none"; }}
    }}
    return "none";
}}

fn unwrap(x: Option(Sequence(i32))) -> Sequence(i32) {{
    match x {{
        Option::Some(items) => {{ return items; }}
        Option::None => {{ assert(false); }}
    }}
    return fl_i32_empty();
}}

fn main() {{
    let mode = args_read(0u32);
    let mut original: Sequence(i32) = [];
    for i in 0..{size} {{ original = push(original, i); }}
    if mode == "build" {{ stdout_write(to_text(len(original))); return; }}
    let first = unwrap(p2_replace_i32(original, 0, -17));
    let last = unwrap(p2_replace_i32(first, {size} - 1, -19));
    let again = unwrap(p2_replace_i32(last, 0, -31));
    let nested = [[3, 4], [5, 6]];
    let mut nested_out = "";
    match p2_replace_i32_seq(nested, 0, [7, 8]) {{
        Option::Some(items) => {{ nested_out = fl_render_i32(items[0]); }}
        Option::None => {{ nested_out = "none"; }}
    }}
    stdout_write("F1 " + option_items(p2_replace_i32(fl_i32_empty(), 0, 9)) + " "
        + option_items(p2_replace_i32(original, -1, 9)) + " "
        + option_items(p2_replace_i32(original, {size}, 9)) + " "
        + fl_render_i32(original) + " " + fl_render_i32(again) + " "
        + nested_out + " " + fl_render_i32(nested[0]));
}}
"""


PLANES_PROGRAM = IMPORT+"""
fn render_plane(p: P2Planes) -> text {
    return to_text(fl_planes_state(p)) + ":" + fl_render_i32(p.truth) + ":" + fl_render_i32(p.falsity);
}

fn main() {
    assert(args_read(0u32) == "forward");
    let mut all = [fl_i32_empty()];
    for i in 0..4 {
        let old = all;
        for set in old { all = push(all, fl_i32_insert(set, i)); }
    }
    let mut rows = "F1";
    for t in all {
        for f in all {
            let p = P2Planes { truth: t, falsity: f };
            let other = P2Planes { truth: f, falsity: fl_i32_insert(t, 3) };
            rows = rows + " " + render_plane(p) + " " + render_plane(fl_planes_join(p, other));
            for rule in 0..4 { rows = rows + " " + render_plane(fl_planes_transfer(p, rule)); }
        }
    }
    stdout_write(rows);
}
"""
