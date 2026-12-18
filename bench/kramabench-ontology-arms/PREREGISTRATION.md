# Pre-registration: ontology use on KramaBench, hosted and sovereign backbones
Written 2026-12-17T10:59:58Z, before any score from the local Qwen run (q1-*) or any loom-sem run was read.
Loom commit: c8863360344cbc1f5d34514f699aed3ceab5d051. OGDA commit: 2b537f5e4b8f5eaa59cddc69b3409ce58b58e17a plus local patches.

## Confirmatory (Holm across these three)
H1. loom - baseline-rules > 0 on Qwen (one-sided), native score, all tasks.
H2. Interaction: (loom - baseline-rules on Qwen) - (same on DeepSeek) > 0.
H3. ogda - baseline on mean steps and mean tokens per task < 0, each backbone.
Bootstrap: paired, resampled within lake, 10,000 draws, seed 20261217.

## Descriptive only
- Every other arm contrast.
- loom-sem vs loom on the lexical-miss subset, fixed as: tasks where the lexical facade returned engaged=false.
  For the four lakes already run: archeology-easy-3 archeology-hard-1 archeology-hard-5 environment-easy-1 environment-easy-3 environment-easy-5 environment-easy-6 environment-hard-18 environment-hard-20 legal-easy-19 wildfire-easy-13 wildfire-easy-3 wildfire-hard-20
  Astronomy and biomedical: same rule, read from the lexical run's context.json.
  On lexical-hit tasks the two arms get the same prompt; their score difference is reported as run-to-run noise.
- Semantic threshold: set without benchmark questions (null distribution of ontology-term vs unrelated-term
  similarity, 99th percentile), or a value recorded in the Loom repo from non-KramaBench data.

## Reported alongside
Pass rate (score == 1) next to partial-credit score; no-answer and budget-stop counts per arm; llm_paraphrase
tasks separately; comparisons within a backbone only; ontology coverage per lake; Loom engagement rate per lake;
one repeat of baseline-rules and loom on Qwen and one re-judging of one arm, to size noise.
Known limits: ontologies were built by the hosted model; the judge is hosted; n=104 detects about 6 points or more;
KramaBench is public; one run per cell apart from the repeats.

## Amendment 2026-12-17T11:07:16Z (before any Qwen task had finished or been scored)
Qwen output cap set to 8,192 tokens per call (the OGDA repo default) instead of 32,768: the first task produced
runaway generations of 20k+ tokens per step (about 6 minutes each on the single local slot). DeepSeek keeps 32,768
because its hidden reasoning needs it. Applies to every Qwen arm equally.

## Amendment 2026-12-17T20:56:38Z (before any Qwen astronomy or biomedical score was read)
Primary analysis set changed from all 104 tasks to the five lakes excluding astronomy (92 tasks). The all-104
analysis is still run and reported beside it as a sensitivity analysis; no data is deleted.
Reasons, both defects of this replication's setup and not of the benchmark: (1) a 600k per-task token cap that is
not in the OGDA repo stops 3 to 7 of the 12 astronomy tasks per arm, so the cell mostly measures the cap;
(2) the astronomy ontology stopped at the construction budget with 38 of 1,538 files mapped individually.
Disclosure: DeepSeek astronomy scores had been seen when this was written (baseline 58.3; rules, map, loom and
advisory 33.3; loom-sem and ogda 41.7), so the exclusion removes a lake where ontology arms scored below the plain
baseline on DeepSeek. One Qwen arm (baseline-rules) had run astronomy, 7 of 12 stopped at the cap; unscored.
