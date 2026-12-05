#!/bin/bash
# Build the deployed Qwen4-35B-A3B-Uncensored "Q8-E6-MTP" GGUF from the published Q8_0.
# Q8_0 everywhere, routed experts Q6_K (imatrix), BF16 tensors kept BF16, MTP head embedded.
# Needs: OpenUncensored/Qwen4-35B-A3B-Uncensored-GGUF files Qwen4-35B-A3B-Uncensored-Q8_0.gguf,
#   mtp-Qwen4-35B-A3B-Uncensored-Q8_0.gguf, OpenUncensored_Qwen4-35B-A3B-Uncensored-imatrix.gguf
#   in $DIR, and an image with llama-quantize at llama.cpp 1579b025 or later ($TOOLS).
# CPU only, ~4 min for the quantize, ~1 min for the embed. Peak extra disk: ~100 GB.
set -euo pipefail
DIR="${1:-$HOME/models/qwen4-35B-A3B-uncensored}"
TOOLS="${TOOLS:-loom-tools:llamacpp-v1.1.1}"
HERE="$(cd "$(dirname "$0")" && pwd)"
cd "$DIR"
docker run --rm --gpus all -e CUDA_VISIBLE_DEVICES= -u "$(id -u):$(id -g)" -v "$DIR:/m" \
    --entrypoint /src/build/bin/llama-quantize "$TOOLS" \
    --allow-requantize --imatrix /m/OpenUncensored_Qwen4-35B-A3B-Uncensored-imatrix.gguf \
    --tensor-type hc_=bf16 --tensor-type indexer=bf16 \
    --tensor-type ssm_beta_alpha=bf16 --tensor-type ple_conv1d=bf16 \
    --tensor-type ffn_gate_exps=q6_k --tensor-type ffn_up_exps=q6_k --tensor-type ffn_down_exps=q6_k \
    /m/Qwen4-35B-A3B-Uncensored-Q8_0.gguf /m/Qwen4-35B-A3B-Uncensored-Q8-E6.gguf Q8_0 32
python3 -I "$HERE/gguf_embed_mtp.py" Qwen4-35B-A3B-Uncensored-Q8-E6.gguf \
    mtp-Qwen4-35B-A3B-Uncensored-Q8_0.gguf Qwen4-35B-A3B-Uncensored-Q8-E6-MTP.gguf
rm Qwen4-35B-A3B-Uncensored-Q8-E6.gguf
