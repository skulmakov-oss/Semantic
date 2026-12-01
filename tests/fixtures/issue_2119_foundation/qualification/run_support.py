"""Bounded, artifact-identity-bound qualification commands with exact raw receipts."""
from hashlib import file_digest
import json
import subprocess
import time

STEP_LIMIT = 200_000_000
CALL_LIMIT = 2_000_000


def digest(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value,ensure_ascii=False,indent=2)+"\n","utf-8",newline="\n")


def capture(folder, name, argv, *, timeout=60, stdin=None):
    args = [str(x) for x in argv]
    start = time.monotonic()
    try:
        if stdin is None:
            out = subprocess.run(args,cwd=folder,stdin=subprocess.DEVNULL,capture_output=True,timeout=timeout)
        else:
            out = subprocess.run(args,cwd=folder,input=stdin,capture_output=True,timeout=timeout)
        code, stdout, stderr = out.returncode, out.stdout, out.stderr
    except subprocess.TimeoutExpired as exc:
        code,stdout,stderr = None,exc.stdout or b"",exc.stderr or b""
    elapsed = round(time.monotonic()-start,5)
    (folder/(name+".stdout")).write_bytes(stdout)
    (folder/(name+".stderr")).write_bytes(stderr)
    row = {"argv":args,"cwd":str(folder),"exit":code,"timeout_s":timeout,"elapsed_s":elapsed,
           "stdout_bytes":len(stdout),"stderr_bytes":len(stderr)}
    write_json(folder/(name+".json"),row)
    return row,stdout,stderr


def build(smc, folder, source="case.sm"):
    artifact = folder/"case.smc"
    stages={}
    for stage,args in (("check",[source]),("compile",[source,"-o",artifact.name]),("verify",[artifact.name])):
        info,_,_ = capture(folder,stage,[smc,stage,*args])
        stages[stage] = info["exit"]
        if info["exit"]!=0:
            return stages,None
    sha = digest(artifact)
    return stages,sha


def execute(smc, folder, sha, name, *args, steps=STEP_LIMIT, calls=CALL_LIMIT):
    artifact = folder/"case.smc"
    assert digest(artifact)==sha
    root = folder/"root"
    root.mkdir(exist_ok=True)
    row,stdout,stderr = capture(folder,name,[smc,"run-smc",artifact.name,"--expect-sha256","sha256:"+sha,
             "--profile","cli-read-only","--root",root.name,"--envelope","trusted-compiler",
             "--max-steps",steps,"--max-calls",calls,"--metrics","json","--",*args],timeout=180)
    assert digest(artifact)==sha
    meter=next((json.loads(line) for line in stderr.decode("utf-8",errors="replace").splitlines()
                if line.startswith('{"schema":"semantic.run.metrics/')),None)
    return {**row,"metrics":meter},stdout,stderr
