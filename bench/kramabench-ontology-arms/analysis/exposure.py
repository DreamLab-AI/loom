"""Exposure accounting (copy-ceiling counts) for the Loom arm: is the gold answer string present in the injected scaffold?
x = exposed (gold answer appears in the scaffold text), y = recovered (task scored 1)."""
import glob, json, re, sys
W, RUN, EXCL = sys.argv[1], sys.argv[2], set(sys.argv[3:])
gold = {}
for f in glob.glob(f"{W}/*.json"):
    for t in json.load(open(f)):
        gold[t["id"]] = t.get("answer")
score = {}
for f in sorted(glob.glob(f"{RUN}/evaluation/*/scores.jsonl")):
    for l in open(f):
        d = json.loads(l); score[d["task_id"]] = (float(d["score"] or 0), d["workload"])
def norm(s): return re.sub(r"\s+", " ", str(s).lower()).strip()
def forms(a):
    out = set()
    items = a if isinstance(a, list) else [a]
    for i in items:
        s = norm(i)
        if isinstance(i, bool) or len(s) < 3:   # too short to be evidence of copying
            continue
        out.add(s)
        if isinstance(i, float): out.add(norm(round(i, 2))); out.add(norm(int(i))) if abs(i) >= 100 else None
    return out
n = {"11": 0, "10": 0, "01": 0, "00": 0}; engaged = 0; short = 0; hits = []
for t, (s, lake) in sorted(score.items()):
    if lake in EXCL: continue
    try: c = json.load(open(f"{RUN}/tasks/{t}/context.json"))
    except FileNotFoundError: c = {}
    ctx = norm(c.get("context") or ""); engaged += bool(c.get("engaged"))
    fs = forms(gold.get(t)); short += not fs
    x = any(f in ctx for f in fs) if ctx else False
    if x: hits.append((t, gold.get(t)))
    n[f"{int(x)}{int(s == 1)}"] += 1
N = sum(n.values())
print(f"tasks {N}  scaffold engaged {engaged}  gold too short to test {short}")
print("n11 exposed+recovered", n["11"], " n10 exposed only", n["10"], " n01 recovered unexposed", n["01"], " n00 neither", n["00"])
print(f"copy ceiling {(n['11']+n['10'])/N:.3f}  pass rate {(n['11']+n['01'])/N:.3f}  beyond-exposure recovery {n['01']/max(n['01']+n['00'],1):.3f}")
print("exposed:", hits)
