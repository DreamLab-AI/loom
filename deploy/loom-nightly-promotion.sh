#!/usr/bin/env bash
# Nightly promotion of the visionGraph default branch into the Loom (ADR-141 D6).
#
#   fetch visionGraph -> (nothing new? exit 0) -> build with the PINNED ontomark
#   -> promote_vault_build -> promote_generation (validate, install, stamp, log)
#
# It never restarts the service: the reload tick (loom-generation-reload.timer,
# ADR-141 D6) does that once the new generation is installed. Safe to run any
# time and as often as you like:
#   * nothing new on the default branch  -> prints "current", exits 0, builds
#     nothing, writes no log line;
#   * the build happens in a private directory outside DATA_DIR and is renamed
#     to its final name only when complete, so the service never sees a
#     half-built bundle; a failed build leaves the installed generation alone;
#   * promote_generation refuses an invalid or older bundle (non-zero exit).
#
# Start-up fallback: the bundles kept under $LOOM_STATE_DIR/bundles/<commit>/data
# are what the service falls back to if the generation in DATA_DIR fails to load
# at start (it reads them through LOOM_RETAINED_BUNDLES_DIR and picks from
# $DATA_DIR/promotions.jsonl). A later successful promotion, followed by the
# reload tick's restart, returns the service to normal; nothing here needs to
# know the service fell back.
#
# The ontomark pin comes from the corpus revision being built (its publish
# workflow, see deploy/ontomark-pin.sh), because the vocabulary format moves with
# the tool and an old pinned build cannot read a newer corpus. deploy/ontomark-release.env
# is the fallback, used when that revision names no tag, and the override. Either way
# the release must be listed, tag, asset and sha256, in deploy/ontomark-allowed.txt:
# whoever writes the corpus chooses among the releases the Loom allows, and cannot
# name a tool of their own. When visionGraph moves to a release that is not listed,
# the nightly refuses it until a reviewed change to the Loom adds it.
#
# A failed build is made visible: the tool's stderr tail goes to the log (journal)
# and to $LOOM_STATE_DIR/last-failure. The build's own stdout (megabytes of --stats
# JSON) goes to a file in the scratch directory, not the journal. A refusal (of the
# release, the pin, the download or the build profile) writes last-failure too, and
# $LOOM_STATE_DIR/bundles/nightly-status.json: a count and a code, which the service
# reads through its read-only mount of that directory and reports
# (crates/loom-facade/src/nightly.rs). A run that finds the newest revision
# installed, or installs it, removes last-failure; one that refuses nothing removes
# the status.
#
# Every run also writes $LOOM_STATE_DIR/bundles/nightly-last-run.json, first as
# "running" and then with how it ended, so a nightly that stopped running can be told
# from a corpus with nothing new.
#
# Configuration (environment; defaults suit the HP checkout layout):
#   LOOM_HOME         ~/githubs/loom          checkout holding target/release binaries and deploy/
#   LOOM_DATA_DIR     $LOOM_HOME/data         the directory the service reads (bind-mounted :ro)
#   LOOM_SOURCE_REPO  ~/githubs/visionGraph   visionGraph checkout (fetched, never modified)
#   LOOM_SOURCE_REF   origin/HEAD             the ref to promote (the remote default branch)
#   LOOM_STATE_DIR    ~/.local/state/loom     bundles, ontomark cache, lock
#   LOOM_ONTOMARK_PIN corpus                  `corpus`: pin from the revision's publish workflow (falls back
#                                             to deploy/ontomark-release.env if it names no tag);
#                                             `local`: always deploy/ontomark-release.env
#   LOOM_PIN_WORKFLOW .github/workflows/publish.yml   where the revision keeps its pin
#   LOOM_KEEP_BUNDLES 5                       built bundles kept for rollback and for the
#                                             service's start-up fallback (see below)
set -euo pipefail

LOOM_HOME="${LOOM_HOME:-$HOME/githubs/loom}"
DATA_DIR="${LOOM_DATA_DIR:-$LOOM_HOME/data}"
SOURCE_REPO="${LOOM_SOURCE_REPO:-$HOME/githubs/visionGraph}"
SOURCE_REF="${LOOM_SOURCE_REF:-origin/HEAD}"
STATE_DIR="${LOOM_STATE_DIR:-$HOME/.local/state/loom}"
KEEP="${LOOM_KEEP_BUNDLES:-5}"
BIN="$LOOM_HOME/target/release"

log() { printf '%s loom-nightly: %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" >&2; }
die() { log "ERROR: $*"; exit 1; }

# record_failure STEP EXIT TEXT: what the next reader of $STATE_DIR/last-failure sees.
record_failure() {
    printf 'time=%s\nstep=%s\nexit=%s\ngeneration=%s\nontomark=%s\npin_from=%s\n--- stderr tail ---\n%s\n' \
        "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$1" "$2" "${WANT:-?}" "${ONTOMARK_RELEASE_TAG:-?}" \
        "${PIN_ORIGIN:-?}" "$3" >"$STATE_DIR/last-failure.tmp" \
        && mv "$STATE_DIR/last-failure.tmp" "$STATE_DIR/last-failure"
}

# note_run RESULT: when this run started, how it ended, and when the last run that ended
# well started. RESULT is one of those in crates/loom-facade/src/nightly.rs.
LAST_RUN="$STATE_DIR/bundles/nightly-last-run.json"
STARTED_AT="$(date +%s)"
RESULT=failed
WORK=""
note_run() {
    local ok_at
    case "$1" in
        installed | current) ok_at="$STARTED_AT" ;;
        *) ok_at="$(sed -n -E 's/^\{"started_at":[0-9]+,"result":"[a-z]+","ok_at":([0-9]+)\}$/\1/p' "$LAST_RUN" 2>/dev/null || true)" ;;
    esac
    { printf '{"started_at":%s,"result":"%s","ok_at":%s}\n' "$STARTED_AT" "$1" "${ok_at:-null}" >"$LAST_RUN.tmp.$$" \
        && mv "$LAST_RUN.tmp.$$" "$LAST_RUN"; } || log "could not write $LAST_RUN"
}
on_exit() {
    note_run "$RESULT"
    [[ -z "$WORK" ]] || rm -rf "$WORK"
}
umask 022
mkdir -p "$STATE_DIR/bundles" "$STATE_DIR/ontomark"
trap on_exit EXIT

# refuse STEP CODE TEXT: the corpus revision will not be built, and the installed
# generation stays. TEXT goes to the log and last-failure, on this host. The status the
# service reads holds only how many runs in a row refused and CODE (one of those in
# crates/loom-facade/src/nightly.rs): never TEXT, which can quote the corpus.
STATUS="$STATE_DIR/bundles/nightly-status.json"
refuse() {
    local before
    RESULT=refused
    record_failure "$1" 1 "$3" || log "could not write $STATE_DIR/last-failure"
    before="$(sed -n -E 's/^\{"refusals":([0-9]{1,6}),"code":"[a-z_]+"\}$/\1/p' "$STATUS" 2>/dev/null || true)"
    { printf '{"refusals":%d,"code":"%s"}\n' "$((10#${before:-0} + 1))" "$2" >"$STATUS.tmp" \
        && mv "$STATUS.tmp" "$STATUS"; } || log "could not write $STATUS"
    die "$3"
}

# run_step NAME STDERR_FILE CMD...: run a build step with its stderr captured, then
# replayed. On failure the tail of that stderr goes to the log (so the journal
# has it) and to $STATE_DIR/last-failure, and the script exits non-zero. A
# successful run removes last-failure.
FAIL_TAIL_LINES=20
run_step() {
    local name="$1" errfile="$2" rc=0
    shift 2
    "$@" 2>"$errfile" || rc=$?
    # A step's stderr can run to thousands of lines (git, on a damaged object store);
    # on failure only its tail is replayed, so the journal's rate limit cannot drop it.
    if ((rc == 0)) && [[ -s "$errfile" ]] && (($(wc -l <"$errfile") <= 50)); then
        cat "$errfile" >&2
    fi
    if ((rc != 0)); then
        local tail_text
        tail_text="$(tail -n "$FAIL_TAIL_LINES" "$errfile" 2>/dev/null | tr -d '\000')"
        log "ERROR: $name failed (exit $rc) for ${WANT:-?} with ontomark ${ONTOMARK_RELEASE_TAG:-?}"
        while IFS= read -r line; do log "  $name: $line"; done <<<"$tail_text"
        record_failure "$name" "$rc" "$tail_text"
        exit "$rc"
    fi
}

for tool in git sha256sum flock; do
    command -v "$tool" >/dev/null || die "$tool is required"
done
for exe in promote_generation reload_published_generation promote_vault_build; do
    [[ -x "$BIN/$exe" ]] || die "$BIN/$exe is missing; build it (see docs/published-generation-reload.md)"
done
[[ -d "$SOURCE_REPO/.git" || -f "$SOURCE_REPO/.git" ]] || die "$SOURCE_REPO is not a git checkout"

# The fallback pin. Sourced, never floated: the tag and the digest both come from the file.
# shellcheck source=deploy/ontomark-release.env
source "$LOOM_HOME/deploy/ontomark-release.env"
: "${ONTOMARK_RELEASE_REPO:?}" "${ONTOMARK_RELEASE_TAG:?}" "${ONTOMARK_ASSET:?}" "${ONTOMARK_SHA256:?}"
# shellcheck source=deploy/ontomark-pin.sh
source "$LOOM_HOME/deploy/ontomark-pin.sh"
ALLOWED="$LOOM_HOME/deploy/ontomark-allowed.txt"
PIN_MODE="${LOOM_ONTOMARK_PIN:-corpus}"
PIN_WORKFLOW="${LOOM_PIN_WORKFLOW:-.github/workflows/publish.yml}"
case "$PIN_MODE" in corpus | local) ;; *) die "LOOM_ONTOMARK_PIN must be corpus or local, not $PIN_MODE" ;; esac

exec 9>"$STATE_DIR/nightly.lock"
flock -n 9 || { RESULT=locked; die "another nightly promotion is running"; }
note_run running

# 1. What is on the default branch now?
git -C "$SOURCE_REPO" fetch --quiet --prune origin || die "fetch of $SOURCE_REPO failed"
SHA="$(git -C "$SOURCE_REPO" rev-parse --verify --quiet "$SOURCE_REF^{commit}")" \
    || die "$SOURCE_REF does not resolve in $SOURCE_REPO"
WANT="visionGraph@$SHA"

# 2. Is it already installed (and does the installed bundle still verify)?
if INSTALLED="$("$BIN/reload_published_generation" verify --data-dir "$DATA_DIR" 2>/dev/null)" \
    && [[ "$INSTALLED" == *"\"generation\":\"$WANT\""* ]]; then
    rm -f "$STATE_DIR/last-failure" "$STATUS"
    RESULT=current
    echo "current $WANT"
    exit 0
fi

# 2b. Which ontomark? The one the revision about to be built names for itself.
PIN_ORIGIN="deploy/ontomark-release.env"
if [[ "$PIN_MODE" == corpus ]]; then
    if PIN_TEXT="$(git -C "$SOURCE_REPO" show "$SHA:$PIN_WORKFLOW" 2>/dev/null | ontomark_pin_parse)" \
        && [[ -n "$PIN_TEXT" ]]; then
        rc=0
        ontomark_pin_check <<<"$PIN_TEXT" || rc=$?
        case "$rc" in
            0)
                # The corpus chooses the version (tag, asset name, digest), among those the
                # Loom allows (below). It does not choose where the binary comes from: the
                # repository stays the Loom's own, reviewed value.
                while IFS='=' read -r key value; do
                    case "$key" in
                        ONTOMARK_RELEASE_REPO)
                            [[ -z "$value" || "$value" == "$ONTOMARK_RELEASE_REPO" ]] \
                                || refuse "ontomark pin" pin_unusable "$SHA:$PIN_WORKFLOW names release repository $value, not $ONTOMARK_RELEASE_REPO; refusing"
                            ;;
                        ONTOMARK_RELEASE_TAG)
                            [[ "$value" =~ ^v[0-9][0-9A-Za-z.+-]*$ ]] || refuse "ontomark pin" pin_unusable "$SHA:$PIN_WORKFLOW ontomark tag '$value' is not a release tag"
                            ONTOMARK_RELEASE_TAG="$value"
                            ;;
                        ONTOMARK_ASSET)
                            [[ -z "$value" ]] || {
                                [[ "$value" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] || refuse "ontomark pin" pin_unusable "$SHA:$PIN_WORKFLOW ontomark asset '$value' is not a plain file name"
                                ONTOMARK_ASSET="$value"
                            }
                            ;;
                        ONTOMARK_SHA256) ONTOMARK_SHA256="$value" ;;
                    esac
                done <<<"$PIN_TEXT"
                PIN_ORIGIN="$SHA:$PIN_WORKFLOW"
                ;;
            4) refuse "ontomark pin" pin_unusable "$SHA:$PIN_WORKFLOW names an ontomark tag but no valid sha256 (64 lowercase hex); refusing to run an unverified tool" ;;
            *) log "$SHA:$PIN_WORKFLOW names no ontomark tag; using the local pin" ;;
        esac
    else
        log "$SHA has no $PIN_WORKFLOW pin; using the local pin"
    fi
fi
log "ontomark pin $ONTOMARK_RELEASE_TAG from $PIN_ORIGIN"
if ! ontomark_pin_allowed "$ONTOMARK_RELEASE_TAG" "$ONTOMARK_ASSET" "$ONTOMARK_SHA256" "$ALLOWED"; then
    refuse "ontomark pin" release_not_allowed "ontomark $ONTOMARK_RELEASE_TAG $ONTOMARK_ASSET $ONTOMARK_SHA256 (from $PIN_ORIGIN) is not in deploy/ontomark-allowed.txt; refusing to download or run it. The installed generation stays. To allow the release, add its line there in a reviewed change to the Loom"
fi

# 3. The pinned ontomark, checksum-verified, cached by tag.
ONTOMARK="$STATE_DIR/ontomark/$ONTOMARK_RELEASE_TAG/ontomark"
verify_ontomark() {
    [[ -x "$ONTOMARK" ]] \
        && printf '%s  %s\n' "$ONTOMARK_SHA256" "$ONTOMARK" | sha256sum --check --status --strict
}
if ! verify_ontomark; then
    log "installing ontomark $ONTOMARK_RELEASE_TAG"
    mkdir -p "$STATE_DIR/ontomark/$ONTOMARK_RELEASE_TAG"
    DL="$(mktemp -d "$STATE_DIR/ontomark/.download.XXXXXX")"
    if command -v gh >/dev/null; then
        gh release download "$ONTOMARK_RELEASE_TAG" --repo "$ONTOMARK_RELEASE_REPO" \
            --pattern "$ONTOMARK_ASSET" --dir "$DL"
    else
        curl -fsSL -o "$DL/$ONTOMARK_ASSET" \
            "https://github.com/$ONTOMARK_RELEASE_REPO/releases/download/$ONTOMARK_RELEASE_TAG/$ONTOMARK_ASSET"
    fi
    printf '%s  %s\n' "$ONTOMARK_SHA256" "$DL/$ONTOMARK_ASSET" | sha256sum --check --status --strict \
        || { rm -rf "$DL"; refuse "ontomark download" download_mismatch "ontomark download does not match the pinned sha256"; }
    install -m755 "$DL/$ONTOMARK_ASSET" "$ONTOMARK"
    rm -rf "$DL"
    verify_ontomark || die "installed ontomark does not match the pinned sha256"
fi

# 4. Build in a private directory, from a clean detached clone at exactly $SHA.
WORK="$(mktemp -d "$STATE_DIR/bundles/.build-${SHA:0:9}.XXXXXX")"
run_step "git clone" "$WORK/clone.err" git clone --quiet --shared --no-checkout "$SOURCE_REPO" "$WORK/src"
# by full commit hash only, never a branch name
run_step "git checkout" "$WORK/checkout.err" git -C "$WORK/src" checkout --quiet --detach "$SHA"
log "building $WANT with ontomark $ONTOMARK_RELEASE_TAG"
# The flags are those of visionGraph's own publish workflow, so the Loom serves
# the closure that is published (.github/workflows/publish.yml, step
# "ontomark build → artefacts + content staging", on origin/main):
#
#   from the publish workflow (same flags, same order; checked against
#   visionGraph origin/main 29d6a86dc on 2026-12-20):
#     --profile FILE            ontology/profile/profile.yaml of the revision
#                               being built (publish.yml has passed it since
#                               visionGraph 342cb3add, 15 Dec 2026). ontomark
#                               reads the path from the working directory, not
#                               from --repo, so it is given inside the clone. A
#                               revision without the file predates it and its
#                               own workflow passed no --profile: none is passed.
#                               It must be a regular file of that revision: a
#                               symbolic link anywhere on its path would read
#                               something nobody reviewed, and is refused.
#     --vault all               both vaults; the default is `knowledge` only and
#                               would silently build fewer pages
#     --out DIR                 the bundle (the workflow's `site-data`; here a
#                               private directory)
#     --publish-out DIR         the content staging tree (the workflow's
#                               `quartz/content`); put beside --out so it is
#                               not kept with the bundle, and discarded with $WORK
#     --with-markdown-mirror
#     --certificate-out DIR     below --out, as in the workflow
#     --stats
#   Loom addition (not in the publish workflow):
#     --with-rvdb               the embedded corpus the semantic artefact is built
#                               from; promote_vault_build needs it and the Loom's
#                               bundle check requires ontology-corpus.rvdb. Needs
#                               the embedder (ONTOMARK_EMBED_ENDPOINT, default
#                               http://192.168.2.132:9997/v1/embeddings).
#   Invocation detail, not a build flag: --repo (the clean clone of $SHA).
# The publish workflow's `ontomark validate --vault all` and
# `ontomark repair bodies --vault all --check` are gates on the source, not part
# of the build, and are left to visionGraph's CI.
PROFILE_ARGS=()
PROFILE_PATH=ontology/profile/profile.yaml
for part in ontology ontology/profile "$PROFILE_PATH"; do
    [[ ! -L "$WORK/src/$part" ]] \
        || refuse "build profile" profile_link "$SHA has a symbolic link at $part; refusing to build with a profile from elsewhere"
done
# Nothing about this revision was refused; what follows can still fail, visibly.
rm -f "$STATUS"
if [[ -f "$WORK/src/$PROFILE_PATH" ]]; then
    PROFILE_ARGS=(--profile "$WORK/src/$PROFILE_PATH")
    log "profile sha256 $(sha256sum "$WORK/src/$PROFILE_PATH" | cut -d' ' -f1) ($PROFILE_PATH of $SHA)"
else
    log "$SHA has no ontology/profile/profile.yaml; building with ontomark's default profile"
fi
run_step "ontomark build" "$WORK/build.err" "$ONTOMARK" --repo "$WORK/src" "${PROFILE_ARGS[@]}" build \
    --vault all \
    --out "$WORK/out" \
    --publish-out "$WORK/publish" \
    --with-markdown-mirror \
    --certificate-out "$WORK/out/certificate" \
    --stats \
    --with-rvdb >"$WORK/build.out"   # --stats writes megabytes of JSON to stdout; keep it out of the journal
[[ -f "$WORK/out/data/.generation.json" ]] || die "the build produced no data/.generation.json"
run_step "promote_vault_build" "$WORK/pvb.err" "$BIN/promote_vault_build" --data "$WORK/out/data"

# Only a complete bundle gets a final name.
FINAL="$STATE_DIR/bundles/$SHA"
rm -rf "$FINAL"
mv "$WORK/out" "$FINAL"
# The service (uid 65532) reads retained bundles through a read-only mount for its
# start-up fallback; the build's own modes are not guaranteed.
chmod -R a+rX "$FINAL"

# 5. Validate, install atomically, stamp, log. Non-zero if it refuses.
run_step "promote_generation" "$STATE_DIR/.promote.err" "$BIN/promote_generation" \
    --bundle "$FINAL/data" \
    --data-dir "$DATA_DIR" \
    --source-repo "$SOURCE_REPO" \
    --log "$DATA_DIR/promotions.jsonl" \
    --promoted-by loom-nightly

RESULT=installed
rm -f "$STATE_DIR/last-failure" "$STATE_DIR/.promote.err"

# 6. Keep the newest $KEEP built bundles (rollback needs them); never the one just installed.
# shellcheck disable=SC2012
ls -1dt "$STATE_DIR"/bundles/[0-9a-f]* 2>/dev/null | tail -n +"$((KEEP + 1))" | while read -r old; do
    [[ "$old" == "$FINAL" ]] || rm -rf "$old"
done
