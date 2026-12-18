# Ontology use on KramaBench: hosted and local backbones (2026-12-17/18)

Replication of the OGDA harness (arXiv 2611.12114, repo commit 2b537f5 plus local patches) on KramaBench
(104 tasks, 6 lakes) with the public native scorer, adding Ontology Loom arms (Loom commit c886336).
Pre-registration with three dated amendments: [`bench/kramabench-ontology-arms/PREREGISTRATION.md`](../../../bench/kramabench-ontology-arms/PREREGISTRATION.md).
Every figure below is mapped to its script and archive in [`MANIFEST.md`](MANIFEST.md).

## What is here
| Path (from the repo root) | Contents |
|---|---|
| `bench/kramabench-ontology-arms/PREREGISTRATION.md` | Hypotheses, analysis plan and three dated amendments (sha256 5e9ff4ec...) |
| `bench/kramabench-ontology-arms/analysis/analyse2.py` | Arm tables, confirmatory tests, Holm, descriptive contrasts |
| `bench/kramabench-ontology-arms/analysis/noise.py` | Repeat runs, re-judging, pooled H1, lexical-miss subset |
| `bench/kramabench-ontology-arms/analysis/exposure.py` | Copy-ceiling exposure counts for the Loom arm |
| `uplift-results/kramabench-ontology-arms/ogda-derived/ogda-local.patch` | Our changes to the OGDA repo at the commit in `bench/kramabench-ontology-arms/harness/OGDA_COMMIT` (arms, Loom scaffold call) |
| `bench/kramabench-ontology-arms/harness/loom_index.py` | Converter from an OGDA ontology to a Loom scaffold index and prose index |
| `uplift-results/kramabench-ontology-arms/ogda-derived/config*.yaml`, `qwen-local.yaml` | Model configuration for both backbones (keys are read from the environment) |
| `bench/kramabench-ontology-arms/harness/*.sh`, `loomrun/` beside them | Run scripts as executed; they carry the session's absolute paths and are a record, not portable |
| `bench/kramabench-ontology-arms/harness/loom-semantic/` | Small Rust tool that built the semantic-fallback index |
| `uplift-results/kramabench-ontology-arms/inference-results.tar.xz` | Per-task results, scores, predictions and injected scaffolds for every run (2.1 MB) |
| `uplift-results/kramabench-ontology-arms/ontologies.tar.xz` | The six built ontologies, without the copied lake data (0.5 MB) |
| `uplift-results/kramabench-ontology-arms/inference-logs.tar.xz` | Agent and judge logs for every task (17 MB) |

Run prefixes: `r1-` DeepSeek, `q1-` local Qwen, `q2-` Qwen repeat, `qj-loom` the `q1-loom` answers judged again.
`uplift-results/` is gitignored in this repo; the archives are on disk only until force-added.
Construction logs (about 700 MB with lake copies) and the benchmark data are not included; KramaBench is public.

## Reproducing the figures
```
# from the repo root
mkdir x && tar -xJf uplift-results/kramabench-ontology-arms/inference-results.tar.xz -C x
A=bench/kramabench-ontology-arms/analysis
python3 $A/analyse2.py x/inference astronomy    # primary, five lakes
python3 $A/analyse2.py x/inference              # all 104
python3 $A/noise.py x/inference
python3 $A/exposure.py <KramaBench>/workload x/inference/q1-loom astronomy
```

## Setup
- Backbones: DeepSeek V4.1-Flash-1214 (hosted, thinking on, temp 0); `qwen4-35b-a3b-uncensored-q8e6`, a community fine-tune of a
  mixture-of-experts Qwen (local llama.cpp, one slot,
  8,192 output cap). Judge: DeepSeek for both. Ontologies: built once by DeepSeek, reused by both backbones.
- Arms: baseline; baseline + data rules; LAKE MAP injected; Loom lexical scaffold; Loom + semantic fallback;
  ontology tools ungated (advisory); OGDA gated tools.
- Per-task cap of 600k tokens (mine, not the repo's). Primary set: five lakes without astronomy (92 tasks),
  by amendment made before any Qwen astronomy score was read; all 104 reported as sensitivity.
- Statistics: paired bootstrap resampled within lake, 10,000 draws, seed 20261217; Holm over the confirmatory tests.

## Scores (%), five lakes, n=92
| Arm | Qwen score | Qwen ktok | Qwen steps | DeepSeek score | DeepSeek ktok | DeepSeek steps |
|---|---|---|---|---|---|---|
| baseline | 68.0 | 85 | 10.2 | 72.1 | 120 | 9.8 |
| baseline + rules | 63.8 (repeat 69.2) | 102 | 10.4 | 71.8 | 153 | 9.8 |
| map | 64.8 | 96 | 8.7 | 73.6 | 133 | 8.6 |
| Loom | 70.7 (repeat 72.2) | 128 | 9.2 | 76.2 | 131 | 9.4 |
| Loom + semantic | 69.0 | 104 | 9.1 | 75.7 | 118 | 9.3 |
| tools, ungated | 65.1 | 63 | 5.1 | 74.0 | 126 | 7.2 |
| OGDA gated | 68.7 | 66 | 5.0 | 72.9 | 116 | 6.4 |

All 104 (Qwen / DeepSeek): baseline 65.0 / 70.5; rules 60.2 / 67.4; map 60.6 / 69.0; Loom 67.4 / 71.2;
Loom+semantic 64.9 / 71.8; ungated 64.4 / 69.3; OGDA 65.5 / 69.3. Paper: plain 56.4, OGDA 73.0, ungated 60.9.

## Confirmatory tests (five lakes; all-104 in brackets)
- H3 OGDA - baseline, steps: Qwen -5.2 [-6.4, -4.0] (all: -4.9); DeepSeek -3.3 [-4.6, -2.1] (all: -3.1). Confirmed.
- H3 OGDA - baseline, tokens: Qwen -19k [-35k, -3k], p=0.009, confirmed (all: -21k, p=0.012);
  DeepSeek -4k [-31k, +23k], not confirmed. H3 as registered (both measures, each backbone) is therefore
  partially confirmed: three of four sub-tests.
- H1 Loom - rules on Qwen: +7.0 [-0.8, +15.2], p=0.041 (all: +7.1, p=0.044). Not significant after Holm.
- H2 interaction Qwen gain - DeepSeek gain: +2.6 [-7.1, +12.0], p=0.30. Not confirmed.
- Holm was applied over six tests (H1, H2, four H3 sub-tests). Under any family of two or more, H1 needs
  p <= 0.025 at best and fails. p values are bootstrap shares of draws at or below zero, not null tests.

## Noise
- Repeat of the same arm on Qwen: rules +5.5 points (9 tasks up, 4 down); Loom +1.5 (6 up, 4 down).
  Run-to-run movement is as large as the H1 effect. The repeats also failed less often (no-answer: rules 3 -> 0,
  Loom 6 -> 1), so this is not purely random variation; the cause is not identified.
- H1 on the repeat: +3.0 [-3.7, +10.0]. Crossed pairings: q1 Loom - q2 rules +1.5 [-6.0, +9.5]; q2 Loom - q1
  rules +8.5 [+1.8, +15.7]. Pooled over two runs per arm: +5.0 [-0.9, +11.2], p=0.052.
- Re-judging the same Loom answers: scores unchanged on all 92 tasks. The judge decides the score on only the
  9 llm_paraphrase tasks (66 success, 11 f1, 6 rae are deterministic); its code sub-verdicts flipped on 24 of 86.
- Identical-prompt arms (Loom vs Loom + semantic on the 78 tasks where the lexical scaffold fired): scores
  differ on 6 of 78 on DeepSeek and 12 of 78 on Qwen.

## Descriptive
- OGDA - baseline accuracy: Qwen +0.7 [-8.3, +9.6]; DeepSeek +0.8. No accuracy effect either way.
- Gated - ungated on Qwen: +3.5 [-2.2, +9.8] (all 104: +1.2); DeepSeek -1.1 (all 104: 0.0). Paper's main ablation not reproduced.
- Rules block: -4.3 on Qwen run 1, -0.3 on DeepSeek (five lakes); with the repeat, not distinguishable from noise.
- Lexical engagement: Loom scaffold fired on 78 of 92. Pooled Loom - rules on hits +6.1 [-0.0, +12.8];
  on the 14 misses -1.2 [-19.1, +13.1]. The gain sits where the scaffold injected something.
- Semantic fallback (threshold 0.723): fired on 4 of 14 misses, changed one score (down).
- Exposure (copy-ceiling counts, Loom arm, 92 tasks): gold answer present in scaffold on 4 tasks (4.3%);
  recovery on unexposed tasks 67% Qwen, 72% DeepSeek.
- Astronomy: 3 to 7 of 12 tasks per arm stop at the 600k cap on both backbones.
- Ungated tools cut Qwen steps as much as gated (5.1 vs 5.0): the saving comes from having the tools, not the gate.
- Pass rate (score = 1), Qwen: baseline 64.1, rules 62.0, map 62.0, Loom 67.4, Loom+semantic 65.2, ungated 63.0,
  OGDA 67.4. No-answer counts: 3, 3, 2, 6, 4, 2, 3.
- llm_paraphrase tasks (9) vs the rest (83): Qwen baseline 66.7 / 68.1, rules 66.7 / 63.4, Loom 77.8 / 70.0,
  OGDA 77.8 / 67.7; DeepSeek baseline 77.8 / 71.5, rules 77.8 / 71.2, Loom 88.9 / 74.8, OGDA 77.8 / 72.4.
- Loom engagement per lake: archeology 9/12, biomedical 8/9, environment 14/20, legal 29/30, wildfire 18/21
  (astronomy 12/12). Ontology coverage: archeology 7 tables, environment 37, legal 145 (converged); wildfire 20
  (unresolved); biomedical all 8 files (stopped at max passes); astronomy 38 of 1,538 files mapped (budget).

## Conclusions
1. Ontology tools (gated or not) cut agent steps by about half on the local model and a third on the hosted one,
   with a token saving on the local model only and no measurable accuracy change. A step is one agent turn; a
   tool call and a code cell are not necessarily equal work, so tokens are the firmer cost measure.
2. The Loom scaffold's accuracy gain over a rules-only prompt is not established. Same-run and pooled estimates
   are +3 to +7, crossed pairings +1.5 and +8.5, and the 14 tasks where the scaffold stayed silent -1.2. It fails
   the corrected test and is the same size as run-to-run movement.
3. The paper's accuracy gap (56.4 to 73.0, all 104) is not reproduced with these backbones: on all 104 the plain
   baselines score 65.0 (Qwen) and 70.5 (DeepSeek), and OGDA 65.5 and 69.3.
4. No evidence that the local model benefits more than the hosted one.

## Licence note (checked 2026-12-18)
Neither upstream grants a licence. `HKUST-KnowComp/OGDA` and `mitdbg/Kramabench` have no licence file and GitHub
reports none for either, so both are all rights reserved by default; KramaBench's README asks only for citation.
Consequences for this evidence:
- Files that copy or modify OGDA code (`ogda-local.patch`, the two `config*.yaml`, `qwen-local.yaml`) are kept in
  `uplift-results/kramabench-ontology-arms/ogda-derived/`, which is gitignored. Do not commit or publish them.
- The ontologies and logs contain values derived from KramaBench data and stay in the same gitignored directory.
  The results archive holds task ids, scores, model answers and the code the agents wrote; treat it the same way
  until the authors grant terms.
- This report, the pre-registration, the analysis scripts, `loom_index.py`, the run scripts and `loom-semantic/`
  are our own work and can be committed.
To publish the rest, ask the OGDA and KramaBench authors for a licence.

## Limits
Ontologies built by the hosted model, not sovereign; hosted judge; one run per cell apart from two repeats;
the H1 standard error is about 4 points, so 80% power needs a true effect of about 10 points (12 under Holm);
repeat runs differ by up to 5.5 points; public benchmark; 600k cap; astronomy ontology
incomplete; 14 of 92 gold answers are too short to test for exposure and count as unexposed; Loom index built by a scratch converter from table schemas, not a curated corpus; primary set
amended after DeepSeek astronomy scores were seen (disclosed in the amendment).

## Queued, not done
Qwen-built ontology for one lake; astronomy uncapped with a finished ontology; third backbone (low-knowledge
agentic model) under a fresh registration; Loom engineering list (memory key
loom-engineering-queue-kramabench-2026-12-17), with a ground-style tool surface now first.
