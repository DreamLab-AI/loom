#!/usr/bin/env bash
# start-semantic.sh <lake> <port>: loom-facade with semantic fallback (needs build-semantic.sh first)
S=/home/devuser/workspace/.tmp/claude-1000/-home-devuser-workspace-visionGraph/149ca77f-2954-4d82-bcfc-3dce9cb09595/scratchpad
D=$S/loomrun/$1
mkdir -p $D/bundles $D/rt
cd $D
# rvdb is mutated on open: run from a writable copy, never the source artefact
cp -f $D/ontology-corpus.rvdb $D/rt/ontology-corpus.rvdb
cp -f $D/ontology-corpus.rvdb.generation.json $D/rt/ontology-corpus.rvdb.generation.json
ONTOLOGY_INDEX=$D/scaffold-index.json ONTOLOGY_PROSE_INDEX=$D/prose-index.json LOOM_FACADE_PORT=$2 \
LOOM_FACADE_BIND=127.0.0.1 LOOM_LEDGER_PATH=$D/ledger-sem.jsonl LOOM_RETAINED_BUNDLES_DIR=$D/bundles-sem \
XINFERENCE_URL=http://192.168.2.132:9997/v1 LOOM_SEMANTIC_FALLBACK=1 LOOM_HNSW_ARTIFACT=$D/rt/ontology-corpus.rvdb \
LOOM_SEMANTIC_MIN_INJECT=${LOOM_SEMANTIC_MIN_INJECT:?set LOOM_SEMANTIC_MIN_INJECT} ${LOOM_SEMANTIC_SCORE_SCALE:+LOOM_SEMANTIC_SCORE_SCALE=$LOOM_SEMANTIC_SCORE_SCALE} \
nohup $S/loom-build/release/loom-facade > $D/facade-sem.log 2>&1 &
echo $! > $D/facade-sem.pid
