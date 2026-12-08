# Qwen4-35B-A3B-Uncensored: best fit for this host (2026-12-05)

Deployed: profile `qwen4-uncensored` (`deploy/compose.model-qwen4-uncensored.yml`), alias
`qwen4-35b-a3b-uncensored-q8e6`, on :8085 (raw) and :8084 (façade). It replaces the base
unsloth UD-Q6_K_XL (profile `qwen4`).

Raw data: `qwen4-sweeps-2026-12-05/` (JSONL per config, harness, KLD logs).

## Host

| Part | Spec | What it means for this model |
|---|---|---|
| GPU | 2x Quadro RTX 6000 (Turing sm_75, 24 GB each), PCIe 3.0 x16, NVLink inactive | 48 GB VRAM total. Layer split only: `-sm row`/`tensor` need NVLink to pay off. |
| CPU | Threadripper PRO 7965WX, 24C/48T Zen 4 (AVX-512, BF16, VNNI), 1 NUMA node | Holds the 21.8 GB n-gram table (a lookup, not a matmul). Expert offload costs a lot (below). |
| RAM | 8x 32 GB DDR5-5200, 8 channels (~330 GB/s peak) | Fast for a CPU, but ~2x slower than GDDR6 per card, and PCIe 3.0 caps transfers at ~13 GB/s. |
| Disk | 952 GB NVMe, btrfs zstd:3 | `du` under-reports GGUF sizes; use `ls -l` / `--apparent-size`. |

## What was deployed and why

The largest published quant is Q8_0: 59.4 GB, of which 37.6 GB must live on the GPUs.
At 400K context with f16 KV, vision and MTP, the two cards have about 30.5 GB for weights
(measured with the base model: 45.9 GB used of 49.1 GB, with ~15 GB of KV, compute and
CUDA overhead). So Q8_0 is ~9 GB too big to run all-GPU.

| Candidate | GPU weights | Result |
|---|---|---|
| Q8_0, 12 expert layers on CPU (`-ot ...exps=CPU`, `-t 24`) | 27.5 GB | Runs. 59.6 / 79.2 tok/s decode, 1181 tok/s prefill: -34% / -26% / -57% vs the deployed all-GPU E6. Rejected. |
| Q8_0 + experts gate/up Q6_K, down Q8_0 ("GU6"), MTP sidecar | 31.7 GB | Does not fit: OOM at load with ub 1024; at ub 512 it loads (24.0 GB on GPU 1) and dies on the first long request. |
| Same, MTP embedded | 31.3 GB | Not tried at 400K: no headroom (see E6 needing `-ts` at 250K). |
| Q8_0 + all routed experts Q6_K ("E6"), MTP sidecar | 29.8 + 2.0 GB | OOM at load: the `-md` sidecar has its own copy of token_embd/output (1.1 GB) and its own compute buffers (1.6-2.3 GB on GPU 1). |
| **E6 with the MTP head embedded ("Q8-E6-MTP")** | **30.7 GB** | **Fits at 409,600 ctx with `-ts 21,19`. Deployed.** |

The deployed file: everything Q8_0 as published; routed experts (`ffn_{gate,up,down}_exps`,
90% of the GPU bytes) requantized to Q6_K with the uploader's imatrix; BF16 tensors kept
BF16 (`hc_*`, `indexer.*`, `ssm_beta_alpha`, `ple_conv1d`); the OpenUncensored MTP sidecar's
`blk.40.*` embedded into the file as unsloth does (`block_count` 41, `nextn_predict_layers`
1), sharing the main embeddings. 50.1 GB. Recipe: `deploy/quant/qwen4-uncensored-smart-quant.sh`
(llama-quantize + `deploy/quant/gguf_embed_mtp.py`).

### Quality: KLD against the Q8_0 (wikitext-2 test, 16x512 tokens, CPU)

| | Mean KLD | Median KLD | 99% KLD | Same top token | PPL ratio vs Q8_0 |
|---|---|---|---|---|---|
| Q8_0 vs itself (control) | 0.000000 | - | 0.00004 | 100.0% | 1.000 |
| **E6 (deployed)** | **0.0249 ± 0.0011** | 0.0083 | 0.271 | 93.7% | **0.9987 ± 0.0048** |
| GU6 | 0.0230 ± 0.0012 | 0.0074 | 0.238 | 94.0% | 1.0049 ± 0.0044 |

The control is exactly zero, so the run is deterministic and the E6 numbers are real.
Perplexity does not change within noise. Keeping `ffn_down_exps` at Q8_0 (GU6) gains only
0.002 KLD for 2.5 GB, which this host does not have. The KLD is above a typical dense-model
Q6_K (~0.005). Two likely causes: requantizing from Q8_0 instead of BF16 (double rounding),
and an MoE router that amplifies small expert errors. A Q6_K-expert build made from the BF16
release (113 GB download) would probably score lower. It has not been tried.

## Speed (llama-server timings; thinking off; deployed sampling; median of 3 x 700 tokens)

| Config | Prose | Technical | pp 10K | pp 100K | Decode at 100K | Decode at 250K | GPU MiB |
|---|---|---|---|---|---|---|---|
| Base Qwen4 UD-Q6_K_XL, best (H0) | 96.1 | 113.8 | 3020 | - | 91.1 | 76.7 | 22168 / 23730 |
| **Uncensored Q8-E6-MTP, deployed (W1)** | **90.8** | **107.1** | **2725** | **1684** | **82.2** | **69.1** | 23688 / 22516 |
| Uncensored Q8-E6-MTP, MTP n=2 (W2) | 78.7 | 112.4 | 2709 | - | 81.4 | - | same |
| Uncensored Q8_0, 12 expert layers on CPU (U5) | 59.6 | 79.2 | 1181 | 905 | 62.0 | (3.0, anomalous) | 21322 / 23806 |

Deployed, at full depth: a 278,612-token prompt prefilled at 875 tok/s, then decoded at
68.4 tok/s. A ~362K context decoded at 64.0 tok/s. No restarts.

The "~120 tok/s" from the first bench (2026-12-04) was the base model with MTP n=2 on the
technical prompt (119.3). The same prompt gives 112.4 with n=2 on the deployed file. n=1
is deployed because prose acceptance at n=2 falls to 34% (78.7 tok/s), and most of this
door's traffic is prose.

## Optimisation guide: every knob tried, on this host

Measured on the base Qwen4 at 409,600 ctx unless noted (`results-base.jsonl`, `results-offload.jsonl`).

| Knob | Effect | Verdict |
|---|---|---|
| KV f16 vs q8_0 | Decode at 100K: 91.1 vs 66.2 (+38%). At 250K: 76.7 vs 44.1 (+74%). +1.5 GB per card. The sparse-attention FA kernel (#28770) only has an f16 path; q8_0 is ggml-org/llama.cpp#33682 (open). | **f16** |
| MTP draft n | n=1 94.8 / 110.9; n=2 86.0 / 116.4; n=3 77.7 / 107.7; n=4 65.4 / 92.3 (prose / technical). Depth >= 2 also has an open crash report, ggml-org/llama.cpp#33673. | **n=1** |
| MTP embedded vs `-md` sidecar | Embedded saves 1.8 GB (shared embeddings, one context). With the sidecar, the uncensored E6 fails to load. | **embed** |
| `-lzm off` (no lazy expert paging) | +0.4 / +2.6 tok/s. All weights are resident, so lazy mode only adds checks. | **on** |
| `-ub 1024 -b 4096` | Prefill +15% at 10K (2982 vs 2586), +10% at 100K; +0.8 / +1.6 GB. | **on** |
| `-t 24` vs default, all-GPU | No change (89.1 / 117.1 vs 90.9 / 117.3). | default |
| `-t 48` with experts on CPU | Halves decode (48.1 vs 80.9 at `-t 24`): SMT siblings fight over the FPUs and memory. | never |
| Expert offload, 8 / 12 / 16 layers to CPU (`-ot`) | Prose decode -16% / -34% / -26%, prefill -50% / -57% / -65% (12 layers: uncensored Q8_0 vs deployed E6; 8 and 16: base model vs H0). PCIe 3.0 and DDR5 can't match GDDR6. | last resort |
| `--moe-cache-mib 3072` with 16 layers offloaded | Prose +19%, technical -8%, decode at depth +15%; mixed. | not used |
| `-ts 21,19` (deployed file) | GPU 1 OOMs prefilling ~250K with the even split; one layer moved to GPU 0 fixes it. | **on** |
| n-gram table (`per_layer_token_embd`) on CPU | 21.8 GB that never needs the GPU: one row lookup per token. | **on** |
| ctx 1,048,576 | OOM (4 GB compute buffer on GPU 0) even with the base model. | 409,600 |
| `-sm row` / tensor parallel | Not run: needs NVLink to beat layer split on PCIe 3.0. | no |

Where to look next:
1. llama.cpp#33682: q8_0 sparse-attention FA would free ~3 GB at 400K. That is enough for
   GU6 or more context.
2. A smart quant made from BF16 rather than Q8_0, for lower KLD at the same size.
3. Reactivating NVLink (bridge present, link inactive) would make `-sm row` worth testing.

## Disk

Deleted to free SSD space, per request (2026-12-05): gemma-4-26B-A4B-ara-abliterated,
gemma-4-31B-it-qat, qwen3.6-35B-A3B-abliterix, qwen3.8-27B, qwen3.8-27B-heretic,
qwen3.8-27B-pi, qwen3-next-80b-a3b-instruct, qwen4-35B-A3B (base). Profiles `heretic`, `pi`
and `qwen4` no longer have weights on this host. Kept: hemmingway-1.5 (default profile),
gpt-oss-safeguard-20b, muse-glimmer-30B, and the uncensored Q8_0 and MTP sidecar (the
source of the smart quant; 58.6 GB, deletable if space is needed). Free space:
362 GB before, 526 GB after.
