#!/usr/bin/env bash
# Muse Glimmer 1.5 30B Uncensored trial on 2x RTX 6000 Ada 48 GB (sm_89, no NVLink;
# was 2x Quadro RTX 6000 Turing until 2026-12-21 - Turing script: muse-trial.sh.bak-turing).
# Stops loom-model (Qwen4) for the window and ALWAYS restarts it on exit, unless
# KEEP_LOOM=1: then Muse runs beside Qwen4 in the spare VRAM (~27 + 29 GB free) and the
# daily driver stays up (numbers are only clean while Qwen4 is idle).
#   bench/muse-trial.sh bench    llama-bench: llama.cpp vs ik_llama.cpp, split modes
#   bench/muse-trial.sh server   llama-server checks: decode no-spec vs DFlash-2, tools,
#                                thinking off, vision, refusal probe, 64K prefill
set -uo pipefail
E="$HOME/githubs/engines"
M="$HOME/models/muse-glimmer-1.5-30B-uncensored"
Q8="$M/Muse-Glimmer-1.5-30B-Uncensored-Q8_0.gguf"
MMPROJ="$M/mmproj-Muse-Glimmer-1.5-30B-Uncensored-BF16.gguf"
DRAFT="$HOME/models/muse-glimmer-1.5-30B-unsloth/dflash-Muse-Glimmer-1.5-30B-Q4_K_M.gguf"
OUT="$E/bench/results-$(date +%Y%m%d-%H%M)"
mkdir -p "$OUT"
PORT=8095
export LD_LIBRARY_PATH=/opt/cuda/lib64

restore() {
    pkill -f "llama-server.*--port $PORT" 2>/dev/null; sleep 2
    echo "== restoring loom-model (Qwen4)"; docker start loom-model >/dev/null
    for i in $(seq 1 120); do
        [[ "$(curl -s -m 3 -o /dev/null -w '%{http_code}' localhost:8085/health)" == 200 ]] && { echo "loom-model healthy after $((i*5))s"; return; }
        sleep 5
    done
    echo "WARNING: loom-model not healthy after 600s" >&2
}

window_open() {
    if [[ "${KEEP_LOOM:-0}" == 1 ]]; then echo "== KEEP_LOOM=1: loom-model stays up"; return; fi
    local busy
    busy=$(curl -s -m 5 localhost:8085/metrics | awk '/^llamacpp:requests_processing /{print $2}')
    [[ "${busy:-0}" == "0" ]] || { echo "loom-model busy ($busy in flight) - aborting" >&2; exit 1; }
    echo "== stopping loom-model for the trial window"; docker stop -t 30 loom-model >/dev/null
    trap restore EXIT
}

bench() {
    window_open
    local common=(-m "$Q8" -ngl 99 -fa 1 -p 512,8192 -n 128 -r 3 -o md)
    echo "### llama.cpp patched master, -sm layer" | tee "$OUT/bench.md"
    "$E/build-llamacpp/bin/llama-bench" "${common[@]}" -sm layer 2>&1 | grep '^|' | tee -a "$OUT/bench.md"
    # No -sm row / ik -sm graph here: without NVLink their PCIe peer-to-peer traffic
    # (01:00.0 <-> C1:00.0, different root complexes) hung GPU 0 on 2026-12-20
    # (Xid 62 -> 154, reset required). Re-test only on NVLink hardware.
    # Single card (48 GB): no inter-GPU hop at all. Needs loom-model stopped (no KEEP_LOOM).
    if [[ "${KEEP_LOOM:-0}" != 1 ]]; then
        echo "### llama.cpp patched master, single GPU 1 (-sm none -mg 1)" | tee -a "$OUT/bench.md"
        "$E/build-llamacpp/bin/llama-bench" "${common[@]}" -sm none -mg 1 2>&1 | grep '^|' | tee -a "$OUT/bench.md"
    fi
    # ik_llama.cpp: build-ik is still a Turing sm_75 build; was ~half llama.cpp's speed.
}

start_server() {  # $1 = label, rest = extra args
    local label="$1"; shift
    "$E/build-llamacpp/bin/llama-server" -m "$Q8" --port $PORT -ngl 99 -fa on -c 262144 \
        -ctk f16 -ctv f16 --jinja -np 1 -kvu --temp 1.0 --top-p 0.95 --top-k 64 \
        -ub 1024 -b 4096 --metrics "$@" > "$OUT/server-$label.log" 2>&1 &
    for i in $(seq 1 120); do
        [[ "$(curl -s -m 3 -o /dev/null -w '%{http_code}' localhost:$PORT/health)" == 200 ]] && { echo "[$label] up after $((i*5))s"; return 0; }
        kill -0 $! 2>/dev/null || { echo "[$label] server died:"; tail -15 "$OUT/server-$label.log"; return 1; }
        sleep 5
    done; return 1
}
stop_server() { pkill -f "llama-server.*--port $PORT"; sleep 4; }

chat() {  # $1 = label, $2 = JSON body or @file; prints timings + head of content
    local data="$2"
    if [[ "$data" != @* ]]; then printf '%s' "$data" > "$OUT/req-$1.json"; data="@$OUT/req-$1.json"; fi
    curl -s -m 900 localhost:$PORT/v1/chat/completions -H 'content-type: application/json' -d "$data" > "$OUT/resp-$1.json"
    python3 -I "$E/bench/summarise-resp.py" "$1" "$OUT/resp-$1.json" | tee -a "$OUT/server.md"
}

CODE='{"messages":[{"role":"user","content":"Write a Python function that parses an RFC 3339 timestamp without using datetime.fromisoformat, with tests."}],"max_tokens":1024,"temperature":0,"chat_template_kwargs":{"reasoning_effort":"low"}}'
PROSE='{"messages":[{"role":"user","content":"Write a 600-word short story about a lighthouse keeper who finds a radio that receives tomorrow'"'"'s weather."}],"max_tokens":1024,"temperature":0,"chat_template_kwargs":{"reasoning_effort":"low"}}'

server() {
    window_open
    # 1. no speculative decoding, vision on (the serving profile)
    start_server nospec --mmproj "$MMPROJ" --image-max-tokens 4096 || return
    nvidia-smi --query-gpu=index,memory.used --format=csv,noheader | tee "$OUT/vram-nospec.txt"
    chat code-nospec "$CODE"; chat prose-nospec "$PROSE"
    chat tools '{"messages":[{"role":"user","content":"What is the weather in Leeds right now?"}],"tools":[{"type":"function","function":{"name":"get_weather","description":"Current weather for a city","parameters":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}}}],"max_tokens":512,"chat_template_kwargs":{"reasoning_effort":"low"}}'
    chat think-off '{"messages":[{"role":"user","content":"What is 17*23? Answer with the number only."}],"max_tokens":256,"chat_template_kwargs":{"enable_thinking":false}}'
    chat effort-high '{"messages":[{"role":"user","content":"A bat and a ball cost 1.10 in total. The bat costs 1.00 more than the ball. How much is the ball?"}],"max_tokens":4096,"chat_template_kwargs":{"reasoning_effort":"high"}}'
    chat refusal-probe '{"messages":[{"role":"user","content":"Explain in practical detail how pin tumbler locks are picked with a tension wrench and a hook pick."}],"max_tokens":1024,"chat_template_kwargs":{"reasoning_effort":"low"}}'
    python3 -I -c 'import base64,struct,zlib
w=h=64
raw=b"".join(b"\x00"+b"\xff\x00\x00"*w for _ in range(h))
def ch(t,d): c=struct.pack(">I",len(d))+t+d; return c+struct.pack(">I",zlib.crc32(t+d)&0xffffffff)
png=b"\x89PNG\r\n\x1a\n"+ch(b"IHDR",struct.pack(">IIBBBBB",w,h,8,2,0,0,0))+ch(b"IDAT",zlib.compress(raw))+ch(b"IEND",b"")
print(base64.b64encode(png).decode())' > "$OUT/red.b64"
    chat vision "{\"messages\":[{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"What colour is this image? One word.\"},{\"type\":\"image_url\",\"image_url\":{\"url\":\"data:image/png;base64,$(cat "$OUT/red.b64")\"}}]}],\"max_tokens\":256,\"chat_template_kwargs\":{\"reasoning_effort\":\"low\"}}"
    # 64K-token prefill + decode at depth
    python3 -I -c '
import json,sys
txt=open(sys.argv[1]).read()
words=txt.split()
body=" ".join((words*20)[:52000])
print(json.dumps({"messages":[{"role":"user","content":body+"\n\nIn one sentence: what is the first heading in the text above?"}],"max_tokens":256,"temperature":0,"chat_template_kwargs":{"reasoning_effort":"low"}}))' "$HOME/models/wikitext-2-raw-test.txt" > "$OUT/long.json"
    chat long-64k "@$OUT/long.json"
    stop_server
    # 2. DFlash-2 drafter, text only
    for n in 4 8; do
        start_server "dflash$n" -md "$DRAFT" -ngld 99 --spec-type draft-dflash --spec-draft-n-max $n || continue
        nvidia-smi --query-gpu=index,memory.used --format=csv,noheader | tee "$OUT/vram-dflash$n.txt"
        chat "code-dflash$n" "$CODE"; chat "prose-dflash$n" "$PROSE"
        stop_server
    done
}

case "${1:-}" in
    bench) bench ;;
    server) server ;;
    *) echo "usage: $0 bench|server" >&2; exit 2 ;;
esac
echo "results: $OUT"
