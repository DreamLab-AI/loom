#!/usr/bin/env bash
# build-semantic.sh <lake>: scaffold+prose index -> concept records -> embeddings -> ontology-corpus.rvdb (+sidecar)
set -euo pipefail
S=/home/devuser/workspace/.tmp/claude-1000/-home-devuser-workspace-visionGraph/149ca77f-2954-4d82-bcfc-3dce9cb09595/scratchpad
D=$S/loomrun/$1
export XINFERENCE_URL=http://192.168.2.132:9997/v1
$S/loom-build/release/build-concept-records --scaffold $D/scaffold-index.json --prose $D/prose-index.json --out $D/concept-records.jsonl --sample 0 >/dev/null
GEN=$(python3 -I -c "import json,sys;print(json.load(open(sys.argv[1]))['generated'])" $D/scaffold-index.json)
$S/loom-semantic/../loom-build/release/loom-semantic --records $D/concept-records.jsonl --generation "$GEN" --out $D/ontology-corpus.rvdb --dump $D/vectors.json
