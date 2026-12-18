"""Noise floor: repeat runs (q2 vs q1), re-judging (qj vs q1), pooled H1, and the lexical-miss subset."""
import glob, json, random, sys
I = sys.argv[1]; EXCL = {"astronomy"}; DRAWS = 10000; rng = random.Random(20261217)
def load(run):
    s = {}
    for f in sorted(glob.glob(f"{I}/{run}/evaluation/*/scores.jsonl")):
        for l in open(f):
            d = json.loads(l)
            if d["workload"] not in EXCL: s[d["task_id"]] = (float(d["score"] or 0), d["workload"])
    return s
def ci(d, lake):
    by = {}
    for t, v in d.items(): by.setdefault(lake[t], []).append(v)
    n = len(d); b = sorted(sum(sum(rng.choices(v, k=len(v))) for v in by.values()) / n for _ in range(DRAWS))
    return 100 * sum(d.values()) / n, 100 * b[249], 100 * b[9749], sum(x <= 0 for x in b) / DRAWS
def show(name, d, lake):
    m, lo, hi, p = ci(d, lake); v = list(d.values())
    print(f"{name:<44} {m:+6.2f} [{lo:+.2f}, {hi:+.2f}] n={len(v)} up {sum(x>0 for x in v)} down {sum(x<0 for x in v)} p1={p:.4f}")
q1r, q1l, q2r, q2l, qj = (load(x) for x in ("q1-baseline-rules", "q1-loom", "q2-baseline-rules", "q2-loom", "qj-loom"))
T = sorted(q1r); lake = {t: q1r[t][1] for t in T}
for n, s in (("q1 rules", q1r), ("q2 rules", q2r), ("q1 loom", q1l), ("q2 loom", q2l), ("q1 loom re-judged", qj)):
    print(f"{n:<20} score {100*sum(s[t][0] for t in T)/len(T):.1f}")
print("\nRun-to-run (same arm, same prompt)")
show("rules: q2 - q1", {t: q2r[t][0] - q1r[t][0] for t in T}, lake)
show("loom: q2 - q1", {t: q2l[t][0] - q1l[t][0] for t in T}, lake)
print("Judge-to-judge (same answers)")
show("loom: re-judged - original", {t: qj[t][0] - q1l[t][0] for t in T}, lake)
print("\nH1 by run, and pooled over two runs per arm")
show("run 1: loom - rules", {t: q1l[t][0] - q1r[t][0] for t in T}, lake)
show("run 2: loom - rules", {t: q2l[t][0] - q2r[t][0] for t in T}, lake)
show("crossed: q1 loom - q2 rules", {t: q1l[t][0] - q2r[t][0] for t in T}, lake)
show("crossed: q2 loom - q1 rules", {t: q2l[t][0] - q1r[t][0] for t in T}, lake)
show("pooled: mean loom - mean rules", {t: (q1l[t][0] + q2l[t][0]) / 2 - (q1r[t][0] + q2r[t][0]) / 2 for t in T}, lake)
# lexical-miss subset
miss = [t for t in T if not json.load(open(f"{I}/q1-loom/tasks/{t}/context.json")).get("engaged")]
hit = [t for t in T if t not in miss]
print(f"\nLexical engagement: hit {len(hit)}, miss {len(miss)}")
for name, sub in (("hit", hit), ("miss", miss)):
    print(f" {name}: rules {100*sum((q1r[t][0]+q2r[t][0])/2 for t in sub)/len(sub):.1f}  loom {100*sum((q1l[t][0]+q2l[t][0])/2 for t in sub)/len(sub):.1f}")
show("pooled loom - rules, lexical hits only", {t: (q1l[t][0] + q2l[t][0]) / 2 - (q1r[t][0] + q2r[t][0]) / 2 for t in hit}, lake)
show("pooled loom - rules, lexical misses", {t: (q1l[t][0] + q2l[t][0]) / 2 - (q1r[t][0] + q2r[t][0]) / 2 for t in miss}, lake)
sem = load("q1-loom-sem")
fired = [t for t in miss if json.load(open(f"{I}/q1-loom-sem/tasks/{t}/context.json")).get("engaged")]
print(f"semantic fallback fired on {len(fired)} of {len(miss)} misses: {fired}")
show("loom-sem - loom on misses", {t: sem[t][0] - q1l[t][0] for t in miss}, lake)
show("loom-sem - loom on hits (noise)", {t: sem[t][0] - q1l[t][0] for t in hit}, lake)
