#!/usr/bin/env bash
# Tests for deploy/ontomark-pin.sh and deploy/loom-nightly-promotion.sh.
# No network, no GPU, no installed service: the ontomark tool and the Loom
# binaries are stubs, the corpus is a throwaway git repository. Run: bash deploy/tests/nightly-promotion.test.sh
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEPLOY="$(cd "$HERE/.." && pwd)"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
PASS=0 FAIL=0
ok() { PASS=$((PASS + 1)); printf 'ok   %s\n' "$1"; }
bad() { FAIL=$((FAIL + 1)); printf 'FAIL %s\n' "$1"; }
check() { # check NAME CONDITION-COMMAND...
    local name="$1"; shift
    if "$@"; then ok "$name"; else bad "$name"; fi
}

# shellcheck source=deploy/ontomark-pin.sh
source "$DEPLOY/ontomark-pin.sh"

SHA_NEW=051d0ad6ce215de5e909f59fdfd40f21c7f2c5e287c3ad248f5c4aea3039787b

# ---- the parser ------------------------------------------------------------
cat >"$T/publish.yml" <<YML
name: Publish
env:
  # comment line ONTOMARK_RELEASE_TAG: v0.0.1 is not a pin
  ONTOMARK_RELEASE_REPO: DreamLab-AI/ontomark
  ONTOMARK_RELEASE_TAG: v0.15.0            # the release tag
  ONTOMARK_ASSET: "ontomark-x86_64-unknown-linux-gnu"
  ONTOMARK_SHA256: $SHA_NEW             # sha256 of the asset
jobs:
  x:
    steps: []
YML
parsed="$(ontomark_pin_parse <"$T/publish.yml")"
check "parser: repo"  test "$(grep '^ONTOMARK_RELEASE_REPO=' <<<"$parsed")" = "ONTOMARK_RELEASE_REPO=DreamLab-AI/ontomark"
check "parser: tag, comment stripped" test "$(grep '^ONTOMARK_RELEASE_TAG=' <<<"$parsed")" = "ONTOMARK_RELEASE_TAG=v0.15.0"
check "parser: asset, quotes stripped" test "$(grep '^ONTOMARK_ASSET=' <<<"$parsed")" = "ONTOMARK_ASSET=ontomark-x86_64-unknown-linux-gnu"
check "parser: sha" test "$(grep '^ONTOMARK_SHA256=' <<<"$parsed")" = "ONTOMARK_SHA256=$SHA_NEW"
check "parser: four lines only" test "$(wc -l <<<"$parsed")" = 4
ontomark_pin_check <<<"$parsed"; check "check: complete pin accepted" test $? = 0
ontomark_pin_check <<<"ONTOMARK_RELEASE_TAG=v1.0.0"; check "check: tag without sha refused (4)" test $? = 4
ontomark_pin_check <<<$'ONTOMARK_RELEASE_TAG=v1.0.0\nONTOMARK_SHA256=ABC'; check "check: short or upper-case sha refused (4)" test $? = 4
ontomark_pin_check <<<"ONTOMARK_ASSET=x"; check "check: no tag (3)" test $? = 3
ontomark_pin_check </dev/null; check "check: empty input (3)" test $? = 3

# ---- the script against a stub tool ---------------------------------------
# World: a bare "origin" corpus, a clone of it, a fake LOOM_HOME with stub binaries,
# and a stub ontomark cached under the state dir so nothing is downloaded.
sha_of() { sha256sum "$1" | cut -d' ' -f1; }

make_stub_ontomark() { # make_stub_ontomark PATH
    cat >"$1" <<'STUB'
#!/usr/bin/env bash
# stub ontomark: logs its identity and the commit it was given; STUB_FAIL=1 fails like the real tool
echo "stub-ontomark ${STUB_ID:-?} head=$(git -C "$2" rev-parse HEAD) detached=$(git -C "$2" symbolic-ref -q HEAD >/dev/null && echo no || echo yes)" >>"${STUB_LOG:?}"
printf 'args:' >>"$STUB_LOG"; printf ' %s' "$@" >>"$STUB_LOG"; echo >>"$STUB_LOG"
echo "STDOUT-STATS-NOISE"
if [[ "${STUB_FAIL:-}" == 1 ]]; then
    for i in $(seq 1 100); do echo "noise line $i" >&2; done
    printf 'warming up\n' >&2
    printf 'ontomark: ontology/vocabulary.yaml: working_types: invalid type: map, expected a set at line 101\n' >&2
    exit 1
fi
out=""
while (($#)); do [[ "$1" == --out ]] && out="$2"; shift; done
mkdir -p "$out/data" && echo '{}' >"$out/data/.generation.json"
STUB
    chmod +x "$1"
}

new_world() { # new_world NAME WORKFLOW-FILE-OR-EMPTY  -> sets W (world dir)
    W="$T/$1"; mkdir -p "$W/home/target/release" "$W/home/deploy" "$W/state"
    cp "$DEPLOY/ontomark-pin.sh" "$DEPLOY/loom-nightly-promotion.sh" "$W/home/deploy/"
    # the fallback ("local") pin: a different tag, whose stub carries id=local
    make_stub_ontomark "$W/stub-local"
    cat >"$W/home/deploy/ontomark-release.env" <<ENV
ONTOMARK_RELEASE_REPO=DreamLab-AI/ontomark
ONTOMARK_RELEASE_TAG=v0.9.0
ONTOMARK_ASSET=ontomark-x86_64-unknown-linux-gnu
ONTOMARK_SHA256=$(sha_of "$W/stub-local")
ENV
    mkdir -p "$W/state/ontomark/v0.9.0"; cp "$W/stub-local" "$W/state/ontomark/v0.9.0/ontomark"
    for exe in promote_generation promote_vault_build; do
        printf '#!/usr/bin/env bash\nexit "${STUB_%s_RC:-0}"\n' "$(tr a-z A-Z <<<"$exe")" >"$W/home/target/release/$exe"
    done
    # reload_published_generation verify: "nothing installed" so the build always runs
    printf '#!/usr/bin/env bash\nexit 1\n' >"$W/home/target/release/reload_published_generation"
    chmod +x "$W/home/target/release/"*
    git init -q --bare "$W/origin.git"
    git clone -q "$W/origin.git" "$W/corpus" 2>/dev/null
    git -C "$W/corpus" config user.email t@example.invalid; git -C "$W/corpus" config user.name t
    if [[ -n "$2" ]]; then mkdir -p "$W/corpus/.github/workflows"; cp "$2" "$W/corpus/.github/workflows/publish.yml"; fi
    echo page >"$W/corpus/page.md"
    git -C "$W/corpus" add -A; git -C "$W/corpus" commit -q -m c1
    git -C "$W/corpus" push -q origin HEAD:main 2>/dev/null
    git -C "$W/corpus" remote set-head origin main >/dev/null 2>&1 || git -C "$W/corpus" remote set-head origin -a >/dev/null 2>&1
    # the corpus's tag, cached as if already downloaded: id=new
    make_stub_ontomark "$W/stub-new"
    NEW_SHA="$(sha_of "$W/stub-new")"
}
nightly() { # nightly WORLD [ENV=VAL...]: runs the script, output in $W/out, exit code in $RC
    local w="$1"; shift
    env "$@" LOOM_HOME="$W/home" LOOM_DATA_DIR="$W/data" LOOM_SOURCE_REPO="$W/corpus" LOOM_SOURCE_REF=origin/HEAD \
        LOOM_STATE_DIR="$W/state" STUB_LOG="$W/stub.log" bash "$W/home/deploy/loom-nightly-promotion.sh" >"$W/out" 2>&1
    RC=$?
    if [[ -n "${TEST_VERBOSE:-}" ]]; then sed 's/^/    | /' "$W/out" | tail -n 12; fi
}
workflow() { # workflow FILE TAG SHA
    cat >"$1" <<YML
env:
  ONTOMARK_RELEASE_REPO: DreamLab-AI/ontomark
  ONTOMARK_RELEASE_TAG: $2
  ONTOMARK_ASSET: ontomark-x86_64-unknown-linux-gnu
  ONTOMARK_SHA256: $3
YML
}

# 1. corpus pin used, hash-only detached checkout, stdout of the stub kept out of the way
new_world a "" ; workflow "$T/wf1.yml" v0.15.0 "$NEW_SHA"
cp "$T/wf1.yml" "$W/corpus/.github/workflows/publish.yml" 2>/dev/null || { mkdir -p "$W/corpus/.github/workflows"; cp "$T/wf1.yml" "$W/corpus/.github/workflows/publish.yml"; }
git -C "$W/corpus" add -A; git -C "$W/corpus" commit -q -m pin; git -C "$W/corpus" push -q origin HEAD:main 2>/dev/null
git -C "$W/corpus" remote set-head origin main >/dev/null 2>&1
mkdir -p "$W/state/ontomark/v0.15.0"; cp "$W/stub-new" "$W/state/ontomark/v0.15.0/ontomark"
WORLD_A="$W"
nightly "$W" STUB_ID=new
check "corpus pin: run succeeds" test "$RC" = 0
check "corpus pin: log names the tag and the revision it came from" grep -q "ontomark pin v0.15.0 from .*:.github/workflows/publish.yml" "$W/out"
check "corpus pin: the v0.15.0 tool ran, not the local v0.9.0" grep -q "stub-ontomark new head=$(git -C "$W/corpus" rev-parse origin/main) detached=yes" "$W/stub.log"
check "corpus pin: the tool's stdout stays out of the log" bash -c "! grep -q STDOUT-STATS-NOISE '$W/out'"
check "corpus pin: no last-failure after success" test ! -e "$W/state/last-failure"

# 1b. the build flags are those of visionGraph's publish workflow, plus --with-rvdb.
# This corpus has no ontology/profile/profile.yaml, so no --profile is passed.
ARGS="$(grep '^args:' "$W/stub.log" | tail -n 1)"
for flag in "--vault all" "--out " "--publish-out " "--with-markdown-mirror" "--certificate-out " "--stats" "--with-rvdb"; do
    check "corpus pin: build passes ${flag% }" grep -q -- " $flag" <<<"$ARGS"
done
check "corpus pin: no profile file, no --profile" bash -c "! grep -q -- ' --profile' <<<'$ARGS'"

# 1c. a corpus revision with a profile file is built with it, as its publish workflow does
mkdir -p "$W/corpus/ontology/profile"; echo 'name: test' >"$W/corpus/ontology/profile/profile.yaml"
git -C "$W/corpus" add -A; git -C "$W/corpus" commit -q -m profile; git -C "$W/corpus" push -q origin HEAD:main 2>/dev/null
: >"$W/stub.log"
nightly "$W" STUB_ID=new
ARGS="$(grep '^args:' "$W/stub.log" | tail -n 1)"
check "profile: run succeeds" test "$RC" = 0
check "profile: --profile names the clone's ontology/profile/profile.yaml, before the subcommand" \
    grep -Eq -- "^args: --repo [^ ]+/src --profile [^ ]+/src/ontology/profile/profile\.yaml build " <<<"$ARGS"

# 2. override: LOOM_ONTOMARK_PIN=local uses the script's own pin
: >"$W/stub.log"; rm -rf "$W/state/bundles"/[0-9a-f]*
nightly "$W" STUB_ID=local LOOM_ONTOMARK_PIN=local
check "local override: ran the v0.9.0 pin" grep -q "ontomark pin v0.9.0 from deploy/ontomark-release.env" "$W/out"

# 3. a failing build is visible and non-zero
: >"$W/stub.log"
nightly "$W" STUB_ID=new STUB_FAIL=1
check "failed build: non-zero exit" test "$RC" != 0
check "failed build: stderr tail in the log line" grep -q "ontomark build: ontomark: ontology/vocabulary.yaml: working_types: invalid type" "$W/out"
check "failed build: only the stderr tail is replayed (noise line 1 is not)" bash -c "! grep -q 'noise line 1\$' '$W/out' && grep -q 'noise line 100' '$W/out'"
check "failed build: last-failure written" grep -q "working_types: invalid type" "$W/state/last-failure"
check "failed build: last-failure names step, tool and revision" bash -c "grep -q '^step=ontomark build' '$W/state/last-failure' && grep -q '^ontomark=v0.15.0' '$W/state/last-failure' && grep -q '^generation=visionGraph@' '$W/state/last-failure'"
check "failed build: scratch build directory removed" test -z "$(ls -A "$W/state/bundles" 2>/dev/null | grep '^\.build-' || true)"
: >"$W/stub.log"
nightly "$W" STUB_ID=new
check "recovery: next success removes last-failure" test ! -e "$W/state/last-failure"

# 3b. a failing later step is also visible
nightly "$W" STUB_ID=new STUB_PROMOTE_VAULT_BUILD_RC=2
check "failed promote_vault_build: non-zero exit and last-failure" bash -c "test $RC = 2 && grep -q '^step=promote_vault_build' '$W/state/last-failure'"
rm -f "$W/state/last-failure"

# 4. tag without a checksum: refuse, run nothing
new_world b "" ; mkdir -p "$W/corpus/.github/workflows"
printf 'env:\n  ONTOMARK_RELEASE_TAG: v0.15.0\n  ONTOMARK_ASSET: x\n' >"$W/corpus/.github/workflows/publish.yml"
git -C "$W/corpus" add -A; git -C "$W/corpus" commit -q -m nosha; git -C "$W/corpus" push -q origin HEAD:main 2>/dev/null
git -C "$W/corpus" remote set-head origin main >/dev/null 2>&1
nightly "$W" STUB_ID=x
check "tag without sha: refused" test "$RC" != 0
check "tag without sha: clear message" grep -q "names an ontomark tag but no valid sha256" "$W/out"
check "tag without sha: no tool ran" test ! -s "$W/stub.log"

# 4b. the corpus may choose the version but not the repository, nor a path-like tag or asset
for case in "repo|ONTOMARK_RELEASE_REPO: Evil/ontomark|names release repository" \
            "tag|ONTOMARK_RELEASE_TAG: v1/../../x|is not a release tag" \
            "asset|ONTOMARK_ASSET: ../../bin/sh|is not a plain file name"; do
    IFS='|' read -r name line msg <<<"$case"
    new_world "bad-$name" ""; mkdir -p "$W/corpus/.github/workflows"
    workflow "$W/corpus/.github/workflows/publish.yml" v0.15.0 "$NEW_SHA"
    key="${line%%:*}"; sed -i "/$key:/d" "$W/corpus/.github/workflows/publish.yml"; echo "  $line" >>"$W/corpus/.github/workflows/publish.yml"
    git -C "$W/corpus" add -A; git -C "$W/corpus" commit -q -m bad; git -C "$W/corpus" push -q origin HEAD:main 2>/dev/null
    git -C "$W/corpus" remote set-head origin main >/dev/null 2>&1
    nightly "$W" STUB_ID=x
    check "corpus naming a bad $name: refused" bash -c "test $RC != 0 && grep -q '$msg' '$W/out' && test ! -s '$W/stub.log'"
done

# 5. corpus revision with no workflow: falls back to the local pin
new_world c ""
nightly "$W" STUB_ID=local
check "no corpus pin: falls back to local pin" grep -q "ontomark pin v0.9.0 from deploy/ontomark-release.env" "$W/out"
check "no corpus pin: run succeeds" test "$RC" = 0

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
((FAIL == 0))
