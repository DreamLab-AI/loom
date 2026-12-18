# Manifest: KramaBench ontology arms

Each figure in `README.md` maps to a script under `bench/kramabench-ontology-arms/analysis/` and to members of
`uplift-results/kramabench-ontology-arms/inference-results.tar.xz` (extracted as `x/inference`).

| README section | Script and arguments | Archive members read |
|---|---|---|
| Scores, five lakes; confirmatory tests; descriptive contrasts; pass rates; no-answer counts | `analyse2.py x/inference astronomy` | `{r1,q1}-<arm>/evaluation/*/scores.jsonl`, `{r1,q1}-<arm>/tasks/*/result.json` |
| All-104 scores and bracketed sensitivity figures | `analyse2.py x/inference` | same |
| Noise: repeats, crossed pairings, pooled H1 | `noise.py x/inference` | `q1-`, `q2-` `baseline-rules` and `loom` scores |
| Noise: re-judging | `noise.py x/inference` | `qj-loom/evaluation/*/scores.jsonl` against `q1-loom` |
| Lexical engagement, hit and miss subsets, semantic fallback firing | `noise.py x/inference` | `q1-loom/tasks/*/context.json`, `q1-loom-sem/tasks/*/context.json` |
| Exposure counts | `exposure.py <KramaBench>/workload x/inference/{q1,r1}-loom astronomy` | `tasks/*/context.json`, scores; gold answers from the public KramaBench workload files |
| Ontology coverage per lake | read from `ontologies.tar.xz`: `construction/onto1/<lake>/summary.json` | |
| Judge sub-verdict flips (24 of 86), metric mix (66/11/6/9) | `scores.jsonl` fields `metrics.llm_code_eval` and `metric`; computed ad hoc by the reviewing agent, no script kept | |
| Identical-prompt flips (6 of 78, 12 of 78), paraphrase split, engagement per lake | computed ad hoc from `scores.jsonl` and `context.json`; no script kept | |

Checksums (sha256):
- `inference-results.tar.xz` 8849d335f54afdf030b1115d04be79d2c97f5687e27228f98ddaff614ea0d0f1
- `ontologies.tar.xz` 22694f38ed32dd6c77a085961bf8bd75cde0d61f438766bba0e89a5994b844eb
- `inference-logs.tar.xz` a5882bf2476fd859acca98935636de30326fdac3f41df04096710a98bdad3464
- `uplift-results/kramabench-ontology-arms/ogda-derived/ogda-local.patch` bb4001972125e5332237c276d2fb1c52b5fa9bafe9126d35e7913ae3bdd9aa17
- `PREREGISTRATION.md` 5e9ff4ec47186faaa4ca1e18bdd5d095db75e49db17271baaa04b0e0d3122e64

Not released: construction logs, the copied lake files, and scripts for the two ad hoc rows above.
