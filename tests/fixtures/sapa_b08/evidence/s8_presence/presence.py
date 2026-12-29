"""For each non-merge commit in a range, measure how much of its added code is present at a target ref.

Revision R4 (2026-12-29). The revision at 2724c01e (git blob e4902df3) produced the frozen
presence_s8.jsonl, which is not rewritten; R4 gives the same 67 rows.

Usage: python3 -I presence.py <repo> <from> <to> <target_ref>
Output: JSON lines per commit with files, added-line counts and presence fractions.

Added lines are read by the line counts in each hunk header, so a line whose own text starts with
"++" is counted. Paths are read NUL-separated and never passed to git, which on Windows would turn a
backslash into a slash; one that is not UTF-8 is refused. A commit without a parent is compared with
the empty tree.

A file is looked up at the target under the path it has there. A rename moves a file; a path that is
deleted and created again without a rename is the same file. Only renames that are not ancestors of
the measured commit apply to it, and of several renames of one path only the earliest along the
history. A rename on a parallel branch may or may not have survived the merge, so both names are
tried. If more than one candidate exists at the target, the file row lists them under "ambiguous"
and counts nothing as present. Renames made by a merge commit itself are not followed.

Exit status: 0 complete; 1 complete, but a row is ambiguous; 2 bad arguments, a git error or a path
that cannot be read (no rows are printed).
"""
import json
import re
import subprocess
import sys

HUNK = re.compile(r"@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@")


class PresenceError(Exception):
    pass


def significant(l):
    s = l.strip()
    return len(s) >= 12 and s not in ("}", "};", "},", ")", ");", "]", "],")


def parse_name_status(data: bytes):
    """[(status letter, path, new path or None)] from `git diff --name-status -z`."""
    try:
        fields = data.decode("utf-8").split("\0")
    except UnicodeDecodeError as e:
        raise PresenceError(f"a changed path is not UTF-8: {e.object[max(0, e.start - 40):e.end + 40]!r}") from None
    if fields.pop() != "":
        raise PresenceError("truncated --name-status output")
    out, it = [], iter(fields)
    try:
        for st in it:
            path = next(it)
            out.append((st[:1], path, next(it) if st[:1] in ("R", "C") else None))
    except StopIteration:
        raise PresenceError("truncated --name-status output") from None
    return out


def added_lines(diff: str):
    """The added lines of each file section of a -U0 diff. Only lines counted by a hunk header are content."""
    out, minus, plus = [], 0, 0
    for l in diff.split("\n"):
        if minus and l.startswith("-"):
            minus -= 1
        elif plus and l.startswith("+"):
            plus -= 1
            out[-1].append(l[1:])
        elif minus or plus:
            if not l.startswith("\\"):  # "\ No newline at end of file"
                raise PresenceError(f"unexpected line inside a diff hunk: {l[:80]!r}")
        elif l.startswith("diff --git "):
            out.append([])
        elif m := HUNK.match(l):
            minus, plus = (1 if n is None else int(n) for n in m.groups())
    if minus or plus:
        raise PresenceError("truncated diff")
    return out


class History:
    """The commits of a range and the renames that each non-merge commit makes."""

    def __init__(self, parents, renames):
        self.renames = renames
        self.ancestors = {}
        for c in parents:  # parents before children
            self.ancestors[c] = set().union(*({p} | self.ancestors[p] for p in parents[c] if p in self.ancestors))

    def paths_at_end(self, commit, path):
        """Every path that `path`, as it is in `commit`, may have at the end of the range."""
        found, todo, seen = set(), [(commit, path)], set()
        while todo:
            node = todo.pop()
            if node in seen:
                continue
            seen.add(node)
            at, p = node
            events = [c for c, moved in self.renames.items()
                      if p in moved and c != at and c not in self.ancestors[at]]
            events = [c for c in events if not any(e in self.ancestors[c] for e in events)]
            todo += [(c, self.renames[c][p]) for c in events]
            if not any(at in self.ancestors[c] for c in events):
                found.add(p)
        return found


def measure(repo, frm, to, target):
    def git_bytes(*a, stdin=None):
        return subprocess.run(["git", "-C", repo, *a], input=stdin or b"",
                              capture_output=True, check=True).stdout

    def git(*a):
        return git_bytes(*a).decode("utf-8", "replace")

    def name_status(rename_flag, a, b):
        return parse_name_status(git_bytes("diff", rename_flag, "--name-status", "-z", a, b, "--"))

    def moves(a, b):
        return {old: new for st, old, new in name_status("-M", a, b) if st == "R"}

    def commit_parents(c):
        # From the commit itself: in a shallow clone `rev-list --parents` hides a parent that is cut off.
        head = git("cat-file", "commit", c).split("\n\n", 1)[0]
        return [l.split()[1] for l in head.split("\n") if l.startswith("parent ")]

    target = git("rev-parse", "--verify", "--end-of-options", f"{target}^{{commit}}").strip()
    to = git("rev-parse", "--verify", "--end-of-options", f"{to}^{{commit}}").strip()
    frm = git("rev-parse", "--verify", "--end-of-options", f"{frm}^{{commit}}").strip()
    empty_tree = git("hash-object", "-t", "tree", "--stdin").strip()

    blobs = {}
    for entry in git_bytes("ls-tree", "-r", "-z", target).split(b"\0")[:-1]:
        meta, name = entry.split(b"\t", 1)
        if meta.split()[1] == b"blob":
            blobs[name] = meta.split()[2].decode()
    cache = {}

    def target_lines(path):
        if path not in cache:
            cache[path] = set(l.strip() for l in git("cat-file", "blob", blobs[path.encode("utf-8")]).split("\n"))
        return cache[path]

    commits = git("rev-list", "--reverse", f"{frm}..{to}").split()
    parents = {c: commit_parents(c) for c in git("rev-list", "--topo-order", "--reverse", f"{frm}..{to}").split()}
    history = History(parents, {c: moves(ps[0], c) for c, ps in parents.items() if len(ps) == 1})
    moved_after = moves(to, target)

    rows, ambiguous = [], False
    for i, c in enumerate(commits, 1):
        subj = git("log", "-1", "--format=%s", c).strip()
        rec = {"n": i, "commit": c[:8], "subject": subj, "merge": len(parents[c]) > 1}
        rows.append(rec)
        if len(parents[c]) > 1:
            continue
        base = parents[c][0] if parents[c] else empty_tree
        files = []
        tot_add = tot_present = 0
        changed = name_status("--no-renames", base, c)
        sections = added_lines(git("diff", "--no-renames", "--no-ext-diff", "--no-textconv", "--no-color", "-U0",
                                   base, c, "--"))
        # Same order as the name list; a change of type (T) is shown as a deletion and a creation.
        if len(sections) != sum(2 if st == "T" else 1 for st, _, _ in changed):
            raise PresenceError(f"{c}: {len(sections)} diff sections for {len(changed)} changed files")
        sections = iter(sections)
        for st, path, _ in changed:
            added = next(sections) + (next(sections) if st == "T" else [])
            if st == "D":
                files.append({"path": path, "status": "D"})
                continue
            sig = [l for l in added if significant(l)]
            at_target = {moved_after.get(p, p) for p in history.paths_at_end(c, path)}
            at_target = sorted(p for p in at_target if p.encode("utf-8") in blobs)
            present = 0
            if len(at_target) == 1:
                tl = target_lines(at_target[0])
                present = sum(1 for l in sig if l.strip() in tl)
            tot_add += len(sig)
            tot_present += present
            files.append({"path": path, "status": st, "sig_added": len(sig), "present": present,
                          "exists_at_target": len(at_target) == 1})
            if len(at_target) > 1:
                files[-1]["ambiguous"] = at_target
                ambiguous = True
        rec.update({"files": files, "sig_added": tot_add, "present": tot_present,
                    "fraction": round(tot_present / tot_add, 3) if tot_add else None})
    return rows, ambiguous


def main(argv):
    if len(argv) != 5:
        print("usage: presence.py <repo> <from> <to> <target_ref>", file=sys.stderr)
        return 2
    try:
        rows, ambiguous = measure(*argv[1:5])
    except PresenceError as e:
        print(f"presence failed: {e}", file=sys.stderr)
        return 2
    except subprocess.CalledProcessError as e:
        print(f"presence failed: {e.cmd[3:]} exit {e.returncode}: {e.stderr.decode('utf-8', 'replace').strip()}",
              file=sys.stderr)
        return 2
    sys.stdout.reconfigure(newline="\n")
    for rec in rows:
        print(json.dumps(rec))
    return 1 if ambiguous else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
