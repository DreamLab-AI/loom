import json,random,sys,math
S=sys.argv[1]; lakes=sys.argv[2:]
random.seed(20261217)
V={}
for l in lakes:
    V[l]=[[x/ (math.sqrt(sum(y*y for y in e["v"]))) for x in e["v"]] for e in json.load(open(f"{S}/loomrun/{l}/vectors.json"))]
def q(a,p): a=sorted(a); return a[min(len(a)-1,int(p*len(a)))]
pool=[]
for l in lakes:
    sc=[]
    for _ in range(500):
        o=random.choice([x for x in lakes if x!=l])
        a=random.choice(V[l]); b=random.choice(V[o])
        sc.append(max(0.0,min(1.0,sum(x*y for x,y in zip(a,b)))))
    print(l,"median %.4f p95 %.4f p99 %.4f"%(q(sc,.5),q(sc,.95),q(sc,.99)))
    pool+=sc
print("POOLED n=%d median %.4f p95 %.4f p99 %.4f max %.4f"%(len(pool),q(pool,.5),q(pool,.95),q(pool,.99),max(pool)))
