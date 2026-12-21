#!/usr/bin/env bash
# Option C test: vision (mmproj) + DFlash-2 in one llama-server, GPU 1 only.
set -uo pipefail
E=$HOME/githubs/engines; O=$E/bench/results-20261221-optionC; P=$E/bench/results-20261221-1415
M=$HOME/models/muse-glimmer-1.5-30B-uncensored
DRAFT=$HOME/models/muse-glimmer-1.5-30B-unsloth/dflash-Muse-Glimmer-1.5-30B-Q4_K_M.gguf
export LD_LIBRARY_PATH=/opt/cuda/lib64 CUDA_VISIBLE_DEVICES=1
REQS="code:$P/req-code-nospec.json prose:$P/req-prose-nospec.json tools:$P/req-tools.json think-off:$P/req-think-off.json effort-high:$P/req-effort-high.json refusal:$P/req-refusal-probe.json vision-red:$O/req-vision-red.json vision-blue:$O/req-vision-blue.json vision-twotone:$O/req-vision-twotone.json image-then-code:$O/req-image-then-code.json code-after-images:$P/req-code-nospec.json long-64k:$P/long.json"
run() { local label=$1; shift
  $E/build-llamacpp/bin/llama-server -m $M/Muse-Glimmer-1.5-30B-Uncensored-Q8_0.gguf --port 8095 -ngl 99 -fa on -c 262144 \
    -ctk f16 -ctv f16 --jinja -np 1 -kvu -ub 1024 -b 4096 --temp 1.0 --top-p 0.95 --top-k 64 \
    --mmproj $M/mmproj-Muse-Glimmer-1.5-30B-Uncensored-BF16.gguf --image-max-tokens 4096 "$@" > $O/server-$label.log 2>&1 &
  local pid=$!
  for i in $(seq 100); do [ "$(curl -s -o /dev/null -w '%{http_code}' localhost:8095/health)" = 200 ] && break; kill -0 $pid 2>/dev/null || { echo "[$label] died"; tail -n 20 $O/server-$label.log; return; }; sleep 3; done
  echo "## $label  VRAM GPU1: $(nvidia-smi -i 1 --query-gpu=memory.used --format=csv,noheader)" | tee -a $O/summary.md
  for r in $REQS; do n=${r%%:*}; f=${r#*:}
    curl -s -m 900 localhost:8095/v1/chat/completions -H 'content-type: application/json' -d @$f > $O/resp-$label-$n.json
    python3 -I $E/bench/summarise-resp.py "$n" $O/resp-$label-$n.json | head -n 2 | tee -a $O/summary.md
  done
  echo "   server log errors: $(grep -ciE 'error|assert|abort' $O/server-$label.log)" | tee -a $O/summary.md
  kill $pid; wait $pid 2>/dev/null; sleep 3
}
run nospec
run dflash8 -md $DRAFT -ngld 99 --spec-type draft-dflash --spec-draft-n-max 8
run dflash4 -md $DRAFT -ngld 99 --spec-type draft-dflash --spec-draft-n-max 4
