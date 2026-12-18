#!/usr/bin/env bash
# infer.sh <method> <lakes...>: answer the lakes' tasks with one arm; run id r1-<method>.
S=/home/devuser/workspace/.tmp/claude-1000/-home-devuser-workspace-visionGraph/149ca77f-2954-4d82-bcfc-3dce9cb09595/scratchpad
R=$S/ogda/repo/ogda-ossie-adapted
M=$1; shift
export LOCAL_LLM_KEY=none; cd $R && . $S/ogda/env.sh
export LOOM_URLS='{"archeology":"http://127.0.0.1:18101","astronomy":"http://127.0.0.1:18102","biomedical":"http://127.0.0.1:18103","environment":"http://127.0.0.1:18104","legal":"http://127.0.0.1:18105","wildfire":"http://127.0.0.1:18106"}'
[ "$M" = loom-sem ] && export LOOM_URLS='{"archeology":"http://127.0.0.1:18111","astronomy":"http://127.0.0.1:18112","biomedical":"http://127.0.0.1:18113","environment":"http://127.0.0.1:18114","legal":"http://127.0.0.1:18115","wildfire":"http://127.0.0.1:18116"}'
uv run --no-sync python scripts/benchmark.py --benchmark Kramabench --stage infer --config config/config-local.yaml \
  --run-id q2-$M --method $M --ontology-run onto1 --lakes "$@" --workers 1 --resume > $S/ogda/q2infer-$M.log 2>&1
echo "$M exit $?"; tail -3 $S/ogda/q2infer-$M.log
