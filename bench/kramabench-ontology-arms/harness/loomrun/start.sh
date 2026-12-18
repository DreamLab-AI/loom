#!/usr/bin/env bash
# start.sh <lake> <port>: one loom-facade per Lake on loopback.
S=/home/devuser/workspace/.tmp/claude-1000/-home-devuser-workspace-visionGraph/149ca77f-2954-4d82-bcfc-3dce9cb09595/scratchpad
D=$S/loomrun/$1
mkdir -p $D/bundles
cd $D
ONTOLOGY_INDEX=$D/scaffold-index.json ONTOLOGY_PROSE_INDEX=$D/prose-index.json LOOM_FACADE_PORT=$2 \
LOOM_FACADE_BIND=127.0.0.1 LOOM_LEDGER_PATH=$D/ledger.jsonl LOOM_RETAINED_BUNDLES_DIR=$D/bundles \
nohup $S/loom-build/release/loom-facade > $D/facade.log 2>&1 &
echo $! > $D/facade.pid
