"""Independent Python reachability reference for Foundation v0.1 vectors."""
from collections import Counter, defaultdict, deque
from itertools import product
import random


def frame(s):
    return f"{len(s.encode('utf-8'))}:{s}"


def scalars(vs, render=str):
    return "-" + "".join(","+render(v) for v in vs)


def key_frame(k):
    return "".join(map(frame, k[:3])) + str(k[3])


def graph_result(request, cap=None):
    nodes = [tuple(k) for k in request["nodes"]]
    seeds = [(tuple(k), q, t) for k,q,t in request["seeds"]]
    edges = [(tuple(a), tuple(b), r) for a,b,r in request["edges"]]
    cap = request["cap"] if cap is None else cap
    assert len(nodes)==len(set(nodes)) and cap>=0
    graph=defaultdict(list)
    for a,b,r in edges:
        assert a in nodes and b in nodes and 0<=r<=3
        for p in range(2):
            if r==2 and p==1 or r==3 and p==0:
                continue
            graph[a,p].append((b,1-p if r==1 else p))
    seen={}
    pending=deque()
    for k,q,t in seeds:
        assert k in nodes
        for p in range(2):
            fact=(k,p,t)
            if q & (2>>p) and fact not in seen:
                seen[fact]=0
                pending.append(fact)
    while pending:
        k,p,t=pending.popleft()
        for b,j in graph[k,p]:
            nxt=b,j,t
            if nxt not in seen:
                seen[nxt]=seen[k,p,t]+1
                pending.append(nxt)
    checks=max(seen.values(),default=0)+1
    if checks>cap:
        return "F1 UNKNOWN"
    facts=defaultdict(set)
    for k,p,t in seen:
        facts[k,p].add(t)
    predicates=Counter(k[2] for k in nodes)
    states=Counter()
    rows=[]
    for k in sorted(nodes,key=lambda k:(*(x.encode("utf-8") for x in k[:3]),k[3])):
        t,f=facts[k,0],facts[k,1]
        q="NFTS"[2*bool(t)+bool(f)]
        states[q]+=1
        rows.append(f"{key_frame(k)}={q}:{scalars(sorted(t))}:{scalars(sorted(f))}")
    prefix="F1 "+str(checks)+"".join(" "+row for row in rows)
    scopes=scalars(sorted({k[0] for k in nodes},key=lambda x:x.encode()),frame)
    counts="".join(f" {frame(k)}={predicates[k]}" for k in sorted(predicates,key=lambda x:x.encode()))
    ords="".join(f" {q}={states[q]}" for q in "NFTS" if q in states)
    return f"{prefix} |scopes {scopes} |predicates{counts} |states{ords}"


def graph_tsv(request, cap=None):
    entries=[["cap",request["cap"] if cap is None else cap]]
    entries.extend(["node",*k] for k in request["nodes"])
    entries.extend(["seed",*k,q,t] for k,q,t in request["seeds"])
    entries.extend(["edge",*a,*b,r] for a,b,r in request["edges"])
    assert all(not any(c in str(v) for c in "\t\r\n") for row in entries for v in row)
    return ("\n".join("\t".join(map(str,row)) for row in entries)+"\n").encode("utf-8")


def graphs():
    def g(nodes,seeds,edges,cap):
        return dict(nodes=nodes,seeds=seeds,edges=edges,cap=cap)

    a=("plant","line/1","é",0)
    b=("plant","line/1","é",0)
    c=("","line:2","state",-1)
    d=("","isolated","state",0)
    demo=g([b,d,a,c],[(a,3,7),(a,2,3),(b,1,11)],[(a,b,1),(b,c,2)],16)
    odd=g([a,b,c,d],[(a,2,0),(a,2,0),(b,1,1)],[(a,b,1),(b,c,1),(c,a,1)],16)
    wide=[("wide",f"k{i:02}",["q","r","é","é"][i%4],i-32) for i in range(64)]
    maximum=g(wide,[(k, (1,2,3,3)[j], (i//8%4)*8+(i+j)%8)
                    for i,k in enumerate(wide) for j in range(4)],
              [(k,wide[i//8*8+(i+shift)%8],rule) for i,k in enumerate(wide)
               for shift,rule in ((1,0),(2,1),(4,2+i%2))],4097)
    high=g(wide,[(wide[0],3 if i%2 else 2,i) for i in range(32)],
           [(wide[i],wide[i+1],0) for i in range(15)]+[(wide[0],k,0) for k in wide[16:]],4097)
    dense=wide[:24]
    dense_g=g(dense,[(v,3 if i%4==0 else 2,i) for i,v in enumerate(dense)],
             [(v,dense[(i+j)%24],r) for i,v in enumerate(dense)
              for j,r in ((1,0),(5,1),(7,2),(-3,3))],97)
    return {
        "demo":demo,
        "empty":g([],[],[],1),
        "cycle_empty":g([a,b],[],[(a,b,0),(b,a,1)],1),
        "odd":odd,
        "odd_exact_cap":dict(odd,cap=6),
        "odd_cap":dict(odd,cap=1),
        "odd_zero":dict(odd,cap=0),
        "maximum":maximum,
        "high_provenance":high,
        "dense":dense_g,
        "duplicate_identity":g([a,b,a],[],[],1),
        "missing_seed":g([a,b],[(c,2,0)],[],1),
        "missing_source":g([a,b],[],[(c,b,0)],1),
        "missing_target":g([a,b],[],[(a,c,0)],1),
        "invalid_rule":g([a,b],[],[(a,b,4)],0),
        "negative_cap":g([a,b],[],[],-1),
    }


TYPES=("i32","text","quad")
SMALL={"i32":[-2,0,3,9],"text":["","a","a/b","é"],"quad":list("NFTS")}
TEXTS=["","a","aa","A","a:b","a/b","a b","z","é","é","ê","éa","Ω","λ","中","🙂","🙂x","🦀"]


def large_sets():
    rng=random.Random(2119)
    ints=sorted(set(rng.sample(range(-20000,20000),128)) | {-2147483648,2147483647})
    texts=TEXTS + [("p"*64 if i%5==0 else "key:")+f"{x:04d}/é" for i,x in enumerate(rng.sample(range(9000),80))]
    out={}
    for typ,values in (("i32",ints),("text",texts),("quad",list("NFTS"))):
        a=list(values[:len(values)*3//4] if typ!="quad" else "NFTS")
        b=list(values[len(values)//4:] if typ!="quad" else "TN")
        a+=a[::3]
        b+=b[::2]
        rng.shuffle(a)
        rng.shuffle(b)
        out[typ]={"a":a,"b":b}
    return out


def identity_keys():
    grid=list(product(("","é"),("a/b","a"),("é","é"),(-1,0)))
    return grid+[("a","b/c","x",0),("a/b","c","x",0)]


def text_maps(n):
    special=["","/","a/b","a b","a:b","é","é","中","🙂"]
    keys=special+["scope:"+f"{i:03d}" for i in range(n-len(special))]
    rng=random.Random(12119+n)
    rng.shuffle(keys)
    return [(k,0 if k=="" else i+1, "" if k=="" else "label "+str(i), "N" if k=="" else "NFTS"[i%4])
            for i,k in enumerate(keys)]


def ordset(typ, values):
    key = (lambda x:x.encode()) if typ=="text" else "NFTS".index if typ=="quad" else None
    return sorted(set(values), key=key)


def render(typ, values):
    return scalars(values,frame if typ=="text" else str)


def set_small_expected():
    subsets=[{i for i in range(4) if m & (1<<i)} for m in range(16)]
    unions=[sum(1<<i for i in a|b) for a,b in product(subsets,repeat=2)]
    assert all((a|b)|c==a|(b|c) for a,b,c in product(subsets,repeat=3))
    return "F1 "+scalars(unions)+" 16 256 4096 0"


def set_large_expected(typ, data):
    a,b=(ordset(typ,data[k]) for k in ("a","b"))
    merged=ordset(typ,a+b)
    return "F1 "+render(typ,a)+" "+render(typ,b)+" "+render(typ,merged)+" "+str(len(merged))+" true"


def identity_expected(keys, missing):
    bits="".join("1" if a==b else "0" for a,b in product(keys,repeat=2))
    canonical=sorted(keys,key=lambda k:(*(s.encode() for s in k[:3]),k[3]))
    return "F1 "+bits+scalars(range(len(keys)))+" -1 true false"+scalars(canonical,key_frame)


def compare_expected(texts):
    raw=[s.encode("utf-8") for s in texts]
    sizes=scalars(map(len,raw))
    bits="".join("1" if a<b else "0" for a,b in product(raw,repeat=2))
    return "F1 "+sizes+" "+bits


def map_expected(typ, rows, mode):
    ix={"i32":1,"text":2,"quad":3}[typ]
    m={row[0]:row[ix] for row in rows}
    def val(v):
        return frame(v) if typ=="text" else str(v)
    if mode=="insert":
        return str(len(m))
    if mode=="lookup":
        return "F1"+scalars((m[r[0]] for r in rows),val)
    keys=sorted(m,key=lambda s:s.encode())
    old="".join(f" {frame(k)}={val(m[k])}" for k in keys)
    changed={"i32":-123,"text":"updated","quad":"S"}[typ]
    return (f"F1 {len(keys)} true true false false false some={val(m[''])} none"
            f" some={val(changed)} some={val(m[''])}"+old)


def sequence_expected(n):
    source=list(range(n))
    next_=source.copy()
    next_[0]=-17
    end=next_.copy()
    end[-1]=-19
    updated=end.copy()
    updated[0]=-31
    return "F1 none none none "+scalars(source)+" "+scalars(updated)+" -,7,8 -,3,4"


if __name__=="__main__":
    assert len(identity_keys())==18
    assert graph_result(graphs()["odd"]).startswith("F1 6 ")
    assert graph_result(graphs()["odd_zero"])=="F1 UNKNOWN"
    assert graph_result(graphs()["cycle_empty"]).count("=N:-:-")==2
    assert len(graphs()["maximum"]["edges"])==192
    assert len(graphs()["maximum"]["seeds"])==256
    assert len({t for _,_,t in graphs()["maximum"]["seeds"]})==32
    print("PYTHON_REFERENCE_SELF_CHECK_OK")
