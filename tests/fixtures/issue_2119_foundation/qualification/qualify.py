"""Freeze and qualify the imported Foundation Library and integrated consumer."""
import argparse
from itertools import product
from pathlib import Path
from shutil import copyfile
import json
import sys

from guest import (HISTORIES, IMPORT, PLANES_PROGRAM, compare_program, graph_program,
                   histories_program, identity_program, large_set_program, map_program,
                   sequence_program, small_set_program)
from reference import (SMALL, TEXTS, TYPES, compare_expected, graph_result, graph_tsv,
                       graphs, identity_expected, identity_keys, large_sets, map_expected,
                       ordset, render, scalars, sequence_expected, set_large_expected,
                       set_small_expected, text_maps)
from run_support import build, capture, digest, execute, write_json

HERE = Path(__file__).resolve().parent
FOUNDATION = HERE.parent
P2 = FOUNDATION.parent/"issue_2119_p2/lib"
MISSING = ("","a/b","",0)
TRAPS = {"duplicate_identity","missing_seed","missing_source","missing_target","invalid_rule","negative_cap"}
MUTATIONS = (
    ("drop-predicate","identity","foundation_identity.sm",
     "fn fl_key_equal(a: KeyV1, b: KeyV1) -> bool = a == b;",
     "fn fl_key_equal(a: KeyV1, b: KeyV1) -> bool = a.scope == b.scope && a.subject == b.subject && a.epoch == b.epoch;"),
    ("duplicate-member","small_i32","foundation_sets.sm","    if fl_i32_contains(s, x) { return s; }\n",""),
    ("inverted-text-order","text_matrix","foundation_text.sm","if x != y { return x < y; }","if x != y { return x > y; }"),
    ("drop-inventory","map_i32","foundation_text_maps.sm",
     "    if !map_contains(m.values, key) { keys = push(keys, key); }\n    return P2TextI32Map",
     "    return P2TextI32Map"),
    ("default-is-absent","map_i32","foundation_text_maps.sm",
     "if map_contains(m.values, key) { return Option::Some(map_get(m.values, key, 0)); }",
     "if map_contains(m.values, key) && map_get(m.values, key, 0) != 0 { return Option::Some(map_get(m.values, key, 0)); }"),
    ("drop-source","graph_demo","foundation_planes.sm","truth: fl_i32_union(a.truth, b.truth),","truth: a.truth,"),
    ("mix-planes","planes","foundation_planes.sm","falsity: fl_i32_union(a.falsity, b.falsity),",
     "falsity: fl_i32_union(a.falsity, b.truth),"),
    ("early-completion","graph_demo","foundation_graph.sm","if next == previous {","if round == 0 {"),
)


def spec():
    cases={}
    for name,g in graphs().items():
        program=(FOUNDATION/"programs/foundation_demo.sm").read_text("utf-8") if name=="demo" else graph_program(g)
        behavior="trap" if name in TRAPS else "graph"
        modes=["forward"] if name in TRAPS else ["forward","reverse","forward"]
        if name=="demo":
            modes.append("limited")
        cases["graph_"+name]=(program,modes,behavior,g)
    for typ in TYPES:
        cases["small_"+typ]=(small_set_program(typ,SMALL[typ]),["forward"]*2,"small",{"type":typ,"universe":SMALL[typ]})
        cases["histories_"+typ]=(histories_program(typ,SMALL[typ]),["forward"]*2,"histories",
                                  {"type":typ,"universe":SMALL[typ],"histories":HISTORIES})
    for typ, data in large_sets().items():
        cases["large_"+typ]=(large_set_program(typ,data),["forward","reverse","forward"],"large",{"type":typ,**data})
    keys=identity_keys()
    cases["identity"]=(identity_program(keys,MISSING),["forward"]*2,"identity",{"keys":keys,"missing":MISSING})
    cases["text_matrix"]=(compare_program(TEXTS),["forward"]*2,"compare",TEXTS)
    for n in (16,128,1024,4096):
        values=["p"*n+x for x in ("","a","b")]
        cases[f"text_prefix_{n}"]=(compare_program(values),["forward"]*2,"compare",values)
    for typ in TYPES:
        rows=text_maps(12)
        cases["map_"+typ]=(map_program(typ,rows),["forward","reverse","forward"],"map",{"type":typ,"rows":rows})
    rows=text_maps(96)
    cases["map_i32_large"]=(map_program("i32",rows),["forward","reverse","forward","insert","lookup"],
                             "map",{"type":"i32","rows":rows})
    for n in (16,512):
        cases[f"replace_{n}"]=(sequence_program(n),["forward","forward","build"],"replace",n)
    max_literal=["p"*1022]
    cases["literal_1022"]=(compare_program(max_literal),["forward"]*2,"compare",max_literal)
    over_limit='fn main() { let _ = "' + "p"*1023 + '"; }\n'
    cases["literal_1023"]=(over_limit,[],"literal_reject",1023)
    cases["planes"]=(PLANES_PROGRAM,["forward"]*2,"planes",list(range(4)))
    cases["wrong_member"]=((FOUNDATION/"programs/wrong_member.sm").read_text("utf-8"),[],"check_reject",None)
    cases["wrong_text_key"]=(IMPORT+'fn main() { let _ = fl_ti_put(fl_ti_empty(), 7, 0); }\n',[],"check_reject",None)
    cases["unchecked_index"]=("fn main() { let s = [1]; assert(s[1] == 1); }\n",["forward"],"index_error",None)
    return cases


def freeze(out,smc):
    out.mkdir()
    cases=spec()
    schedule=[]
    for name,(src,modes,kind,data) in cases.items():
        schedule.append((name,name,src,modes,kind,data,None))
    for name,base,file,before,after in MUTATIONS:
        src,_,_,data=cases[base]
        schedule.append(("mutant_"+name,base,src,["forward"],"mutant",data,(file,before,after)))
    src,_,_,data=cases["replace_16"]
    schedule.append(("mutant_wrong-index","replace_16",src,["forward"],"mutant",data,
                     ("p2_seq_replace.sm","        if i == at {","        if i == 0 {")))
    result=[]
    for name,base,src,modes,kind,data,substitution in schedule:
        folder=out/name
        modules=folder/"src/issue_2119_foundation/lib"
        p2=folder/"src/issue_2119_p2/lib"
        prog=folder/"src/issue_2119_foundation/programs"
        for path in (modules,p2,prog):
            path.mkdir(parents=True)
        for parent,source in ((modules,FOUNDATION/"lib"),(p2,P2)):
            for path in source.glob("*.sm"):
                copyfile(path,parent/path.name)
        source_file=prog/"case.sm"
        source_file.write_text(src,"utf-8",newline="\n")
        delta=None
        if substitution:
            file,before,after=substitution
            path=(p2 if file.startswith("p2_") else modules)/file
            old=path.read_text("utf-8")
            old_sha=digest(path)
            if file=="p2_seq_replace.sm":
                start=old.index("fn p2_replace_i32(")
                stop=old.index("\n///",start)
                fn=old[start:stop]
                assert fn.count(before)==1
                new=old[:start]+fn.replace(before,after)+old[stop:]
            else:
                assert old.count(before)==1,file
                new=old.replace(before,after)
            path.write_text(new,"utf-8",newline="\n")
            delta={"file":file,"before":before,"after":after,"sha_before":old_sha,"sha_after":digest(path)}
        result.append({"name":name,"base":base,"modes":modes,"kind":kind,"input":data,
                       "entry":source_file.relative_to(folder).as_posix(),"mutation":delta,
                       "frozen_sources":{p.relative_to(folder).as_posix():digest(p)
                                         for p in sorted(folder.rglob("*.sm"))}})
    write_json(out/"FREEZE.json",{"schema":"semantic.foundation.qualification/0.1","smc_sha256":digest(smc),
                                 "drivers":{p.name:digest(p) for p in sorted(HERE.iterdir()) if p.is_file()},
                                 "cases":result})


def expected(plan,mode):
    kind=plan["kind"]
    inp=plan["input"]
    if kind=="graph":
        cap=1 if mode=="limited" else inp["cap"]
        return graph_result(inp,cap),b"graph\n"+graph_tsv(inp,cap)
    if kind=="small":
        return set_small_expected(),None
    if kind=="histories":
        u=inp["universe"]
        return "F1"+ "".join(" "+render(inp["type"],ordset(inp["type"],[u[i] for i in path]))
                              for path in inp["histories"]),None
    if kind=="large":
        return set_large_expected(inp["type"],inp),None
    if kind=="identity":
        return identity_expected(inp["keys"],inp["missing"]),None
    if kind=="compare":
        return compare_expected(inp),("compare\n"+"".join("v\t"+v+"\n" for v in inp)).encode()
    if kind=="map":
        typ=inp["type"]
        value_index={"i32":1,"text":2,"quad":3}[typ]
        request="map\n"+typ+"\t"+mode+"\n"+"".join(f"{row[0]}\t{row[value_index]}\n" for row in inp["rows"])
        return map_expected(typ,inp["rows"],mode),request.encode("utf-8")
    if kind=="replace":
        return str(inp) if mode=="build" else sequence_expected(inp),None
    if kind=="planes":
        members=[{i for i in inp if m & (1<<i)} for m in range(16)]
        def cell(t,f):
            return f"{'NFTS'[2*bool(t)+bool(f)]}:{scalars(sorted(t))}:{scalars(sorted(f))}"
        rows=[]
        for t,f in product(members,repeat=2):
            rows.extend((cell(t,f),cell(t|f,t|f|{3}),cell(t,f),cell(f,t),cell(t,set()),cell(set(),f)))
        return "F1 "+" ".join(rows),None
    return "",None


def dispatch(out,smc,only=None):
    table=json.loads((out/"FREEZE.json").read_text("utf-8"))
    assert digest(smc)==table["smc_sha256"]
    assert all(digest(HERE/p)==d for p,d in table["drivers"].items())
    rust_exe=out/"reference.exe"
    proc,_,_=capture(out,"rust-build",["rustc","+1.97.1","--edition","2021","-O",HERE/"reference.rs","-o",rust_exe])
    if proc["exit"]!=0:
        return False
    python_probe,_,_=capture(out,"python-self-check",[sys.executable,"-I","-S","-B",HERE/"reference.py"])
    assert python_probe["exit"]==0
    plans={plan["name"]:plan for plan in table["cases"]}
    finished={}
    for plan in table["cases"]:
        name=plan["name"]
        if only and name not in only:
            continue
        folder=out/name
        assert not (folder/"check.json").exists()
        assert all(digest(folder/p)==s for p,s in plan["frozen_sources"].items())
        stages,art=build(smc,folder,plan["entry"])
        rec={"name":name,"kind":plan["kind"],"stages":stages,"artifact_sha256":art,
             "source_bytes":sum((folder/n).stat().st_size for n in plan["frozen_sources"]),"runs":[]}
        kind=plan["kind"]
        if kind in ("check_reject","literal_reject"):
            want=b"E0201" if kind=="check_reject" else b"maximum 1022 bytes"
            rec["qualified"]=stages=={"check":1} and want in (folder/"check.stderr").read_bytes()
        elif art:
            rec["artifact_bytes"]=(folder/"case.smc").stat().st_size
            rust_checks={}
            repeats={}
            baseline=plans[plan["base"]]
            for i,mode in enumerate(plan["modes"]):
                label=f"run-{i}"
                text,request=expected(baseline,mode)
                want=text.encode("utf-8")
                (folder/(label+".expected")).write_bytes(want)
                if request is not None and mode not in rust_checks and kind!="mutant":
                    (folder/(label+".rust.in")).write_bytes(request)
                    ref,native,_=capture(folder,label+"-rust",[rust_exe],stdin=request,timeout=30)
                    rust_checks[mode]=ref["exit"]==0 and native==want
                observed,raw,stderr=execute(smc,folder,art,label,mode)
                meter=observed["metrics"] or {}
                actual_ok=observed["exit"]==0 and meter.get("outcome")=="ok"
                if kind in ("trap","index_error"):
                    error=b"assertion failed" if kind=="trap" else b"out of bounds"
                    ok=observed["exit"] not in (None,0) and meter.get("execution_started") is True and error in stderr and not raw
                elif kind=="mutant":
                    controls=finished.get(plan["base"],{})
                    ok=controls.get("qualified",False) and actual_ok and raw!=want and raw!=b"F1 UNKNOWN"
                else:
                    ok=actual_ok and raw==want and rust_checks.get(mode,True)
                stable={k:v for k,v in meter.items() if k!="nondeterministic"}
                pair=(raw,stable,observed["exit"])
                deterministic=mode not in repeats or pair==repeats[mode]
                repeats[mode]=pair
                rec["runs"].append({**observed,"mode":mode,"outcome_met":bool(ok),"deterministic":deterministic,
                                    "expected_unknown":want==b"F1 UNKNOWN"})
            rec["qualified"]=all(r["outcome_met"] and r["deterministic"] for r in rec["runs"])
            rec["rust_agreement"]=rust_checks
            if name=="text_prefix_4096":
                fence,raw,_=execute(smc,folder,art,"low-steps","forward",steps=50,calls=50)
                meter=fence["metrics"] or {}
                fence["boundary_ok"]=fence["exit"] not in (None,0) and not raw \
                    and (meter.get("quota_exceeded") or {}).get("kind")=="Steps"
                rec["resource_control"]=fence
                rec["qualified"] &= fence["boundary_ok"]
        else:
            rec["qualified"]=False
        finished[name]=rec
        write_json(out/"RESULTS.json",list(finished.values()))
        print(name,stages,[x["exit"] for x in rec["runs"]],rec["qualified"],flush=True)
    return len(finished)>0 and all(r["qualified"] for r in finished.values())


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("phase",choices=("freeze","execute"))
    p.add_argument("out",type=Path)
    p.add_argument("--smc",type=Path,required=True)
    p.add_argument("--only",nargs="*")
    options=p.parse_args()
    out=options.out.resolve()
    smc=options.smc.resolve()
    if options.phase=="freeze":
        freeze(out,smc)
    else:
        sys.exit(0 if dispatch(out,smc,options.only) else 1)
