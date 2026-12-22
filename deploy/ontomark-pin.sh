#!/usr/bin/env bash
# Sourced by loom-nightly-promotion.sh (no side effects when sourced).
#
# Reads the ontomark pin from the corpus revision about to be built, so the
# build tool is always one that can read that revision. The corpus's own publish
# workflow (.github/workflows/publish.yml) carries the pin in its top-level
# `env:` block:
#
#   ONTOMARK_RELEASE_REPO: DreamLab-AI/ontomark
#   ONTOMARK_RELEASE_TAG: v0.15.0   # comment
#   ONTOMARK_ASSET: ontomark-x86_64-unknown-linux-gnu
#   ONTOMARK_SHA256: <64 hex>       # comment
#
# ontomark_pin_parse < workflow.yml
#   prints four KEY=value lines (only those present; the value has quotes and a
#   trailing comment removed). Reads only these four keys, never evaluates.
# ontomark_pin_check
#   Reads the same four lines from stdin and returns: 0 usable pin (tag and
#   sha256 both present, sha256 64 lowercase hex); 3 the workflow names no tag
#   (caller may fall back); 4 a tag without a valid checksum (caller must refuse).
# ontomark_pin_allowed TAG ASSET SHA256 LIST
#   Returns 0 when LIST (deploy/ontomark-allowed.txt) has that exact line. The
#   workflow gives a tag and a checksum together, so its checksum proves only that
#   the download is what the workflow's author meant: the list is the Loom's own.

ontomark_pin_parse() {
    sed -n -E \
        -e 's/\r$//' \
        -e 's/^[[:space:]]+(ONTOMARK_(RELEASE_REPO|RELEASE_TAG|ASSET|SHA256))[[:space:]]*:[[:space:]]*("([^"]*)"|'"'"'([^'"'"']*)'"'"'|([^[:space:]#]*)).*$/\1=\4\5\6/p'
}

ontomark_pin_check() {
    local line tag="" sha=""
    while IFS= read -r line; do
        case "$line" in
            ONTOMARK_RELEASE_TAG=*) tag="${line#*=}" ;;
            ONTOMARK_SHA256=*) sha="${line#*=}" ;;
        esac
    done
    [[ -n "$tag" ]] || return 3
    [[ "$sha" =~ ^[0-9a-f]{64}$ ]] || return 4
    return 0
}

ontomark_pin_allowed() {
    [[ -f "$4" ]] && grep -qxF -- "$1 $2 $3" "$4"
}
