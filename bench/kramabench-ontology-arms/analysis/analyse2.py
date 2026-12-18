"""Pre-registered KramaBench analysis: per-backbone arm table, paired bootstrap resampled within lake,
H1 (loom - baseline-rules on Qwen), H2 (interaction with DeepSeek), H3 (ogda - baseline steps/tokens), Holm."""
import glob, json, random, sys

ROOT = sys.argv[1]
EXCL = set(sys.argv[2:])
ARMS = ["baseline", "baseline-rules", "map", "loom", "loom-sem", "advisory", "ogda"]
DRAWS, SEED = 10000, 20261217


def load(prefix):
    S, U = {}, {}
    for a in ARMS:
        for f in sorted(glob.glob(f"{ROOT}/{prefix}-{a}/evaluation/*/scores.jsonl")):
            for line in open(f):
                d = json.loads(line)
                S.setdefault(a, {})[d["task_id"]] = (float(d["score"] or 0), d["metric"], d["workload"])
        for f in glob.glob(f"{ROOT}/{prefix}-{a}/tasks/*/result.json"):
            r = json.load(open(f))
            U.setdefault(a, {})[f.split("/")[-2]] = (r["usage"].get("total_tokens", 0), r.get("steps") or 0, r["status"])
    return S, U


def lake_of(S, t):
    return next(S[a][t][2] for a in S if t in S[a])


def boot(values_by_lake, rng):
    """values_by_lake: {lake: [per-task value]}. Returns sorted bootstrap means, resampling within lake."""
    n = sum(len(v) for v in values_by_lake.values())
    out = []
    for _ in range(DRAWS):
        out.append(sum(sum(rng.choices(v, k=len(v))) for v in values_by_lake.values()) / n)
    return sorted(out)


def summarise(name, per_task, lakes_of, rng, scale=100.0, one_sided=None):
    by = {}
    for t, v in per_task.items():
        by.setdefault(lakes_of[t], []).append(v)
    b = boot(by, rng)
    vals = list(per_task.values())
    mean = sum(vals) / len(vals)
    p = None
    if one_sided == ">":
        p = sum(x <= 0 for x in b) / DRAWS
    elif one_sided == "<":
        p = sum(x >= 0 for x in b) / DRAWS
    wins, losses = sum(v > 0 for v in vals), sum(v < 0 for v in vals)
    line = f"{name:<46} {scale*mean:+9.2f}  95% CI [{scale*b[249]:+.2f}, {scale*b[9749]:+.2f}]  n={len(vals)} up {wins} down {losses}"
    if p is not None:
        line += f"  p(one-sided)={max(p, 1/DRAWS):.4f}"
    print(line)
    return p


def table(prefix, S, U, tasks):
    lakes = sorted({lake_of(S, t) for t in tasks})
    print(f"\n[{prefix}] tasks: {len(tasks)}")
    print(f"{'arm':15}" + "".join(f"{l[:9]:>10}" for l in lakes) + f"{'ALL':>8}{'pass':>7}{'ktok':>7}{'steps':>6}{'noans':>6}")
    for a in ARMS:
        if a not in S or not all(t in S[a] for t in tasks):
            continue
        row = f"{a:15}"
        for l in lakes:
            v = [S[a][t][0] for t in tasks if S[a][t][2] == l]
            row += f"{100*sum(v)/len(v):10.1f}"
        v = [S[a][t][0] for t in tasks]
        u = [U[a][t] for t in tasks if t in U.get(a, {})]
        row += f"{100*sum(v)/len(v):8.1f}{100*sum(x == 1 for x in v)/len(v):7.1f}"
        row += f"{sum(x[0] for x in u)/max(len(u),1)/1000:7.0f}{sum(x[1] for x in u)/max(len(u),1):6.1f}{sum(x[2] != 'answered' for x in u):6d}"
        print(row)


Q, QU = load("q1")
D, DU = load("r1")
rng = random.Random(SEED)
qarms = [a for a in ARMS if a in Q]
qtasks = sorted(t for t in set.intersection(*(set(Q[a]) for a in ("baseline-rules", "loom") if a in Q)) if lake_of(Q, t) not in EXCL)
complete = [a for a in qarms if all(t in Q[a] for t in qtasks)]
print("Qwen arms scored on the full task set:", complete)
lk = {t: lake_of(Q, t) for t in qtasks}
table("Qwen q1", Q, QU, qtasks)
table("DeepSeek r1, same tasks", D, DU, [t for t in qtasks if all(t in D[a] for a in D)])

print("\nConfirmatory")
ps = {}
dq = {t: Q["loom"][t][0] - Q["baseline-rules"][t][0] for t in qtasks}
ps["H1"] = summarise("H1 Qwen loom - baseline-rules (score)", dq, lk, rng, one_sided=">")
dd = {t: D["loom"][t][0] - D["baseline-rules"][t][0] for t in qtasks}
summarise("   DeepSeek loom - baseline-rules, same tasks", dd, lk, rng)
ps["H2"] = summarise("H2 interaction (Qwen gain - DeepSeek gain)", {t: dq[t] - dd[t] for t in qtasks}, lk, rng, one_sided=">")
for name, S_, U_ in (("Qwen", Q, QU), ("DeepSeek", D, DU)):
    if "ogda" in U_ and "baseline" in U_ and all(t in U_["ogda"] and t in U_["baseline"] for t in qtasks):
        ps[f"H3 steps {name}"] = summarise(f"H3 {name} ogda - baseline (steps)", {t: U_["ogda"][t][1] - U_["baseline"][t][1] for t in qtasks}, lk, rng, scale=1, one_sided="<")
        ps[f"H3 ktok {name}"] = summarise(f"H3 {name} ogda - baseline (ktok)", {t: (U_["ogda"][t][0] - U_["baseline"][t][0]) / 1000 for t in qtasks}, lk, rng, scale=1, one_sided="<")
    else:
        print(f"H3 {name}: baseline arm not yet available")
order = sorted(ps, key=lambda k: ps[k])
print("Holm (alpha 0.05, over the tests available):")
ok = True
for i, k in enumerate(order):
    thr = 0.05 / (len(order) - i)
    ok = ok and ps[k] <= thr
    print(f"  {k:<18} p={max(ps[k], 1/DRAWS):.4f}  threshold {thr:.4f}  {'reject' if ok else 'retain'}")

print("\nDescriptive (Qwen)")
for a, b in [("ogda", "loom"), ("ogda", "baseline-rules"), ("loom-sem", "loom"), ("loom-sem", "baseline-rules"), ("loom-sem", "baseline"), ("baseline-rules", "baseline"), ("loom", "baseline"),
             ("ogda", "baseline"), ("map", "baseline-rules"), ("advisory", "map"), ("ogda", "advisory")]:
    if a in complete and b in complete:
        summarise(f"{a} - {b}", {t: Q[a][t][0] - Q[b][t][0] for t in qtasks}, lk, rng)
for a, b in [("ogda", "baseline-rules"), ("loom", "baseline-rules")]:
    if a in complete and b in complete:
        summarise(f"{a} - {b} (steps)", {t: QU[a][t][1] - QU[b][t][1] for t in qtasks}, lk, rng, scale=1)
        summarise(f"{a} - {b} (ktok)", {t: (QU[a][t][0] - QU[b][t][0]) / 1000 for t in qtasks}, lk, rng, scale=1)
print("\nPass-rate contrast (score == 1)")
summarise("Qwen loom - baseline-rules (pass)", {t: (Q["loom"][t][0] == 1) - (Q["baseline-rules"][t][0] == 1) for t in qtasks}, lk, rng)
if "ogda" in complete:
    summarise("Qwen ogda - baseline-rules (pass)", {t: (Q["ogda"][t][0] == 1) - (Q["baseline-rules"][t][0] == 1) for t in qtasks}, lk, rng)
