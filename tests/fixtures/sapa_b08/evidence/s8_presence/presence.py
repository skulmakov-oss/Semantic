"""For each non-merge commit in a range, measure how much of its added code is present at a target ref.

Usage: python3 -I presence.py <repo> <from> <to> <target_ref>
Output: JSON lines per commit with files, added-line counts and presence fractions.
"""
import json
import subprocess
import sys

repo, frm, to, target = sys.argv[1:5]


def git(*a):
    return subprocess.run(["git", "-C", repo, *a], capture_output=True, check=True).stdout.decode("utf-8", "replace")


cache = {}


def target_lines(path):
    if path not in cache:
        try:
            txt = git("show", f"{target}:{path}")
            cache[path] = set(l.strip() for l in txt.splitlines())
        except subprocess.CalledProcessError:
            cache[path] = None
    return cache[path]


def significant(l):
    s = l.strip()
    return len(s) >= 12 and s not in ("}", "};", "},", ")", ");", "]", "],")


commits = git("rev-list", "--reverse", f"{frm}..{to}").split()
renames = {}
for line in git("diff", "-M", "--name-status", to, target).splitlines():
    parts = line.split("\t")
    if parts[0].startswith("R"):
        renames[parts[1]] = parts[2]
for c0 in commits:
    for line in git("show", "-M", "--name-status", "--format=", c0).splitlines():
        parts = line.split("\t")
        if parts[0].startswith("R"):
            renames[parts[1]] = parts[2]


def follow(p):
    seen = set()
    while p in renames and p not in seen:
        seen.add(p)
        p = renames[p]
    return p

for i, c in enumerate(commits, 1):
    parents = git("rev-list", "--parents", "-n", "1", c).split()[1:]
    subj = git("log", "-1", "--format=%s", c).strip()
    rec = {"n": i, "commit": c[:8], "subject": subj, "merge": len(parents) > 1}
    if len(parents) > 1:
        print(json.dumps(rec))
        continue
    files = []
    tot_add = tot_present = 0
    for line in git("diff", "--name-status", "--no-renames", parents[0], c).splitlines():
        st, path = line.split("\t", 1)
        if st == "D":
            files.append({"path": path, "status": "D"})
            continue
        diff = git("diff", "--no-renames", "-U0", parents[0], c, "--", path)
        added = [l[1:] for l in diff.splitlines() if l.startswith("+") and not l.startswith("+++")]
        sig = [l for l in added if significant(l)]
        tl = target_lines(path)
        if tl is None and follow(path) != path:
            tl = target_lines(follow(path))
        present = 0 if tl is None else sum(1 for l in sig if l.strip() in tl)
        tot_add += len(sig)
        tot_present += present
        files.append({"path": path, "status": st, "sig_added": len(sig), "present": present,
                      "exists_at_target": tl is not None})
    rec.update({"files": files, "sig_added": tot_add, "present": tot_present,
                "fraction": round(tot_present / tot_add, 3) if tot_add else None})
    print(json.dumps(rec))
