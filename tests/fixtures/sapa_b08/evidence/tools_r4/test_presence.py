"""Tests of ../s8_presence/presence.py on synthetic Git repositories (standard library and git only).

Run: python3 -I -m unittest discover -s tests/fixtures/sapa_b08/evidence/tools_r4 -p 'test_*.py' -v

SAPA_TOOLS_DIR names another evidence directory to test instead, for example one that holds the
revisions at e7bf9167. Histories are made with `git fast-import` in a bare repository, so paths that
Windows cannot check out are covered on every platform.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOLS = Path(os.environ.get("SAPA_TOOLS_DIR", HERE.parent)).resolve()
SCRIPT = TOOLS / "s8_presence" / "presence.py"


def text(tag, n=6):
    """n distinct significant lines."""
    return "".join(f"line {i} of the file {tag}\n" for i in range(n))


class Repo:
    def __init__(self):
        self.dir = Path(tempfile.mkdtemp(prefix="presence_repo_"))
        self.git("init", "-q", "--bare", str(self.dir))
        self.marks = 0
        self.stream = []

    def git(self, *a, data=None):
        return subprocess.run(["git", "-C", str(self.dir), *a], input=data, capture_output=True, check=True).stdout

    def commit(self, parents, ops):
        """ops: {path: text or bytes to write, (target,) for a symbolic link, None to delete}. Returns the mark."""
        self.marks += 1
        s = [f"commit refs/heads/c{self.marks}\nmark :{self.marks}\n"
             f"committer T <t@example.invalid> {1700000000 + self.marks * 100} +0000\ndata 2\nc\n".encode()]
        if not parents:
            s.append(b"")
        for key, p in zip(["from"] + ["merge"] * len(parents), parents):
            s.append(f"{key} :{p}\n".encode())
        for path, body in ops.items():
            raw = path if isinstance(path, bytes) else path.encode("utf-8")
            quoted = b'"' + b"".join(b"\\%03o" % c for c in raw) + b'"'
            if body is None:
                s.append(b"D " + quoted + b"\n")
            elif isinstance(body, tuple):
                body = body[0].encode("utf-8")
                s.append(b"M 120000 inline " + quoted + b"\ndata %d\n" % len(body) + body + b"\n")
            else:
                body = body if isinstance(body, bytes) else body.encode("utf-8")
                s.append(b"M 100644 inline " + quoted + b"\ndata %d\n" % len(body) + body + b"\n")
        self.stream.append(b"".join(s) + b"\n")
        return self.marks

    def write(self):
        # protectNTFS off for this one command: nothing is ever checked out of this bare repository.
        self.git("-c", "core.protectNTFS=false", "fast-import", "--quiet", data=b"".join(self.stream))
        self.stream = []

    def presence(self, frm, to, target):
        if self.stream:
            self.write()
        r = subprocess.run([sys.executable, "-I", str(SCRIPT), str(self.dir), *(f"c{m}" for m in (frm, to, target))],
                           capture_output=True, timeout=120)
        return r.returncode, [json.loads(l) for l in r.stdout.splitlines()], r.stderr.decode("utf-8", "replace")

    def close(self):
        def writable(func, path, _):
            os.chmod(path, 0o700)
            func(path)
        shutil.rmtree(self.dir, onexc=writable) if sys.version_info >= (3, 12) else shutil.rmtree(self.dir, True)


class PresenceCase(unittest.TestCase):
    def setUp(self):
        self.repo = Repo()
        self.addCleanup(self.repo.close)
        self.c = self.repo.commit

    def rows(self, frm, to, target, code=0):
        rc, rows, err = self.repo.presence(frm, to, target)
        self.assertEqual((rc, "Traceback" in err), (code, False), err)
        return rows

    def file(self, row, path):
        found = [f for f in row["files"] if f["path"] == path]
        self.assertEqual(len(found), 1, row)
        return found[0]


class AddedLines(PresenceCase):
    def test_added_line_whose_text_starts_with_plus_plus_is_counted(self):
        a = self.c([], {"a.c": "int main(void);\n"})
        b = self.c([a], {"a.c": "int main(void);\n++counter_value;\n++ b/not a header\nplain added line\n"})
        row, = self.rows(a, b, b)
        self.assertEqual((row["sig_added"], row["present"], row["fraction"]), (3, 3, 1.0))

    def test_removed_line_whose_text_starts_with_minus_minus_or_at_is_not_a_header(self):
        a = self.c([], {"a.sql": "-- an old comment line\n@@ -1 +1 @@ looks like a hunk\nkeep this line here\n"})
        b = self.c([a], {"a.sql": "@@ -9,9 +9,9 @@ also looks like one\nkeep this line here\n++ and this new one"})
        row, = self.rows(a, b, b)
        self.assertEqual((row["sig_added"], row["present"]), (2, 2))

    def test_line_absent_at_target_is_not_present(self):
        a = self.c([], {"a.c": "int main(void);\n"})
        b = self.c([a], {"a.c": "int main(void);\n++counter_value;\nplain added line\n"})
        t = self.c([b], {"a.c": "int main(void);\nplain added line\n"})
        row, = self.rows(a, b, t)
        self.assertEqual((row["sig_added"], row["present"], row["fraction"]), (2, 1, 0.5))

    def test_lines_go_to_their_own_file_next_to_empty_binary_and_retyped_files(self):
        a = self.c([], {"b.bin": b"\0one", "c.txt": text("c"), "m.txt": text("m"), "z.txt": text("z", 1)})
        b = self.c([a], {"a.txt": text("a", 2), "b.bin": b"\0two", "c.txt": ("a/long/link/target",), "e.txt": "",
                         "f.txt": "diff --git a/spoof b/spoof\n@@ -1 +1 @@ not a header\n", "m.txt": None,
                         "z.txt": text("z", 4)})
        row, = self.rows(a, b, b)
        self.assertEqual([(f["path"], f["status"], f.get("sig_added"), f.get("present")) for f in row["files"]],
                         [("a.txt", "A", 2, 2), ("b.bin", "M", 0, 0), ("c.txt", "T", 1, 1), ("e.txt", "A", 0, 0),
                          ("f.txt", "A", 2, 2), ("m.txt", "D", None, None), ("z.txt", "M", 3, 3)])

    def test_lines_shorter_than_12_characters_stay_uncounted(self):
        a = self.c([], {"a.c": "x\n"})
        b = self.c([a], {"a.c": "x\n++i;\n"})
        row, = self.rows(a, b, b)
        self.assertEqual((row["sig_added"], row["fraction"]), (0, None))


class RootCommit(PresenceCase):
    def test_root_commit_in_range_is_measured_against_the_empty_tree(self):
        a = self.c([], {"a.txt": text("a")})
        root = self.c([], {"other.txt": text("other", 4)})
        m = self.c([a, root], {"other.txt": text("other", 4)})
        z = self.c([m], {"a.txt": text("a") + "one more added line\n"})
        rows = self.rows(a, z, z)
        self.assertEqual([(r["merge"], r.get("sig_added"), r.get("present")) for r in rows],
                         [(False, 4, 4), (True, None, None), (False, 1, 1)])

    def test_parent_cut_off_by_a_shallow_clone_is_an_error_not_a_root(self):
        a = self.c([], {"a.txt": text("a")})
        b = self.c([a], {"b.txt": text("b")})
        side = self.c([], {"s.txt": text("s")})
        self.repo.write()
        shallow = Repo()
        self.addCleanup(shallow.close)
        shallow.git("fetch", "-q", "--depth", "1", self.repo.dir.as_uri(),
                    *(f"refs/heads/c{m}:refs/heads/c{m}" for m in (b, side)))
        self.assertTrue((shallow.dir / "shallow").is_file())
        rc, rows, err = shallow.presence(side, b, b)
        self.assertEqual((rc, rows, "Traceback" in err), (2, [], False), err)


class Paths(PresenceCase):
    NAMES = ["каталог/файл.txt", "with space/a b.txt", "tab\there.txt", 'quote".txt', "back\\slash.txt",
             "new\nline.txt", "glob[1]*.txt", ":(top)magic.txt", "emoji \U0001f600.txt", "-dash.txt"]

    def test_unusual_paths_are_found_at_the_target(self):
        a = self.c([], {"a.txt": text("a")})
        b = self.c([a], {n: text(repr(n)) for n in self.NAMES})
        row, = self.rows(a, b, b)
        self.assertEqual({f["path"]: (f["sig_added"], f["present"], f["exists_at_target"]) for f in row["files"]},
                         {n: (6, 6, True) for n in self.NAMES})

    def test_unusual_paths_are_followed_through_a_rename(self):
        a = self.c([], {"a.txt": text("a")})
        b = self.c([a], {"старое имя.txt": text("moved")})
        d = self.c([b], {"старое имя.txt": None, "новое\tимя.txt": text("moved")})
        rows = self.rows(a, d, d)
        f = self.file(rows[0], "старое имя.txt")
        self.assertEqual((f["present"], f["exists_at_target"]), (6, True))

    def test_glob_characters_do_not_select_other_files(self):
        a = self.c([], {"a.txt": text("a")})
        b = self.c([a], {"x*.txt": text("star"), "xy.txt": text("other")})
        row, = self.rows(a, b, b)
        self.assertEqual(self.file(row, "x*.txt")["sig_added"], 6)

    def test_path_that_is_not_utf8_is_refused(self):
        a = self.c([], {"a.txt": text("a")})
        b = self.c([a], {b"caf\xe9.txt": text("latin")})
        rc, rows, err = self.repo.presence(a, b, b)
        self.assertEqual((rc, rows, "Traceback" in err), (2, [], False), err)
        self.assertIn("not UTF-8", err)

    def test_directory_at_the_target_is_not_a_file(self):
        a = self.c([], {"a.txt": text("a")})
        b = self.c([a], {"thing": "inner_file.txt\nanother added line\n"})
        t = self.c([b], {"thing": None, "thing/inner_file.txt": text("inner")})
        row, = self.rows(a, b, t)
        f = self.file(row, "thing")
        self.assertEqual((f["present"], f["exists_at_target"]), (0, False))

    def test_unknown_target_is_an_error(self):
        a = self.c([], {"a.txt": text("a")})
        b = self.c([a], {"b.txt": text("b")})
        rc, rows, err = self.repo.presence(a, b, 99)
        self.assertEqual((rc, rows, "Traceback" in err), (2, [], False), err)


class Renames(PresenceCase):
    def start(self):
        z = self.c([], {"base.txt": text("base")})
        return z, self.c([z], {"old.txt": text("first")})

    def test_chain_is_followed_also_past_the_end_of_the_range(self):
        z, a = self.start()
        b = self.c([a], {"old.txt": None, "mid.txt": text("first")})
        d = self.c([b], {"mid.txt": None, "new.txt": text("first")})
        t = self.c([d], {"new.txt": None, "last.txt": text("first")})
        f = self.file(self.rows(z, d, t)[0], "old.txt")
        self.assertEqual((f["present"], f["exists_at_target"]), (6, True))

    def test_second_rename_of_a_recreated_path_does_not_replace_the_first(self):
        z, a = self.start()
        b = self.c([a], {"old.txt": None, "one.txt": text("first")})
        d = self.c([b], {"old.txt": text("second")})
        e = self.c([d], {"old.txt": None, "two.txt": text("second")})
        rows = self.rows(z, e, e)
        self.assertEqual([self.file(rows[i], "old.txt")["present"] for i in (0, 2)], [6, 6])

    def test_recreated_path_is_not_taken_for_the_renamed_file(self):
        z, a = self.start()
        b = self.c([a], {"old.txt": None, "one.txt": text("first")})
        d = self.c([b], {"old.txt": text("first", 3) + text("second", 3)})
        t = self.c([d], {"one.txt": None})
        f = self.file(self.rows(z, d, t)[0], "old.txt")
        self.assertEqual((f["present"], f["exists_at_target"]), (0, False))

    def test_earlier_rename_does_not_apply_to_a_later_file(self):
        z, a = self.start()
        b = self.c([a], {"old.txt": None, "one.txt": text("first")})
        d = self.c([b], {"old.txt": text("first", 3) + text("second", 3)})
        t = self.c([d], {"old.txt": None})
        f = self.file(self.rows(z, d, t)[2], "old.txt")
        self.assertEqual((f["present"], f["exists_at_target"]), (0, False))

    def test_rename_back_and_forth_ends_at_the_original_name(self):
        z, a = self.start()
        b = self.c([a], {"old.txt": None, "one.txt": text("first")})
        d = self.c([b], {"one.txt": None, "old.txt": text("first")})
        rows = self.rows(z, d, d)
        self.assertEqual([self.file(rows[0], "old.txt")["present"], self.file(rows[1], "one.txt")["present"],
                          self.file(rows[2], "old.txt")["present"]], [6, 6, 6])

    def test_deleted_and_recreated_path_is_the_same_file(self):
        z, a = self.start()
        b = self.c([a], {"old.txt": None})
        d = self.c([b], {"old.txt": text("first")})
        f = self.file(self.rows(z, d, d)[0], "old.txt")
        self.assertEqual((f["present"], f["exists_at_target"]), (6, True))

    def parallel(self, merged):
        """old.txt is renamed to one.txt on one branch and to two.txt on the other."""
        z, a = self.start()
        b = self.c([a], {"old.txt": None, "one.txt": text("first")})
        d = self.c([a], {"old.txt": None, "two.txt": text("first")})
        return z, self.c([b, d], merged)

    def test_two_surviving_targets_are_ambiguous_and_count_nothing(self):
        z, m = self.parallel({"two.txt": text("first")})
        f = self.file(self.rows(z, m, m, code=1)[0], "old.txt")
        self.assertEqual((f["present"], f["exists_at_target"], f["ambiguous"]), (0, False, ["one.txt", "two.txt"]))

    def one_survivor(self, merged):
        z, m = self.parallel(merged)
        f = self.file(self.rows(z, m, m)[0], "old.txt")
        self.assertEqual((f["present"], f["exists_at_target"]), (6, True))

    def test_only_the_first_of_two_targets_survives(self):
        self.one_survivor({})

    def test_only_the_second_of_two_targets_survives(self):
        self.one_survivor({"one.txt": None, "two.txt": text("first")})

    def test_rename_on_a_parallel_branch_is_followed_through_the_merge(self):
        z, a = self.start()
        side = self.c([a], {"old.txt": text("first") + "an edit on the side\n"})
        b = self.c([a], {"old.txt": None, "one.txt": text("first")})
        m = self.c([b, side], {"one.txt": text("first") + "an edit on the side\n"})
        rows = self.rows(z, m, m)
        self.assertEqual((rows[1]["sig_added"], rows[1]["present"]), (1, 1))


class Usage(unittest.TestCase):
    def test_wrong_arguments(self):
        r = subprocess.run([sys.executable, "-I", str(SCRIPT), "x"], capture_output=True, timeout=60)
        self.assertEqual((r.returncode, r.stdout, b"Traceback" in r.stderr), (2, b"", False))


if __name__ == "__main__":
    unittest.main()
