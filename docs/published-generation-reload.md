# Published generation reload

<!-- lands with ontomark step 10 -->
> Promotion (building, validating, installing and recording a generation) is documented in
> [§ Promotion and rollback](#promotion-and-rollback) below; this binary only reloads what is
> already installed.

The `reload_published_generation` binary (crate `loom-facade`) is the once-per-tick transition from a
**complete published bundle** to a **verified served bundle**. The example user
timer runs every five minutes. It is supplied but not installed or enabled.

The publisher must first produce canonical `data/.generation.json` covering all
six artefacts: scaffold/prose indexes, asserted/inferred Turtle, semantic RVDB and
its generation sidecar. Every digest and size must match. The semantic sidecar
must declare the same generation, bge-small-en-v1.5 and 384 dimensions. A legacy
four-file mirror is insufficient and is rejected before a restart. This binary
does not relabel/re-embed an old RVDB, download content, promote files, or attest
that upstream public-export privacy is correct.

The marker check is the one in `loom-facade::mirror` (`parse_marker_strict`, the strict
side of the reader the server itself uses); there is no second copy of it in Python.
The strict side refuses what the server's lenient reader would tolerate: a malformed
artefact entry, a missing or mistyped C3 field, an id that does not exactly name its commit, or a legacy
marker without a `generation`. Dirty C3 builds (`visionGraph@<sha>-dirty`) are
refused for activation: publish from a clean source checkout. The marker is accepted in either shape (ADR-141). An `ontomark build`
marker — the one the corpus build writes, versioned by the bundle manifest — carries `id: "visionGraph@<sha>"`,
`commit`, `content_digest`, `generated_at`, `class_count`, `page_count`,
`vocabulary_version`, `stale_after` and an artefact **list**; each C3 field is
required once `id` is present and the id must name its own commit. `content_digest`
identifies the source corpus the bundle was built from; it is carried, not compared,
and a declared value that differs from the recomputed artefact digest is discarded,
not refused.
What is served and proved is the artefact digest recomputed from the individually
verified files. A legacy mirror marker
(`generation: "<ISO stamp>"` and an artefact **map**) is still accepted, because
the live node carries one until the first vault-build promotion.

For the HP checkout layout, the supplied user service explicitly runs compose
`up --no-deps --force-recreate loom`; it does not restart the model or
other services. Adjust the reviewed absolute paths before installing it elsewhere.
The old image and generation must remain available for operator rollback. Run one
manual tick with the same arguments and inspect the receipt before enabling the
timer. The reload tick never rolls back; the start-up fallback (see § Start-up fallback) is a
separate, loudly reported mechanism.

The transition refuses incomplete, hash-mismatched, indirect or in-flight
publication, serialises invocations using a lock, and writes a pending receipt
before reload. It verifies the same on-disk bundle again and polls the server for
the expected loaded digest, matching graph/semantic generation and valid embedding
qualification. It checks the disk again after each successful probe, including
the already-serving case, before atomically writing `state: served`. A failed command,
timeout or concurrent publication leaves pending state and a non-zero process exit;
the next tick retries. An already matching service is not restarted. No shell is
used to interpret the reload argument list; the command after `--` is run as given and
is killed if it outlives `--timeout`.

Exit status: `0` after printing `current` (already serving) or `reloaded`; `1` for a
refused bundle, a failed or timed-out restart, a service that never proves the bundle,
or a lock held by another tick; `2` for a usage error (a missing flag or command, or a
`--timeout` outside 1..300, default 60). The receipt is `{"content_digest", "generation",
"state"}`, written atomically with mode 0600 next to a `<receipt>.lock` file.

`reload_published_generation verify --data-dir DIR` runs the bundle check alone (no lock,
receipt, probe or restart), prints `{"content_digest", "generation"}` and exits `0` or
`1`. The publishing steps below use it before copying to HP.

## When to enable the timer

The precondition is a single event (PRD sovereign-corpus Q8): **the first clean
promotion of an `ontomark build` bundle** — a complete six-artefact
`.generation.json` in the bundle-manifest shape, promoted into `data/`, verified by
one manual tick whose receipt reads `served`, and serving a generation no older
than the raw vault it replaces. Until that has happened the timer stays off: the
previous blocker was that the published bundle (graph 2026-08-22, semantic
2026-08-17) was both mixed and staler than the corpus on disk, and an automatic
reloader cannot improve a bundle that should not be served at all.

Build the binary on the node (`cargo build --release -p loom-facade --bin
reload_published_generation`), run the manual tick first and read the receipt:

```bash
~/githubs/loom/target/release/reload_published_generation \
  --data-dir ~/githubs/loom/data \
  --receipt  ~/.local/state/loom/reload.json \
  --url      http://127.0.0.1:8084 \
  -- /usr/bin/docker compose -f ~/githubs/loom/deploy/compose.profile-a.yml \
       up -d --no-deps --force-recreate loom
jq . ~/.local/state/loom/reload.json      # expect {"state": "served", …}
```

Then, and only then, install and enable the supplied user units on the HP node:

```bash
install -Dm644 ~/githubs/loom/deploy/loom-generation-reload.service \
  ~/.config/systemd/user/loom-generation-reload.service
install -Dm644 ~/githubs/loom/deploy/loom-generation-reload.timer \
  ~/.config/systemd/user/loom-generation-reload.timer
systemctl --user daemon-reload
systemctl --user enable --now loom-generation-reload.timer
loginctl enable-linger "$USER"            # ticks without an open session
systemctl --user list-timers loom-generation-reload.timer
journalctl --user -u loom-generation-reload.service -n 50
```

To stop it again: `systemctl --user disable --now loom-generation-reload.timer`.

Isolated tests in `loom-facade` (`reload_published_generation`, `mirror_generation`,
`adr141_generation_and_ledger`)
exercise success, no-op, refusal and failure-state handling across both marker
shapes. Reloading is an implemented transition;
producing a valid new upstream bundle and activating it remain distinct work.

## Publishing a new generation

The timer reloads what is already in `data/`; it never builds or fetches. A node
therefore follows `visionGraph` only as fast as someone publishes. One publication
has three steps, all on the Loom's host, and the nightly promotion runs them.

<!-- lands with ontomark step 10 -->
**1. Build** on the Loom's host from a clean `visionGraph` checkout with a released `ontomark`.
`deploy/loom-nightly-promotion.sh` does steps 1 to 3 every night; this is the same work by
hand. Pin `ontomark` to a release tag and checksum, never to a branch, and confirm
`ontomark --version` reports the release's CLI version. The release pin file
`deploy/ontomark-release.env` pins the published Linux x86-64 asset (tag and sha256). Read
the file, not this document, for the current pin. The typed serving readers use the
`ontomark-compile` crate from the same release line with its reasoner disabled. The paths
below are the nightly's defaults for the HP checkout layout (`~/githubs/loom`,
`~/githubs/visionGraph`, `~/.local/state/loom`). The Agentbox workspace this section used to
build in is retired, and so is the `vault` binary it baked, which could not produce a
promotable bundle.

```bash
source deploy/ontomark-release.env
PUB=~/.local/state/loom/manual
mkdir -p "$PUB/ontomark/bin"
gh release download "$ONTOMARK_RELEASE_TAG" --repo "$ONTOMARK_RELEASE_REPO" \
  --pattern "$ONTOMARK_ASSET" --dir "$PUB/ontomark"
printf '%s  %s\n' "$ONTOMARK_SHA256" "$PUB/ontomark/$ONTOMARK_ASSET" | sha256sum --check --strict
install -m755 "$PUB/ontomark/$ONTOMARK_ASSET" "$PUB/ontomark/bin/ontomark"
git -C ~/githubs/visionGraph fetch --quiet origin
SHA=$(git -C ~/githubs/visionGraph rev-parse origin/HEAD)
git clone --quiet --shared --no-checkout ~/githubs/visionGraph "$PUB/src-$SHA"
git -C "$PUB/src-$SHA" checkout --quiet --detach "$SHA"
# The flags of visionGraph's publish workflow, plus --with-rvdb (Loom only); see the
# comment above the build in deploy/loom-nightly-promotion.sh for what each does.
$PUB/ontomark/bin/ontomark --repo "$PUB/src-$SHA" \
  --profile "$PUB/src-$SHA/ontology/profile/profile.yaml" build \
  --vault all --out "$PUB/$SHA" --publish-out "$PUB/publish-$SHA" \
  --with-markdown-mirror --certificate-out "$PUB/$SHA/certificate" --stats \
  --with-rvdb >"$PUB/build-$SHA.out"
```

`data/` in the output holds the Loom bundle, with `.generation.json` listing its
artefacts by path relative to `data/`. `--with-rvdb` calls the embedder at
`ONTOMARK_EMBED_ENDPOINT` (default: the estate's own embedding host, port 9997).

**2. Make the semantic artefact and verify**, in its own process:

```bash
cd ~/githubs/loom
cargo build --release -p loom-vector-ruvector --bin promote_vault_build
cargo build --release -p loom-facade --bin promote_generation --bin reload_published_generation
target/release/promote_vault_build --data "$PUB/$SHA/data"
target/release/reload_published_generation verify --data-dir "$PUB/$SHA/data"
```

**3. Install** with `promote_generation` (next section), which validates the bundle, installs
it under the in-flight marker with the marker renamed last, and logs it. Never copy files
into `data/` by hand: `data/` also holds `ledger.jsonl`, the attestation chain, and
`promotions.jsonl`.

```bash
target/release/promote_generation --bundle "$PUB/$SHA/data" --data-dir ~/githubs/loom/data \
  --source-repo ~/githubs/visionGraph --log ~/githubs/loom/data/promotions.jsonl \
  --promoted-by "$USER"
```

The next reload tick, or a manual one, then restarts `loom` and writes `served`.

## Promotion and rollback

Promotion is the explicit, recorded step that puts a built bundle in service. It is
`promote_generation` (crate `loom-facade`), run nightly by `deploy/loom-nightly-promotion.sh`.

```bash
promote_generation --bundle DIR --data-dir DIR --source-repo DIR \
    [--log FILE] [--promoted-by NAME] [--allow-rollback]
```

`--bundle` is the `data/` directory `ontomark build` wrote (after `promote_vault_build`);
`--data-dir` is the directory the service reads; `--source-repo` is a visionGraph checkout.

**What it does, in order.** It takes a lock beside the log, validates the bundle without touching
`--data-dir`, compares it with what is installed, installs it, then logs it.

- Validation: the strict reload check (six artefacts, hashes and sizes, semantic sidecar,
  `visionGraph@<commit>` id), an `ontomark build` marker that declares its source commit, the
  scaffold and prose indexes and both Turtle files parse, and the commit exists in `--source-repo`.
  The semantic database is not opened (redb mutates it on open).
- Comparison: the same generation already installed prints `current <id>`, exits 0 and writes
  nothing. A bundle whose commit is a strict ancestor of the installed one is refused as older.
  So is one that cannot be ordered (the installed marker is legacy or its commit is not in the
  repository). `--allow-rollback` overrides both.
- Install: the existing `BundlePromoter` protocol: `.promotion-in-flight` sentinel, each artefact
  written beside as `<name>.incoming` and renamed, the marker renamed last. The marker adds
  `promoted_at` (UTC), `promoted_by` and `previous_generation`. The bundle directory is not modified.
- Log: one JSON line appended and fsynced.

Exit status: `0` after `promoted <id>` or `current <id>`; `1` for a refusal or failure; `2` for usage.
A refusal leaves the installed generation untouched. If the swap itself fails part-way (disk full),
the directory is left uncommitted, which the service and the reload tick both refuse; run
`promote_generation` again with a good bundle to repair it.

**Where the log is.** `<data-dir>/promotions.jsonl` unless `--log` says otherwise (the nightly uses
the default). Fields: `generation`, `source_repository`, `source_remote`, `commit`, `built_by`,
`promoted_at`, `promoted_by`, `previous_generation`, `content_digest`, `bundle`; and, when present,
`rejected_count`, `rejected_statements` (statements the graph store leaves out) and
`served_graph_digest`.

```bash
tail -n 3 ~/githubs/loom/data/promotions.jsonl | jq .
curl -s http://127.0.0.1:8084/health | jq '.generation | {id, promoted_at, promoted_by, previous_generation}'
```

**When it takes effect.** The running service never swaps bundles; it reports the generation it
loaded, and shows `serving_bundle.disk_matches_loaded: false` while a promoted one waits. The reload
timer restarts it within five minutes. Enable both timers (below), or run the reload tick by hand.

**Rollback.** Every line of the log names the `bundle` directory it was installed from, and the
nightly keeps the newest five under `~/.local/state/loom/bundles/<sha>/`. To go back to the
generation named in a line's `previous_generation`, find that id's bundle in the log and promote it
again with the flag, then reload:

```bash
BUNDLE=$(jq -r 'select(.generation=="visionGraph@<sha>") | .bundle' ~/githubs/loom/data/promotions.jsonl | tail -n 1)
~/githubs/loom/target/release/promote_generation --bundle "$BUNDLE" \
    --data-dir ~/githubs/loom/data --source-repo ~/githubs/visionGraph \
    --promoted-by "$USER" --allow-rollback
systemctl --user start loom-generation-reload.service     # or wait for the timer
```

The rollback is itself logged (`promoted_by` is you, `previous_generation` is the bad one). The
nightly will promote the newest commit again the next night; stop it first with
`systemctl --user disable --now loom-nightly-promotion.timer` if the rollback is meant to last.
A bundle that has been pruned cannot be re-promoted; rebuild it from its commit.

**The nightly** (`deploy/loom-nightly-promotion.sh`, with a user service and timer at 03:15 plus up
to ten minutes of delay) fetches visionGraph, resolves `origin/HEAD`, and exits 0 with `current` if
that generation is already installed and verifies. Otherwise it builds from a clean detached clone
with the `ontomark` release that the revision's own publish workflow names (tag and sha256; the
release repository stays the Loom's). `deploy/ontomark-release.env` is the fallback when the revision
names none, and the override with `LOOM_ONTOMARK_PIN=local`. Either way the release must be a line of
`deploy/ontomark-allowed.txt` (tag, asset, sha256): whoever can change the corpus can change that
workflow's tag and sha256 together, so the workflow only chooses among releases a reviewed change to
the Loom has allowed. **When visionGraph moves to a release that is not listed, the nightly refuses,
writes `last-failure` with `step=ontomark pin`, and the installed generation stays until the line is
added and the checkout updated.** So a new ontomark release needs its line there, with the asset's
sha256, **before** visionGraph moves to it: release ontomark, add the line in a reviewed change to
the Loom, update the nightly's checkout, then change visionGraph's pin. The profile must be a regular file of the revision; its sha256 is
logged, and a symbolic link on its path is refused. The binary is sha256-verified and cached
under `~/.local/state/loom/ontomark/<tag>/`. The nightly uses the flags below, builds the semantic database with
`promote_vault_build`,
renames the finished bundle to `~/.local/state/loom/bundles/<sha>` and runs `promote_generation`. The
build happens outside the data directory, so the service never sees a half-built bundle. It does not
restart the service.

**When the nightly refuses.** An unlisted release, an unusable pin, a download with the wrong
checksum and a linked build profile all leave the installed generation in place, so the service looks
healthy and slowly goes stale. Each run that refuses writes two files:

- `~/.local/state/loom/last-failure`: the step, the time and what was refused, for the operator on the host;
- `~/.local/state/loom/bundles/nightly-status.json`: how many runs in a row refused, and a code. The
  service reads it through its mount of that directory (`LOOM_RETAINED_BUNDLES_DIR`).

`GET /loom/generation` then answers `nightly: {"refused": true, "refusals": 3, "reason": "…"}` with a
fixed sentence per code, never text from the corpus. `GET /health` has one boolean,
`nightly_refused`. Both are `null` when the service cannot tell (no directory, or an unreadable
record), with the reason under `nightly.reason`. The record goes as soon as a run refuses nothing,
even if its build then fails, and when the newest revision is already installed. `false` does
**not** mean the nightly ran or succeeded; for that, read its last run.

**When the nightly stops running.** Every run writes `bundles/nightly-last-run.json` as it starts and
again as it ends, whatever became of it. `GET /loom/generation` shows it as `nightly.last_run`:
`started_at`, `age_seconds`, `result` (`installed`, `current`, `refused`, `failed`, `locked`, or
`running` while it runs or if it was killed) and `ok_at`, the start of the last run that ended
`installed` or `current`. The timer fires once a day with up to ten minutes of delay, so a monitor
should alert when:

- `age_seconds` is more than **93600** (26 hours): a night was missed;
- `ok_at` is more than **180000** seconds ago (50 hours): two nights in a row did not end well;
- `last_run` is `null` more than a day after this version was deployed: no run has left a record.

`result: "running"` for more than two hours means that the run was killed: the unit stops it at two.

**Build flags.** They are those of visionGraph's publish workflow (`.github/workflows/publish.yml`
on `origin/main`, step "ontomark build → artefacts + content staging"; no other workflow there
calls ontomark), plus one Loom addition:

```text
before: ontomark --repo CLONE build --out OUT --with-rvdb --stats
after:  ontomark --repo CLONE [--profile CLONE/ontology/profile/profile.yaml] \
            build --vault all --out OUT --publish-out WORK/publish \
            --with-markdown-mirror --certificate-out OUT/certificate --stats --with-rvdb
```

- From the publish workflow: `--profile`, passed only when the revision has that file.
- From the publish workflow: `--vault all`, `--out`, `--publish-out`, `--with-markdown-mirror`,
  `--certificate-out` (below `--out`, as in the workflow) and `--stats`. Only the paths differ: a
  private output directory, and the staging tree beside the bundle so it is not retained.
- Loom addition: `--with-rvdb`. The bundle check requires `ontology-corpus.rvdb` and its sidecar and
  `promote_vault_build` makes them from the records this flag emits; the publish workflow produces
  neither. It calls the embedder (`ONTOMARK_EMBED_ENDPOINT`, default
  `http://192.168.2.132:9997/v1/embeddings`).
- `--repo` only selects the clean clone. The workflow's `ontomark validate --vault all` and
  `ontomark repair bodies --vault all --check` are gates on the source, left to visionGraph's CI.
- The served bundle is unchanged by the new flags. Built both ways on visionGraph `a5b754af`, the
  marker's `class_count` (9595), `page_count`, `content_digest` and `ontology_digest` are identical, and
  the shared artefacts differ only in the build-time stamp. `--vault all` only widens the `publish/`
  staging to `working/`'s public pages (the ontology projections stay on `knowledge/`), and the nightly
  discards that staging. What the change buys is that the invocation is the published one.
- Cost: a retained bundle directory is now about 0.9 GB (markdown mirror and certificate included;
  `data/` is about 160 MB of it), so about 4.5 GB at the default; `LOOM_KEEP_BUNDLES` (default 5) bounds it.

Checked on 16 November 2026 with the real pinned `ontomark` v0.9.0 (asset sha256 verified against
`deploy/ontomark-release.env`) on a clone of visionGraph `a5b754af`: the build took under two minutes;
`promote_vault_build`, `promote_generation` into an empty data directory and
`reload_published_generation verify` all succeeded. The Loom installs the 21 artefacts the marker lists;
the certificate, markdown mirror and staging tree stay in the retained bundle, not in `data/`.

## What `/health` says about the graph that is served

`GET /health` reports three digests, and they mean different things:

| Field | What it is a digest of | Moves when |
|---|---|---|
| `generation.content_digest` | the artefact files of the whole bundle, as the build recorded them (`serving_bundle.identity.content_digest` is the one this process computed over the bytes it read) | any artefact byte changes |
| `generation.ontology_digest` (the tail of `graph.version_iri`) | the asserted graph the producer emitted, in the producer's own canonical form | the pages, the vocabulary or the emitter change the ontology |
| `graph.served_graph_digest` | the statements the graph store actually loaded: `sha256:<hex>` over one N-Triples line per statement, in parse order per file (`ontology.ttl`, then `ontology-inferred.ttl`), with blank nodes renamed `_:b0`, `_:b1`, ... by first appearance in the file and with every left-out statement excluded | the loaded statements change, including when a statement is left out |

The served digest never equals either bundle digest, even when nothing is left out: they are
different digests of different things, and the producer records no digest of the loaded
statements. It is stable for identical input bytes (blank-node labels from the parser, which vary
from load to load, are not part of it), so two nodes that load the same bundle report the same
value, and a node that left a statement out reports a different one from a node that did not.
Re-serialising the same graph differently gives a different digest: it is a digest of the input as
parsed, not of a canonical form of the graph.

A graph store loads a bundle's Turtle in one of three ways:

- **Whole.** `graph.rejected_statements` is `0` and `generation.partial` is `false`.
- **Refused.** A statement with an invalid IRI or language tag refuses the whole graph unless it is
  on the short allowlist below. That covers an invalid subject, predicate or datatype IRI (on any
  predicate), a blank-node subject, and an invalid object of any predicate not on the list:
  `skos:broader`, `vc:isPartOf`, `vc:hasPart`, `prov:wasDerivedFrom`, the `rdf:`, `rdfs:` and `owl:`
  terms, the deprecation and status predicates, and a predicate in a namespace nobody has met.
  `graph.available` is `false`, `graph.error` says only that the graph did not load, and SPARQL and
  label search fall back. The statement and why are in `GET /loom/generation` (which needs a caller
  token when tokens are on) under `graph.error`, cut to 300 characters, and in the start-up log. A
  promotion refuses the bundle.
- **In part.** A statement whose predicate is on the allowlist (`DROPPABLE_OBJECT_PREDICATES` in
  `loom-graph-oxigraph`: today `dcterms:source` alone, the one predicate the real bundle needs), whose
  subject is a named node and whose object is the invalid term (such as an unencoded `[` in a
  `dc:source` URL), and an `owl:Axiom` annotation of such a property whose `owl:annotatedTarget` is
  that IRI and whose other statements are citation detail (`vc:sourceLocator`, `vc:sourceRel`,
  `vc:sourceAt`; left out as a unit), are left out, up to 64. An annotation is a unit only when
  `owl:Axiom` is its one type and it has one property, one source and one target. A second type
  refuses the whole graph: it says the node is something else as well, and dropping the annotation
  would silently drop that. Then
  `graph.rejected_statements` is the exact count, `graph.partial`
  and `generation.partial` are `true`, and the MCP manifest's `degraded` list names `graph-partial`.
  The bundle digests still name the whole bundle. `/health` needs no token, so it gives the count
  and never the text of a statement; `GET /loom/generation` lists the first eight under
  `graph.rejected`, each cut to 300 characters.
- **Version.** `graph.version_iri` on `/health` is at most 200 characters of the corpus's
  `owl:versionIRI` (then `...`), with any character other than ASCII letters, digits and
  `-._~:/?#@%=&+` shown as `_`. `GET /loom/generation` has it as published, cut to 300 characters.

The promotion log line (`promote_generation`) carries `rejected_count`, every left-out statement as
`rejected_statements` (file, subject, predicate, object, reason) and `served_graph_digest`; all
three are absent when nothing was left out.

## What `/health` says about the producer, and when ontomark releases

`GET /health` reports `producer`: the ontomark CLI release in `deploy/ontomark-release.env` when this
binary was built (`ontomark_release`: what the nightly uses when visionGraph's workflow names none;
the release that built the served bundle is `generation.built_by`), the `ontomark-compile` crate the
workspace pins (`ontomark_compile`), the sha256 of the vendored adversarial fixture's `SHA256SUMS`
(`adversarial_fixture_manifest_sha256`), and `private_name_conformance_active`: whether
`tests/ontomark_adversarial_bundle.rs` `no_read_path_exports_a_private_name` runs for that pin.
While it does not, `producer.warning` says why and the service logs the same warning at start-up.
That test holds these values to the test file and the workspace manifest
(`health_reports_the_pinned_producer_and_whether_the_private_name_test_runs`), so they cannot
drift from what is tested.

Today (pin `v0.16.0`) the test is **not** active: 0.16.0 publishes a source `locator` naming a
private page as written (`vc:sourceLocator`), so the Loom serves that text over SPARQL wherever the
source's address loads. The ignored test would pass under 0.16.0 only because the fixture's one such
locator is on an address that does not load, so do not un-ignore it for passing;
`a_private_name_in_the_locator_of_a_loadable_source_leaks_exactly_while_we_say_so` pins the leak
itself, and fails when a new ontomark stops it. The vendored fixture
is an early copy (`SHA256SUMS` sha256 `cf8dba8c…112f`), from before ontomark's fail-closed
visibility ruling.

### When ontomark releases (checklist)

At the first ontomark release after 0.16.0 (the
fail-closed visibility rule, the staged-frontmatter redaction, the identity-IRI refusal and the
strict Turtle check), in one change:

1. Pin it: `deploy/ontomark-release.env` (tag, asset sha256), and the workspace
   `ontomark-compile` (and `ontomark-profile-estate`) in `Cargo.toml`; update
   `loom_facade::producer::ONTOMARK_COMPILE_PIN`.
2. Re-vendor the fixture: copy ontomark's `conformance/adversarial/` from that release tag over
   `crates/loom-facade/tests/fixtures/ontomark-adversarial/`, check it with
   `sha256sum --check --strict SHA256SUMS`, and confirm `sha256sum SHA256SUMS` is the release's
   digest. Set `producer::VENDORED_ADVERSARIAL_MANIFEST_SHA256` to it.
   The released bundle is contract 3, under which free text is published as written: review what
   the Loom's test reads from `never_exported` before you rely on it.
3. Add the release to `deploy/ontomark-allowed.txt`, then remove the `#[ignore]` from `no_read_path_exports_a_private_name` and set
   `producer::PRIVATE_NAME_CONFORMANCE_ACTIVE` to `true`; the health test fails until both move.
4. Run `cargo test -p loom-facade --test ontomark_adversarial_bundle`; every test must pass with
   none ignored. Then rebuild and redeploy: `/health` should show
   `producer.private_name_conformance_active: true` and no `producer.warning`.

## Start-up fallback

If the generation in `data/` fails to load at start (a missing or mis-hashed artefact, an unreadable
marker, a promotion left in flight), the service serves the most recent retained previous generation
that validates instead of refusing, and says so. If none validates, it refuses to serve as before.

- **Where from.** The bundles the nightly keeps, `~/.local/state/loom/bundles/<commit>/data` (the
  newest `LOOM_KEEP_BUNDLES`, default 5). The compose files mount that directory read-only at
  `/app/retained-bundles` (`LOOM_BUNDLES_DIR` overrides the host path) and set
  `LOOM_RETAINED_BUNDLES_DIR`. Without that variable there is no fallback.
- **Which.** `data/promotions.jsonl` is read newest first, skipping the generation that failed (when
  its marker is too damaged to name it, nothing is skipped, so the newest logged generation may be
  served from its intact retained copy); the
  first whose retained bundle passes the checks promotion applies (see above, except that the source
  commit is taken on the log's word, as the container has no checkout) is served. A directory the log
  does not name is never used.
- **What you see.**

```bash
curl -s http://127.0.0.1:8084/health | jq '{ok, status, fallback}'
# {"ok": true, "status": "fallback",
#  "fallback": {"failed_generation": "visionGraph@<sha>", "reason": "<why it failed>",
#               "serving_generation": "visionGraph@<older sha>", "serving_dir": "/app/retained-bundles/<older sha>/data"}}
```

  `status` is `serving` in the normal case. `ok` stays `true`: the node answers, so the container
  health check and clients keep it, and the status says what it is answering from. `/loom/generation`
  carries the same `fallback` block (`null` normally); its phase stays `activated`, never `served`;
  `disk.matches_loaded` is `false`; the MCP manifest lists `generation-fallback` as degraded; and a
  `SERVING A FALLBACK GENERATION` warning is logged at start.
- **Reload tool.** `reload_published_generation` never records `served` for a fallback: a report
  with a `fallback` block does not prove the bundle. If a restart lands in a fallback it exits 1
  with `the service is serving a fallback generation ...` and the receipt stays `reload-pending`.
  If `data/` itself no longer verifies it refuses first, as always, and the receipt is untouched,
  so it still holds the last generation proved served: the exit status and `/health` are the signal.
- **Clearing it.** Nothing is stored. A successful `promote_generation` clears the cause: a newer
  commit, or the same generation rebuilt (which repairs an installed copy that no longer verifies).
  The nightly rebuilds when `data/` does not verify, so it does this unprompted; the reload tick then
  restarts the service onto it and `status` is `serving` again.
- **Left alone.** The service never writes to `data/` or to a retained bundle, so the failed bundle
  stays for inspection until a promotion replaces it. The semantic database is copied to
  `/run/loom/fallback/` before it is opened (redb mutates on open); with no writable runtime
  directory it is not opened and `/health` shows the semantic index unavailable.
- **Not covered.** A valid-looking but wrong bundle is not detected, and neither is a `data/` that
  verifies but fails to load for another reason; the reload tick's restart and probe cover the latter.

### Deploy on the Loom's host, and switch the nightly on

The running Loom is on the HP node (colocated with the model, `:8084` DNAT'd to the LAN; see
`docs/estate-network.md`). Nothing below is done by the repository; it is the owner's sequence, in
this order, run on HP (reach it from the machinelearn host shell: `ssh john@10.10.10.1`).

```bash
cd ~/githubs/loom
git fetch origin && git merge --ff-only origin/main      # after feat/nightly-promotion is merged

# 1. Build the three binaries (promote_vault_build lives in a different crate).
cargo build --release -p loom-facade --bin promote_generation --bin reload_published_generation
cargo build --release -p loom-vector-ruvector --bin promote_vault_build

# 2. The fallback mount's source must exist and be readable before the container is recreated,
#    or Docker creates it as root: install -d -m 0755 ~/.local/state/loom/bundles
#    Then rebuild the image so /health can report promoted_by, previous_generation and the start-up
#    fallback status, and recreate the container so the compose change (read-only mount of
#    ~/.local/state/loom/bundles and LOOM_RETAINED_BUNDLES_DIR) takes effect.
#    (See the build line at the top of deploy/compose.profile-a.yml; a rebuild restarts the
#    service onto the data directory as it is now.)

# 3. Dry-run the nightly once, by hand, as the service user. This also shows whether fetch and
#    release-download credentials exist in a systemd context. It builds, validates, installs and logs.
install -Dm644 deploy/loom-nightly-promotion.service ~/.config/systemd/user/loom-nightly-promotion.service
install -Dm644 deploy/loom-nightly-promotion.timer   ~/.config/systemd/user/loom-nightly-promotion.timer
systemctl --user daemon-reload                            # installs the units; enables nothing
systemctl --user start loom-nightly-promotion.service
journalctl --user -u loom-nightly-promotion.service -n 80 --no-pager
tail -n 1 data/promotions.jsonl | jq .
stat -c '%a %n' data data/.generation.json data/ontology.ttl      # expect 755 / 644 / 644

# 4. Let the existing reload tick restart the service onto it, then read the evidence.
systemctl --user start loom-generation-reload.service
cat ~/.local/state/loom/reload.json                        # expect "state": "served"
curl -s http://127.0.0.1:8084/health | jq '.generation | {id, promoted_at, promoted_by, previous_generation}'

# 5. Only then enable both timers. (Install the reload units first, as in
#    § When to enable the timer, if they are not installed yet.)
systemctl --user enable --now loom-nightly-promotion.timer loom-generation-reload.timer
loginctl enable-linger "$USER"
systemctl --user list-timers 'loom-*'
```

If the checkouts are not at `~/githubs/loom` and `~/githubs/visionGraph`,
set `LOOM_HOME`, `LOOM_DATA_DIR`, `LOOM_SOURCE_REPO` with `systemctl --user edit
loom-nightly-promotion.service` (`[Service]` then `Environment=...`). The container's user is
`nonroot` (uid 65532): `promote_generation` makes installed files 0644 and directories 0755 whatever
the build umask, so the container can read them. Each retained bundle directory is the full
`ontomark build` output, several hundred MB; `LOOM_KEEP_BUNDLES` (default 5) bounds the space.

To stop the nightly: `systemctl --user disable --now loom-nightly-promotion.timer`.
