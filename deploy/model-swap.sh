#!/usr/bin/env bash
# Swap the model served by the loom-model container on :8085 (behind the façade on :8084).
#
#   model-swap.sh status              show the live profile, alias, adapters and VRAM
#   model-swap.sh <profile> [--force] swap to a profile and verify it
#
# Profiles: "hemmingway" is the base file compose.model-vision.yml on its own; any
# other name NAME layers compose.model-NAME.yml over it (e.g. "pi"). One model fits
# on the two GPUs, so a swap is an outage of the shared door for the load time
# (about one to two minutes). The script refuses while a request is in flight unless
# --force is given; that check is a snapshot, so warn consumers first.
#
# After the recreate it waits for /health, then requires a plain completion and a
# tool call to succeed. If any of that fails it restores the previous profile.
# The recreated container keeps its profile across reboots (restart: unless-stopped).
# Needs docker compose, curl and python3 on the host.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BASE="$HERE/compose.model-vision.yml"
PORT="${PORT:-8085}"
URL="http://127.0.0.1:${PORT}"
HEALTH_TIMEOUT="${HEALTH_TIMEOUT:-600}"   # seconds; a cold read of a 31 GB GGUF is slow
DEFAULT_PROFILE="hemmingway"
FILES=()

die() { echo "model-swap: $*" >&2; exit 1; }

# Fill FILES with the compose -f arguments for a profile. Runs in the current shell
# (never in a substitution) so an unknown profile is a visible failure, not a silent
# fall-back to the base file.
resolve() {
    local profile="$1" over
    FILES=(-f "$BASE")
    [[ "$profile" == "$DEFAULT_PROFILE" ]] && return 0
    over="$HERE/compose.model-${profile}.yml"
    [[ "$profile" =~ ^[a-z0-9][a-z0-9._-]*$ && -f "$over" ]] || return 1
    FILES+=(-f "$over")
}

health_code() { curl -s -m 5 -o /dev/null -w '%{http_code}' "$URL/health" 2>/dev/null || true; }

# The profile recorded in the container, or nothing when there is no container.
live_profile() {
    local env
    env="$(docker inspect loom-model --format '{{range .Config.Env}}{{println .}}{{end}}' 2>/dev/null)" || return 0
    local p
    p="$(sed -n 's/^LOOM_MODEL_PROFILE=//p' <<<"$env")"
    echo "${p:-$DEFAULT_PROFILE}"
}

status() {
    local p; p="$(live_profile)"
    echo "profile : ${p:-none (no loom-model container)}"
    echo "alias   : $(curl -s -m 5 "$URL/v1/models" 2>/dev/null | grep -o '"id":"[^"]*"' | head -1 | cut -d'"' -f4 || true)"
    echo "health  : $(health_code)"
    echo "adapters: $(curl -s -m 5 "$URL/lora-adapters" 2>/dev/null || true)"
    # Reporting only: a transient NVML error must not turn a good swap into a failure.
    { nvidia-smi --query-gpu=index,memory.used,memory.total --format=csv,noheader 2>/dev/null \
        | sed 's/^/gpu     : /'; } || true
}

wait_healthy() {
    local deadline=$((SECONDS + HEALTH_TIMEOUT))
    while (( SECONDS < deadline )); do
        [[ "$(health_code)" == "200" ]] && return 0
        # restart: unless-stopped turns a failed load into a restart loop; stop waiting for it.
        if (( $(docker inspect loom-model --format '{{.RestartCount}}' 2>/dev/null || echo 0) > 0 )); then
            echo "model-swap: container is restarting; last log lines:" >&2
            docker logs --tail 25 loom-model >&2 || true
            return 1
        fi
        sleep 3
    done
    echo "model-swap: no healthy server within ${HEALTH_TIMEOUT}s" >&2
    return 1
}

# Read a chat completion on stdin; succeed when it satisfies the named check.
check_reply() {
    python3 -I -c '
import json, sys
try:
    msg = json.load(sys.stdin)["choices"][0]["message"]
except Exception as exc:
    sys.exit(f"unparseable reply: {exc}")
if sys.argv[1] == "ready":
    ok = "ready" in (msg.get("content") or "").lower()
else:
    calls = msg.get("tool_calls") or []
    ok = bool(calls) and bool(calls[0].get("function", {}).get("name"))
sys.exit(0 if ok else "check failed: " + json.dumps(msg)[:300])
' "$1"
}

smoke() {
    # No chat_template_kwargs here: each profile is probed with its own thinking default,
    # as consumers meet it. Forcing thinking off made Hemmingway answer a tool request in
    # prose (it calls tools only with thinking on; measured 2026-11-18) and rolled back a
    # healthy swap. Temperature 0 and max_tokens are fixed by the probe for repeatability
    # and to leave room for a thinking profile's reasoning.
    curl -s -m 240 "$URL/v1/chat/completions" -H 'Content-Type: application/json' -d '{
        "messages":[{"role":"user","content":"Reply with the single word: ready"}],
        "max_tokens":1536,"temperature":0}' | check_reply ready \
        || { echo "model-swap: plain completion failed" >&2; return 1; }
    curl -s -m 240 "$URL/v1/chat/completions" -H 'Content-Type: application/json' -d '{
        "messages":[{"role":"user","content":"List the files in /tmp using the tool."}],
        "tools":[{"type":"function","function":{"name":"bash","description":"Run a shell command",
          "parameters":{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}}}],
        "max_tokens":1536,"temperature":0}' | check_reply tool \
        || { echo "model-swap: tool call failed" >&2; return 1; }
}

# Recreate with the files currently in FILES, then verify. 0 only when serving and verified.
bring_up() {
    docker compose "${FILES[@]}" up -d --force-recreate model && wait_healthy && smoke
}

[[ $# -ge 1 ]] || die "usage: model-swap.sh status | <profile> [--force]"
target="$1"; force="${2:-}"
[[ -z "$force" || "$force" == "--force" ]] || die "unknown option '$force'"
[[ -f "$BASE" ]] || die "base compose file missing: $BASE"

if [[ "$target" == "status" ]]; then status; exit 0; fi
resolve "$target" || die "unknown profile '$target' (no $HERE/compose.model-${target}.yml)"
target_files=("${FILES[@]}")

previous="$(live_profile)"
if [[ "$previous" == "$target" && "$force" != "--force" && "$(health_code)" == "200" ]]; then
    echo "model-swap: '$target' is already live (use --force to recreate it)"; status; exit 0
fi
if [[ "$force" != "--force" ]] && curl -s -m 5 "$URL/slots" 2>/dev/null | grep -q '"is_processing":true'; then
    die "a request is in flight on :$PORT; retry when idle or pass --force"
fi

echo "model-swap: ${previous:-none} -> $target"
FILES=("${target_files[@]}")
if bring_up; then
    echo "model-swap: '$target' is serving"; status; exit 0
fi

# The target failed. Restore what was there, if that is a different, resolvable profile;
# otherwise fall back to the default. Say exactly which one ended up serving.
restore="$previous"
if [[ -z "$restore" || "$restore" == "$target" ]] || ! resolve "$restore"; then
    restore="$DEFAULT_PROFILE"
fi
if [[ "$restore" == "$target" ]]; then
    die "'$target' did not come up and there is no other profile to restore; the server may be down: docker logs loom-model"
fi
echo "model-swap: '$target' failed; bringing up '$restore' (was: ${previous:-none})" >&2
resolve "$restore" || die "cannot resolve '$restore'; the server may be down: docker logs loom-model"
if bring_up; then
    status
    die "'$target' did not come up; '$restore' is serving"
fi
die "'$target' did not come up AND '$restore' could not be brought up; the server may be down: docker logs loom-model"
