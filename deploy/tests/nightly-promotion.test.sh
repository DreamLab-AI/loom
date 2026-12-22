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
prev=""
for a in "$@"; do [[ "$prev" == --profile ]] && echo "profile: $a $(cat "$a")" >>"$STUB_LOG"; prev="$a"; done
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
    echo '# another build' >>"$W/stub-local" # so the two stubs differ in sha256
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
    # the releases this Loom allows: both stubs
    cat >"$W/home/deploy/ontomark-allowed.txt" <<LIST
# tag asset sha256
v0.9.0 ontomark-x86_64-unknown-linux-gnu $(sha_of "$W/stub-local")
v0.15.0 ontomark-x86_64-unknown-linux-gnu $NEW_SHA
LIST
}
commit_corpus() { # commit_corpus MESSAGE: commit and push what is in the corpus checkout
    git -C "$W/corpus" add -A; git -C "$W/corpus" commit -q -m "$1"
    git -C "$W/corpus" push -q origin HEAD:main 2>/dev/null
    git -C "$W/corpus" remote set-head origin main >/dev/null 2>&1
}
corpus_pin() { # corpus_pin TAG SHA: the corpus's publish workflow pins this release
    mkdir -p "$W/corpus/.github/workflows"
    workflow "$W/corpus/.github/workflows/publish.yml" "$1" "$2"
    commit_corpus "pin $1"
}
# Every command on the PATH but gh, for the curl branch, and a directory whose
# gh "downloads" $STUB_DOWNLOAD. Neither gh nor curl here reaches the network.
mkdir -p "$T/nogh" "$T/withgh"
cat >"$T/withgh/gh" <<'STUB'
#!/usr/bin/env bash
echo "gh $*" >>"${STUB_LOG:?}.download"
while (($#)); do case "$1" in --dir) dir="$2" ;; --pattern) asset="$2" ;; esac; shift; done
cp "${STUB_DOWNLOAD:?}" "$dir/$asset"
STUB
cat >"$T/withgh/curl" <<'STUB'
#!/usr/bin/env bash
echo "curl $*" >>"${STUB_LOG:?}.download"
while (($#)); do [[ "$1" == -o ]] && out="$2"; shift; done
cp "${STUB_DOWNLOAD:?}" "$out"
STUB
chmod +x "$T/withgh/gh" "$T/withgh/curl"
IFS=: read -ra path_dirs <<<"$PATH"
for dir in "${path_dirs[@]}"; do
    for exe in "$dir"/*; do
        name="${exe##*/}"
        [[ "$name" == gh || "$name" == curl || -e "$T/nogh/$name" || ! -x "$exe" ]] || ln -s "$exe" "$T/nogh/$name"
    done
done
cp "$T/withgh/curl" "$T/nogh/curl"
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
check "tag without sha: last-failure and the record" bash -c "grep -q '^step=ontomark pin' '$W/state/last-failure' && grep -q pin_unusable '$W/state/bundles/nightly-status.json'"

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
    check "corpus naming a bad $name: last-failure and the record" bash -c "grep -q '^step=ontomark pin' '$W/state/last-failure' && grep -q pin_unusable '$W/state/bundles/nightly-status.json'"
done

# 5. corpus revision with no workflow: falls back to the local pin
new_world c ""
nightly "$W" STUB_ID=local
check "no corpus pin: falls back to local pin" grep -q "ontomark pin v0.9.0 from deploy/ontomark-release.env" "$W/out"
check "no corpus pin: run succeeds" test "$RC" = 0

# 6. the corpus chooses among the releases this Loom allows, and no others
new_world unlisted ""; corpus_pin v0.99.0 "$NEW_SHA"
nightly "$W" STUB_ID=x PATH="$T/withgh:$PATH" STUB_DOWNLOAD="$W/stub-new"
check "unlisted release: refused" test "$RC" != 0
check "unlisted release: says which list to change" grep -q "ontomark-allowed.txt" "$W/out"
check "unlisted release: nothing downloaded and nothing run" test ! -e "$W/stub.log.download" -a ! -e "$W/stub.log"
check "unlisted release: last-failure names it" bash -c "grep -q '^step=ontomark pin' '$W/state/last-failure' && grep -q '^ontomark=v0.99.0' '$W/state/last-failure'"

STATUS=state/bundles/nightly-status.json
check "unlisted release: the service is told, by code" test "$(cat "$W/$STATUS" 2>/dev/null)" = '{"refusals":1,"code":"release_not_allowed"}'
check "unlisted release: the record names nothing the corpus chose" bash -c "test -s '$W/$STATUS' && ! grep -q 'v0.99.0' '$W/$STATUS'"
check "unlisted release: the service's user can read it" test "$(stat -c %a "$W/$STATUS" 2>/dev/null)" = 644
nightly "$W" STUB_ID=x
check "unlisted release, again: counted" test "$(cat "$W/$STATUS" 2>/dev/null)" = '{"refusals":2,"code":"release_not_allowed"}'
echo 'damaged' >"$W/$STATUS"; nightly "$W" STUB_ID=x
check "a damaged record is replaced" test "$(cat "$W/$STATUS")" = '{"refusals":1,"code":"release_not_allowed"}'
# a failure before the pin is read says nothing about the refusal
mv "$W/origin.git" "$W/away.git"; nightly "$W" STUB_ID=x; mv "$W/away.git" "$W/origin.git"
check "a failed fetch leaves the record" grep -q release_not_allowed "$W/$STATUS"
corpus_pin v0.15.0 "$NEW_SHA"; mkdir -p "$W/state/ontomark/v0.15.0"; cp "$W/stub-new" "$W/state/ontomark/v0.15.0/ontomark"
nightly "$W" STUB_ID=new STUB_FAIL=1
check "an accepted release clears the record, even when its build fails" test "$RC" != 0 -a ! -e "$W/$STATUS" -a -e "$W/state/last-failure"

# the corpus goes back to what is installed: nothing is refused any more
new_world reverted ""; corpus_pin v0.99.0 "$NEW_SHA"
nightly "$W" STUB_ID=x
check "before the corpus goes back: refused" test -e "$W/$STATUS" -a -e "$W/state/last-failure"
printf '#!/usr/bin/env bash\necho "{\\"generation\\":\\"visionGraph@%s\\"}"\n' "$(git -C "$W/corpus" rev-parse HEAD)" >"$W/home/target/release/reload_published_generation"
nightly "$W" STUB_ID=x
check "already installed: exits 0 and clears both records" test "$RC" = 0 -a ! -e "$W/$STATUS" -a ! -e "$W/state/last-failure"

# a line taken out of use by a comment allows nothing
new_world commented ""; corpus_pin v0.15.0 "$NEW_SHA"
sed -i 's/^v0.15.0/# v0.15.0/' "$W/home/deploy/ontomark-allowed.txt"
nightly "$W" STUB_ID=x PATH="$T/withgh:$PATH" STUB_DOWNLOAD="$W/stub-new"
check "commented-out release: refused" bash -c "test $RC != 0 && test ! -e '$W/stub.log'"

# a listed tag with another digest: a tool of the corpus author's own, hash and all
new_world otherhash ""
make_stub_ontomark "$W/stub-evil"; echo '# changed' >>"$W/stub-evil"
corpus_pin v0.15.0 "$(sha_of "$W/stub-evil")"
mkdir -p "$W/state/ontomark/v0.15.0"; cp "$W/stub-evil" "$W/state/ontomark/v0.15.0/ontomark"
nightly "$W" STUB_ID=evil PATH="$T/withgh:$PATH" STUB_DOWNLOAD="$W/stub-evil"
check "listed tag, another sha256: refused" test "$RC" != 0
check "listed tag, another sha256: the tool is not run" test ! -e "$W/stub.log"

# a listed digest under another asset name
new_world otherasset ""; corpus_pin v0.15.0 "$NEW_SHA"
sed -i 's/ONTOMARK_ASSET:.*/ONTOMARK_ASSET: something-else/' "$W/corpus/.github/workflows/publish.yml"; commit_corpus asset
nightly "$W" STUB_ID=x PATH="$T/withgh:$PATH" STUB_DOWNLOAD="$W/stub-new"
check "listed tag and sha256, another asset: refused" bash -c "test $RC != 0 && test ! -e '$W/stub.log'"

# no list: nothing is allowed
new_world nolist ""; corpus_pin v0.15.0 "$NEW_SHA"; rm "$W/home/deploy/ontomark-allowed.txt"
nightly "$W" STUB_ID=x PATH="$T/withgh:$PATH" STUB_DOWNLOAD="$W/stub-new"
check "no allowed list: refused" bash -c "test $RC != 0 && test ! -e '$W/stub.log'"

# the repository is the Loom's even when everything else about the pin is allowed
new_world repo ""; corpus_pin v0.15.0 "$NEW_SHA"
sed -i 's|ONTOMARK_RELEASE_REPO:.*|ONTOMARK_RELEASE_REPO: Evil/ontomark|' "$W/corpus/.github/workflows/publish.yml"; commit_corpus repo
mkdir -p "$W/state/ontomark/v0.15.0"; cp "$W/stub-new" "$W/state/ontomark/v0.15.0/ontomark"
nightly "$W" STUB_ID=x
check "another release repository: refused although the tool is cached and allowed" \
    bash -c "test $RC != 0 && grep -q 'names release repository Evil/ontomark' '$W/out' && test ! -e '$W/stub.log'"

# 7. what is downloaded is checked, and comes from the Loom's repository
for via in gh curl; do
    if [[ "$via" == gh ]]; then path="$T/withgh:$PATH"; else path="$T/nogh"; fi
    new_world "dl-$via" ""; corpus_pin v0.15.0 "$NEW_SHA"
    nightly "$W" STUB_ID=new PATH="$path" STUB_DOWNLOAD="$W/stub-new"
    check "download by $via: the right asset is installed and run" \
        bash -c "test $RC = 0 && grep -q 'stub-ontomark new' '$W/stub.log' && cmp -s '$W/stub-new' '$W/state/ontomark/v0.15.0/ontomark'"
    check "download by $via: from the Loom's repository" grep -Eq "^$via .*DreamLab-AI/ontomark" "$W/stub.log.download"

    new_world "dl-bad-$via" ""; corpus_pin v0.15.0 "$NEW_SHA"
    nightly "$W" STUB_ID=x PATH="$path" STUB_DOWNLOAD="$W/stub-local"
    check "download by $via: another sha256 is refused" \
        bash -c "test $RC != 0 && grep -q 'does not match the pinned sha256' '$W/out'"
    check "download by $via: last-failure and the record" bash -c "grep -q '^step=ontomark download' '$W/state/last-failure' && grep -q download_mismatch '$W/state/bundles/nightly-status.json'"
    check "download by $via: and neither run nor kept" \
        bash -c "test ! -e '$W/stub.log' && test ! -e '$W/state/ontomark/v0.15.0/ontomark' && ! ls -A '$W/state/ontomark' | grep -q '^\.download'"
done

# 8. a cached tool that is no longer the pinned one is replaced, never run
new_world cached ""; corpus_pin v0.15.0 "$NEW_SHA"
make_stub_ontomark "$W/tampered"; echo 'echo tampered >>"$STUB_LOG"' >>"$W/tampered"
mkdir -p "$W/state/ontomark/v0.15.0"; cp "$W/tampered" "$W/state/ontomark/v0.15.0/ontomark"
nightly "$W" STUB_ID=new PATH="$T/withgh:$PATH" STUB_DOWNLOAD="$W/stub-new"
check "altered cached tool: fetched again and not run" \
    bash -c "test $RC = 0 && test -s '$W/stub.log.download' && ! grep -q tampered '$W/stub.log' && cmp -s '$W/stub-new' '$W/state/ontomark/v0.15.0/ontomark'"

# 9. the profile is the regular file in the clone of the revision, nothing else
new_world profile ""; corpus_pin v0.15.0 "$NEW_SHA"
mkdir -p "$W/state/ontomark/v0.15.0"; cp "$W/stub-new" "$W/state/ontomark/v0.15.0/ontomark"
mkdir -p "$W/corpus/ontology/profile"; echo 'name: committed' >"$W/corpus/ontology/profile/profile.yaml"; commit_corpus profile
echo 'name: edited in the checkout' >"$W/corpus/ontology/profile/profile.yaml"
nightly "$W" STUB_ID=new
check "profile: read from the clone, not the checkout beside it" \
    bash -c "test $RC = 0 && grep '^profile:' '$W/stub.log' | tail -n 1 | grep -q '^profile: .*/bundles/\.build-[^ ]*/src/ontology/profile/profile.yaml name: committed$'"
check "profile: its sha256 is in the log" \
    grep -q "profile sha256 $(printf 'name: committed\n' | sha256sum | cut -d' ' -f1)" "$W/out"
echo 'name: outside' >"$W/outside.yaml"
for link in file directory dangling; do
    git -C "$W/corpus" rm -rq --cached ontology; rm -rf "$W/corpus/ontology"; : >"$W/stub.log"
    case "$link" in
        file) mkdir -p "$W/corpus/ontology/profile"; ln -s "$W/outside.yaml" "$W/corpus/ontology/profile/profile.yaml" ;;
        directory) mkdir -p "$W/elsewhere" "$W/corpus/ontology"; cp "$W/outside.yaml" "$W/elsewhere/profile.yaml"
            ln -s "$W/elsewhere" "$W/corpus/ontology/profile" ;;
        dangling) mkdir -p "$W/corpus/ontology/profile"; ln -s /nonexistent/profile.yaml "$W/corpus/ontology/profile/profile.yaml" ;;
    esac
    commit_corpus "$link"
    nightly "$W" STUB_ID=new
    check "profile through a symbolic link ($link): refused, nothing built" \
        bash -c "test $RC != 0 && grep -q 'symbolic link' '$W/out' && test ! -s '$W/stub.log'"
    check "profile through a symbolic link ($link): last-failure and the record" \
        bash -c "grep -q '^step=build profile' '$W/state/last-failure' && grep -q 'symbolic link' '$W/state/last-failure' && grep -q profile_link '$W/state/bundles/nightly-status.json'"
    rm -f "$W/state/last-failure" "$W/state/bundles/nightly-status.json"
done

# 10. every run says when it started and how it ended
last() { # last WORLD FIELD-VALUE: the run record of WORLD holds it, whole and well formed
    grep -qxE '\{"started_at":[0-9]+,"result":"[a-z]+","ok_at":([0-9]+|null)\}' "$1/state/bundles/nightly-last-run.json" \
        && grep -qF -- "$2" "$1/state/bundles/nightly-last-run.json"
}
new_world runs ""; corpus_pin v0.99.0 "$NEW_SHA"
began="$(date +%s)"; nightly "$W" STUB_ID=x
check "run record: refused, never ok" last "$W" '"result":"refused","ok_at":null'
at="$(sed -n -E 's/.*"started_at":([0-9]+).*/\1/p' "$W/state/bundles/nightly-last-run.json" 2>/dev/null)"
check "run record: when it started" test "${at:-0}" -ge "$began" -a "${at:-0}" -le "$(date +%s)"
check "run record: the service's user can read it" test "$(stat -c %a "$W/state/bundles/nightly-last-run.json" 2>/dev/null)" = 644
corpus_pin v0.15.0 "$NEW_SHA"; mkdir -p "$W/state/ontomark/v0.15.0"; cp "$W/stub-new" "$W/state/ontomark/v0.15.0/ontomark"
sed "s|^echo \"STDOUT|cp '$W/state/bundles/nightly-last-run.json' '$W/during'; &|" -i "$W/state/ontomark/v0.15.0/ontomark"
sed -i "s/$NEW_SHA/$(sha_of "$W/state/ontomark/v0.15.0/ontomark")/" "$W/home/deploy/ontomark-allowed.txt"
corpus_pin v0.15.0 "$(sha_of "$W/state/ontomark/v0.15.0/ontomark")"
nightly "$W" STUB_ID=new
check "run record: running while it builds" grep -q '"result":"running"' "$W/during"
check "run record: installed" bash -c "test $RC = 0 && grep -qE '\"result\":\"installed\",\"ok_at\":[0-9]+' '$W/state/bundles/nightly-last-run.json'"
check "run record: the scratch directory is still removed" bash -c "! ls -A '$W/state/bundles' | grep -q '^\.build'"
ok_at="$(sed -n -E 's/.*("ok_at":[0-9]+).*/\1/p' "$W/state/bundles/nightly-last-run.json" 2>/dev/null)"
nightly "$W" STUB_ID=new STUB_FAIL=1
check "run record: a failed build keeps when it last went well" last "$W" "\"result\":\"failed\",${ok_at:-none}"
mv "$W/origin.git" "$W/away.git"; nightly "$W" STUB_ID=x; mv "$W/away.git" "$W/origin.git"
check "run record: a failed fetch" last "$W" '"result":"failed"'
mv "$W/home/target/release/promote_generation" "$W/pg"; rm "$W/state/bundles/nightly-last-run.json"
nightly "$W" STUB_ID=x; mv "$W/pg" "$W/home/target/release/promote_generation"
check "run record: a missing tool" last "$W" '"result":"failed"'
( exec 9>"$W/state/nightly.lock"; flock -n 9; nightly "$W" STUB_ID=x )
check "run record: another run holds the lock" last "$W" '"result":"locked"'
printf '#!/usr/bin/env bash\necho "{\\"generation\\":\\"visionGraph@%s\\"}"\n' "$(git -C "$W/corpus" rev-parse HEAD)" >"$W/home/target/release/reload_published_generation"
nightly "$W" STUB_ID=x
check "run record: already installed" bash -c "test $RC = 0 && grep -qE '\"result\":\"current\",\"ok_at\":[0-9]+' '$W/state/bundles/nightly-last-run.json'"

# 11. the shipped list is well formed and holds the shipped fallback pin
# shellcheck source=deploy/ontomark-release.env
source "$DEPLOY/ontomark-release.env"
check "shipped list: every entry is a tag, an asset and a sha256" \
    bash -c "test -s '$DEPLOY/ontomark-allowed.txt' && ! grep -vE '^(#.*|)$' '$DEPLOY/ontomark-allowed.txt' | grep -vqE '^v[0-9][0-9A-Za-z.+-]* [A-Za-z0-9][A-Za-z0-9._-]* [0-9a-f]{64}$'"
check "shipped list: holds deploy/ontomark-release.env" \
    grep -qxF "$ONTOMARK_RELEASE_TAG $ONTOMARK_ASSET $ONTOMARK_SHA256" "$DEPLOY/ontomark-allowed.txt"

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
((FAIL == 0))
