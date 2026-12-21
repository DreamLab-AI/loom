# Muse Glimmer 1.5 30B Uncensored on 2x RTX 6000 Ada (2026-12-21)

On 21 December the HP's two Quadro RTX 6000 cards (Turing sm_75, 24 GB) were replaced with two
RTX 6000 Ada Generation cards (sm_89, 48 GB, no NVLink). Qwen4-35B-A3B-Uncensored was retired on
this host. Loom now serves Muse Glimmer 1.5 30B Uncensored (AtomicChat Q8_0) on GPU 1 only, which
leaves GPU 0 to X and the VR headset. Since that day it has run as the stratum sidecar
`stratum-loom`; see `deploy/gcpu/` in the Stratum repository.

## Runtime

- The image is `loom-model:llamacpp-muse-5617839-sm89`: llama.cpp master 18e1bd7 plus PRs #35191
  and #35302, built with `CUDA_ARCH=89` (see `model/Dockerfile`, which now takes the build
  argument).
- Qwen4's `loom-model:llamacpp-v1.1.1` was an sm_75 build, which ran on Ada only through PTX JIT.
  Rebuilt for sm_89 it prefilled 29K tokens at 8,142 tok/s, against 4,130 before. Decode stayed
  the same, at about 141 tok/s.

## Measurements (llama.cpp, Q8_0, 262K f16 KV, one slot)

| Configuration | VRAM | Decode | Notes |
|---|---|---|---|
| Layer split across both cards | ~20 GB per card | 29.5 tok/s | 8K prefill 4,565 tok/s |
| GPU 1 only, no speculative decoding | 36.9 GB (with vision) | 29.0 tok/s | 8K prefill 2,339 tok/s |
| **GPU 1, vision + DFlash-2 n=8 (deployed)** | 39.3 GB | 125–148 tok/s on code, tools and vision; ~60 on prose | No server errors |

The Turing figure for no speculative decoding was 19.7 tok/s. Decode is the same on one card as on
two, so a layer split only buys prefill speed. `llama-bench-split-vs-single.md` has the bench, and
`optionC-summary.md` has the per-request server results.

**Vision with DFlash.** The serve script refuses this combination (it was broken upstream in
August). On this build every image request, every image-then-text turn and the 64K recall gave
output identical to a run without speculative decoding. The temperature-0 code request matched in
its reasoning and drifted slightly in its content. Prose loses the most: DFlash's prose reasoning
ran far longer (3,851 against 756 characters).

**Function.** All of these passed: a tool call, thinking off (via #35191), reasoning effort high,
vision, the refusal probe (it answers), and a 64K-token prefill with correct recall.

## Published intelligence (Artificial Analysis, both at xhigh)

| | Muse Glimmer 1.5 | Qwen4 35B A3B |
|---|---|---|
| Intelligence Index v5.1 | **31** | 24 |
| Terminal-Bench 4.1 | **34.8%** | 21.2% |
| AutomationBench-AA v1.5 | **54.7%** | 49.1% |
| FrontierCode-AA 2.0 | **26.2%** | 16.1% |
| CritPt v2 Hard | **38.5%** | 13.5% |
| HLE-Diamond | **24.7%** | 11.1% |
| MMMU-Pro | **80%** | 76% |
| AA-Omniscience accuracy | **20.9%** | 18.9% |
| AA-Omniscience non-hallucination | 66.1% | **79.6%** |
| Output tokens per index task | **74.5k** | 279k |

These are scores for the vendors' base models. The uncensored edit's card reports MMLU at 90.6%
against the original's 89.8% (500 questions, not significant) and a KLD of 0.0077. Loom's own
suites (hard, bullshit, head-to-head, agentic uplift) were last run in August, on Glimmer 1.0, and
have not been rerun for either 1.5 or Qwen4.

## Files

- `muse-trial.sh`: the trial harness. Its `KEEP_LOOM=1` mode runs beside a live loom-model, and its
  server phase was fixed for Python 3.14 and for 64K request bodies.
- `optionC.sh`, `summarise-resp.py`: the vision + DFlash test on GPU 1.
