"""Build the blinded scoring packet for the SAPA B08 rerun (PROTOCOL.md section 8).

Usage: python3 -I make_packet.py <repo_root> <run_dir_name> <out_dir>
Writes PACKET.md (for scorers) and KEY.json (withheld until both sheets are in).
"""
import json
import random
import re
import sys
from pathlib import Path

BUGS = [
    "B08_bug1_quad_bool_coercion",
    "B08_bug2_missing_enum_arm",
    "B08_bug3_oob_index",
    "B08_bug4_type_mismatch_call",
]
LANGS = [("semantic", ".sm"), ("rust", ".rs"), ("python", ".py")]
OLD_PREFIX = re.compile(r"D:[/\\]+Semantic_Research[/\\]+SAPA_DAIX_20261210[/\\]+results[/\\]+probes[/\\]+daix[/\\]+B08[/\\]+")
TMP_PREFIX = re.compile(r"/tmp/sapa_b08_[A-Za-z0-9_]+/")
BARE = re.compile(r"(?<![/\w<>])(B08_bug\d_[a-z_]+\.(?:sm|rs|py|smc))")


def redact(text: str) -> str:
    text = OLD_PREFIX.sub("<src>/", text)
    text = TMP_PREFIX.sub("<src>/", text)
    text = BARE.sub(r"<src>/\1", text)
    return text


def src_path(repo, bid, ext):
    if ext == ".sm":
        return repo / "tests/fixtures/sapa_daix/daix/B08" / (bid + ext)
    return repo / "tests/fixtures/sapa_b08/original/B08" / (bid + ext)


def numbered(p: Path) -> str:
    lines = p.read_bytes().decode("utf-8").replace("\r\n", "\n").rstrip("\n").split("\n")
    return "\n".join(f"{i + 1:>2} | {l}" for i, l in enumerate(lines))


def old_stages(rec, lang):
    if lang == "semantic":
        st = [("check", rec["semantic_check"])]
        if rec["semantic_check"]["exit"] == 0:
            run = rec["semantic_run"]
            st.append(("compile", {"exit": 0 if run is not None else None, "stdout": "", "stderr": ""}))
            if run is not None:
                st.append(("run", run))
        return st
    if lang == "rust":
        st = [("compile", rec["rust_compile"])]
        if rec["rust_compile"]["exit"] == 0:
            st.append(("run", rec["rust_run"]))
        return st
    return [("run", rec["python_run"])]


def new_stages(manifest, run_dir, bid, lang):
    st = []
    for r in manifest["runs"]:
        if r["bug"] == bid and r["language"] == lang:
            st.append((r["stage"], {
                "exit": r["exit"],
                "stdout": (run_dir / r["stdout_file"]).read_bytes().decode("utf-8", "replace"),
                "stderr": (run_dir / r["stderr_file"]).read_bytes().decode("utf-8", "replace"),
            }))
    return st


def render(stages):
    out = []
    diag = None
    for name, s in stages:
        out.append(f"- stage `{name}`: exit {s['exit']}")
        if diag is None and s["exit"] != 0:
            diag = (name, s)
    if diag is None:
        diag = stages[-1]
        out.append(f"- all stages exited 0; output of the last stage (`{diag[0]}`) follows")
    else:
        out.append(f"- output of the first failing stage (`{diag[0]}`) follows")
    s = diag[1]
    out.append("\nstdout:\n```text\n" + redact(s.get("stdout") or "") + "\n```")
    out.append("stderr:\n```text\n" + redact(s.get("stderr") or "") + "\n```")
    return "\n".join(out)


def main():
    repo, run_name, out = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
    out.mkdir(parents=True, exist_ok=True)
    run_dir = repo / "tests/fixtures/sapa_b08" / run_name
    manifest = json.loads((run_dir / "MANIFEST.json").read_text(encoding="utf-8"))
    old = json.loads((repo / "tests/fixtures/sapa_b08/original/daix_benchmarks.json")
                     .read_text(encoding="utf-8"))["b08_seeded_bugs"]
    items = []
    for which in ("original", run_name):
        for bi, bid in enumerate(BUGS):
            for lang, ext in LANGS:
                st = old_stages(old[bid], lang) if which == "original" else new_stages(manifest, run_dir, bid, lang)
                items.append({"run": which, "bug": bi + 1, "bid": bid, "language": lang, "ext": ext, "stages": st})
    rng = random.Random(20262141)
    rng.shuffle(items)
    key = {}
    parts = ["# B08 scoring packet\n",
             "Score every item with `SCORING_RULES.md` only. Paths in outputs are shown as `<src>/`. "
             "Only the output of the first stage that exits non-zero is shown, or, if every stage "
             "exits 0, the output of the last stage. Line numbers in the programs are the ones "
             "the rules refer to.\n"]
    for n, it in enumerate(items, 1):
        iid = f"I{n:02d}"
        key[iid] = {"run": it["run"], "bug": it["bug"], "language": it["language"]}
        parts.append(f"\n## {iid}: bug {it['bug']}, {it['language']}\n")
        parts.append("Program:\n```text\n" + numbered(src_path(repo, it["bid"], it["ext"])) + "\n```\n")
        parts.append(render(it["stages"]))
    (out / "PACKET.md").write_text("\n".join(parts) + "\n", encoding="utf-8")
    (out / "KEY.json").write_text(json.dumps(key, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
