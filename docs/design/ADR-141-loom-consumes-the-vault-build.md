---
id: ADR-141
# decision_status: per the owner ruling of 2026-12-20 (end of record); the `Status:` line below is the original text.
decision_status: accepted
implementation_status: complete
activation_status: live
evidence_class: source+test+runtime
acceptance_boundary: decisions 1-6 and both amendments of 2026-11-16, by source and tests at the verified commit; the served generation was last observed on 2026-10-02 and was not re-observed since; the nightly promotion and the ledger with signers on were not observed live
verified_commit: 7350f79ca6f12aa4619b9114796c1a92ec48f5d9
verified_paths:
  - crates/loom-facade/src/mirror.rs
  - crates/loom-facade/src/promote.rs
  - crates/loom-facade/src/fallback.rs
  - crates/loom-facade/src/lib.rs
  - crates/loom-facade/src/bin/promote_generation.rs
  - crates/loom-facade/src/routes/mod.rs
superseded_by: [ADR-142]
---

# ADR-141 — The Loom consumes the vault build: `visionGraph@<sha>`, OKF vocabulary, a ledger route, stdio dropped

Status: Proposed · 2026-09-22 · Extends ADR-135 (generation discipline), ADR-136 D4 (atomic
mirror), ADR-138 (grounding contract) and ADR-140 (the two planes) · Amends ADR-140 D1 and D4 in
place · Realises the Loom half of VisionFlow **PRD Sovereign Corpus** (Q8, Q10, §3.4) and serves
its contract C5 · Nightly promotion with a recorded stamp (amendment of 2026-11-16): **built and tested on branch `feat/nightly-promotion`, not merged, not deployed**

<!-- lands with ontomark step 10 -->
> Producer rename (EXP-10 step 10): the corpus build is `ontomark build`, a pinned released tag, and the `vault` name survives only as the governance adapter. The marker shapes, the served identity and the ledger described here are unchanged by the rename.

## Context

The estate has one corpus and four doors that disagree about it (PRD §1). Loom is the only door
that reasons, gates and stamps what it serves — and it is also the stalest: a bundle built
2026-08-22 with 8,146 classes against a vault carrying 8,433. ADR-140 §1.3 measured that and
ADR-140 D3 made the `ontology-bridge` re-point conditional on fixing it. The fix is not ours to
build: the sovereign-corpus one-shot replaces the upstream `jjohare/logseq` pipeline with a local
`vault build` over `/home/devuser/workspace/visionGraph`, which emits exactly the artefacts Loom
already loads (contract C3) plus a generation marker with a shape of its own.

Three further decisions land on Loom in the same change.

**Generation identity.** The corpus is no longer published from GitHub, so a generation named by a
bare ISO stamp (the mirror marker) or by a GitHub-anchored `wasDerivedFrom` asserts an origin the
bytes do not have. PRD Q8 fixes the identity as `visionGraph@<local sha>` plus a content digest.

**Vocabulary.** ADR-140 D4 minted `Mapping` and `Evidence` for the two content families
EvoOntology measured as load-bearing. The vault validates against Open Knowledge Format v0.2,
which already names both, and OKF's trust model (`generated` / `verified` by actor URI) is
strictly stronger than the single `corpusNature` honesty label Loom carries per unit: the label
asserted human direction uniformly and was never checkable per entry.

**The ledger had no writer.** `AttestationLedger` has been a build/CI-time port since ADR-136 D5.
Contract C5 ends the governance loop with `Loom AttestationLedger.attest({case_id, digest,
outcome})` — the node must expose a route, and the chain must outlive the restart that every
generation reload is.

And one retraction. ADR-140 P0 shipped a `loom-mcp-stdio` binary the same morning PRD Q10 settled
agent access estate-wide as **Rust CLI-first, no MCP inside the estate**.

## Decision

1. **The served generation is `visionGraph@<sha>`.** `loom-facade::mirror` reads the `vault build`
   commit marker (C3: `id`, `commit`, `content_digest`, `generated_at`, `class_count`,
   `page_count`, `vocabulary_version`, `stale_after`, `artifacts: [{name, sha256, bytes}]`) as a
   new `GenerationSource::VaultBuild`, and **still reads the legacy mirror marker** (`generation`,
   artefact map). This is a reader-side superset, not a shim in the served contract: there is one
   `/loom/generation` shape, one grounding envelope, and no consumer branches on which marker was
   on disk. The live node carries a mirror marker until the first vault-build promotion, and a
   reader that refused it would take the node down to gain nothing. `wasDerivedFrom` names the
   local repository — `file:///home/devuser/workspace/visionGraph@<sha>` — and never a GitHub URL.
2. **`stale_after` is carried and reported, never enforced.** `/health` gains
   `generation.stale_after` (the generation's own promise) and `generation.stale` (this node's
   judgement of it against its clock); the MCP manifest names `generation-stale` in its `degraded`
   list. The grounding contract is untouched: staleness is a property of the corpus, not of a
   retrieval, and a stale node answers exactly as it did before. A generation that declares no
   `stale_after` is not stale — it made no promise to break.
3. **ADR-140 D4 adopts OKF's vocabulary** (amended in place, dated): `Evidence` becomes
   `AttestedComputation { runtime, parameters, computation, executor{resource, receipt},
   attester{resource} }`; `Mapping` keeps its `Locus` enum and addresses by OKF `resource` rather
   than a second `iri`; `CoverageReport` reports `terms`, `attested_computations`,
   `verified_machine`, `verified_human`; and `CanonicalUnit.corpus_nature` is replaced by
   `Provenance { generated, verified }`, read from the scaffold index's OKF trust keys where
   present and otherwise `generated: process:vault, verified: []`.
4. **`POST /loom/attest` records one human-signed governance decision** —
   `{case_id, digest, outcome, signer, at}` → `201 {entry_id, chain_head}` — and
   `GET /loom/attest/verify` re-hashes the chain → `{ok, length}`. It compiles behind the `attest`
   feature, which is now **on by default**, and appends to `LOOM_LEDGER_PATH`
   (default `data/ledger.jsonl`) so the chain survives a reload. `passed` on an entry means *this
   decision admitted content into the served corpus*: true for `promote`, false for `demote`,
   `reject` and `expired`.
5. **`loom-mcp-stdio` is deleted.** Inside the estate agents use the `vault` CLI and
   `loom-client`; `/mcp` remains, and is kept solely as the door for hosts outside the estate,
   which are remote by definition and speak HTTP. A stdio transport serves an agent running beside
   the corpus — exactly the case that now uses the CLI — so it had no remaining consumer.

   > Note 2026-12-18: `loom-client` now carries the six tools as typed calls (`manifest`, `browse`,
   > `resolve`, `sparql`, `neighbours`, `paths`), so an estate agent reads the corpus through the
   > crate this item names. On the wire those calls are JSON-RPC to `POST /mcp`, the one route the
   > façade serves the tools on; callers never build or parse an envelope, and the protocol
   > shows only as the error code on a refused call (`crates/loom-client/src/tools.rs`). This item retired the stdio transport and MCP host configuration inside the estate,
   > and both stay retired. One point is open to challenge and is recorded here for that reason:
   > `LoomClient::tools` hands the façade's tool schemas to an estate agent as OpenAI function
   > definitions. They are read from the node at run time, so there is still one contract, but the
   > MCP tool descriptions now reach in-estate models. Plain `/loom/*` routes for the tools would
   > remove the JSON-RPC detail and were left out as a façade change nobody had asked for.
   > Reason for the work: `docs/research/kramabench-ontology-arms/` (tools halved agent steps on a
   > local model).
> Note 2026-11-20: the clause "refusing a declared `content_digest` that disagrees with the artefact
> set" no longer holds, deliberately. The marker's `content_digest` is the source-corpus digest `vault
> build` / `ontomark-compile` computes over the page files (`ontomark/crates/ontomark-compile/src/build/generation.rs:221`),
> which cannot be recomputed from the artefacts, so a comparison could never agree and refused every real
> bundle. Commit `0ff176c` (2026-09-23) made the reloader carry it and not compare it; the Rust port keeps
> that (`crates/loom-facade/src/reload.rs:214-218`, `mirror.rs:381-383`). Tampering is caught by the
> per-artefact sha256/size checks (`reload.rs:244-249`) and the serving identity is the recomputed artefact
> digest. Adding the comparison would be wrong unless the builder also publishes an artefact-set digest.

6. **The reload timer's precondition is named and its commands are written down.** It is enabled
   after the **first clean promotion of a `vault build` bundle** verified by one manual tick whose
   receipt reads `served`; `docs/published-generation-reload.md` carries the exact
   install/enable/disable commands, and `scripts/reload-published-generation.py` validates both
   marker shapes, refusing a declared `content_digest` that disagrees with the artefact set even
   when every individual file hashes correctly.

## Consequences

- Loom stops being the authoritative-but-stale door. Once the vault build promotes, `/health`,
  `vault build --stats` and VisionClaw's class count are the same number by construction, and the
  PRD's acceptance 2 becomes checkable rather than argued.
- A consumer can tell an old answer from a current one without reading the bundle: `/health` and
  the manifest say so. Nothing is refused for being stale, which keeps the failure mode "an
  honestly-labelled old answer" rather than "a node that went quiet".
- Per-unit trust replaces a corpus-wide honesty label. This is a **weaker** default claim —
  `process:vault`-generated and unverified — and that is the point: it is the claim we can
  actually support, and a human signature now shows up where it was earned.
- The ledger acquires a serving-path writer. It is one append under an internal lock, the route is
  feature-gated, and the file lives beside the corpus. A node built `--no-default-features` has no
  writer at all.
- Two marker shapes is real reader complexity. It is bounded (one function, table-documented in
  `ONTOLOGY-LOOM-PIPELINE.md`) and temporary by intent: it can be deleted once the live node has
  promoted a vault build, and this ADR is where to look for permission to do so.
- `CorpusNature` is gone from the public domain crate. Anything projecting `corpus_nature` must
  move to `provenance`; the field was never part of the markdown block, so THE PRIZE is unchanged.

## Verification

1. `crates/loom-facade/tests/adr141_generation_and_ledger.rs` — 7 integration tests: a vault-build
   marker activates and reports `visionGraph@<sha>` with commit, counts, vocabulary version and
   both digests; the legacy mirror marker still activates and reports the new keys as `null`; a
   past `stale_after` shows `generation.stale: true` on a node that still answers `200`, and
   `generation-stale` in the manifest's degraded list while the grounding status stays
   `navigated`; a signed decision ledgers and verifies; every outcome is recorded; the chain
   survives a restart; a case without an id or digest is refused and nothing is written.
2. `crates/loom-domain/src/okf.rs` — 5 unit tests over the OKF vocabulary: actor tiers read off
   the URI prefix (an unrecognised prefix is neither tier), the default provenance is
   vault-generated and unverified, human and machine verification are distinguishable, `Locus`
   round-trips as a tagged object, and an attested computation keeps executor and attester apart.
3. `tests/test_reload_published_generation.py` — 13 tests, five of them new, covering the C3
   marker: acceptance, a disagreeing declared content digest, an id that does not name its own
   commit, a missing C3 field, and a semantic sidecar declaring a different generation.
4. The frozen `tests/golden-python/` byte-parity goldens stay green — the injection plane is not
   permitted to drift while the corpus source changes underneath it.
5. `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --check` clean, and
   `cargo clippy -p loom-facade --no-default-features` clean, so the ledger route really is
   optional rather than merely gated in prose.

## References

- VisionFlow `docs/PRD-sovereign-corpus.md` (Q8, Q10, Q11, §3.4) and
  `docs/engineering/sovereign-corpus-contracts.md` (C3, C5).
- ADR-135 (node boundary, generation discipline), ADR-136 D4/D5, ADR-138 (grounding contract),
  ADR-139 (per-request opt-out), ADR-140 (two planes; D1 and D4 amended here).
- `docs/design/ONTOLOGY-LOOM-PIPELINE.md` (amended: the two marker shapes, local `wasDerivedFrom`),
  `docs/published-generation-reload.md` (the timer precondition and commands).
- Open Knowledge Format v0.2 — the vocabulary D4 now speaks.

## Disposition — 2026-10-02

- **Suitability:** fits
- **Priority:** P1 — this cycle (demonstrator path, planning-cycle §9: the Loom is the door every consumer holds; TODO row N-1, corpus/vault landing)
- **Why:** The record is implemented (`1a6a470`, `4ec3a00` `promote_vault_build`) and in force on the live node. On 2026-10-02, `GET http://192.168.2.132:8084/loom/generation` returned `source: VaultBuild`, `id: visionGraph@ae913f93…`, `atomicity_verified: true` and `drift.ok: true`. `GET /loom/attest/verify` returned `{"ok":true,"length":0}`. D6's precondition, the first clean vault-build promotion, is met. Whether the reload timer is enabled is unverified. The served generation dates from 2026-09-23, while `visionGraph` has moved on (HEAD `015ca2c1f`), which suggests it is not. The ledger is empty: no governance decision has been attested yet. Verified against loom `main` at `8c618fa`.
- **Next:** Ready to accept on the live `/loom/generation` and `/loom/attest/verify` reads above. Before that, enable the reload timer per `docs/published-generation-reload.md` and record one `served` tick.
- **2026-10-02, later — next generation staged, not yet served.** `visionGraph@015ca2c1f`
  (9,366 classes) is built, promoted and verified in the agentbox workspace at
  `loom-publish/015ca2c1f/data`. `verified_bundle` accepts it with artefact digest `519692687fb1…`,
  and a local `loom-facade` over it satisfies `served_matches` (same id, digest, drift and
  embedding contract). The door still reports `visionGraph@ae913f93…`. HP is reachable only
  from the machinelearn host, so the copy, the manual tick and the timer install are owner
  steps, written down in `docs/published-generation-reload.md` § Publishing a new generation.
  The baked agentbox `vault` 0.1.0 predates the portable-records file and cannot produce a
  promotable bundle; build `vault` from source until the image is rebuilt. Status stays
  **Proposed** until the receipt reads `served` and the door reports the new id.

## Amendment proposed — 2026-10-12: identity is not distribution

Owner decision, recorded in [Ontomark ADR-OM-005](https://github.com/DreamLab-AI/ontomark/blob/ffe06e4/docs/adr/ADR-OM-005-estate-alignment-one-producer-explicit-projections.md). **Proposed**; this ADR's status is unchanged until the amendment is accepted.

"Never a GitHub URL" protected the *identity* of a generation from a mutable pointer. That stands: the served generation is still `visionGraph@<sha>`, content-addressed. What this amendment separates is **distribution**: a bundle carrying that identity and a sha256 may be served by Agentbox or attached to a release tag, and a consumer that verifies the digest has the same generation whichever path delivered it. The identity is in the bundle (`owl:versionIRI`, `.generation.json`), not in the URL.

The owner also records that identifiers need not be stable over time at this stage: re-minting across the synthetic corpus to best practice is permitted, provided each re-mint ships the identity mapping, visibility diff and rollback artefact VisionClaw ADR-2137 §4 requires. The ledger route keeps recording what was served under which id.

Producer: the bundle is produced by the released `ontomark` CLI (visionGraph `publish.yml`; VisionClaw's own build is retired behind gates). A **private** `--vault all` machine bundle, never published to the site, exists for VisionClaw's GPU view; the Loom continues to serve the public generation.

## Amendment — 2026-11-16: nightly promotion with a recorded stamp

Owner decision V-1 (16 November 2026): activate the semantic bundle with nightly promotion and a
recorded promotion stamp. **Status: built and tested on branch `feat/nightly-promotion`; not merged,
not deployed, nothing enabled on the Loom's host.**

**What was wrong.** On 2026-11-15 the door's `/health` reported `visionGraph@c2cef6c4…` (built
2026-10-21), 26 days and 196 commits behind `visionGraph`, with `promoted_at: null`. Nothing built or
installed a newer closure, and nothing recorded when or by whom the served one was installed. D6
named the reload timer's precondition but no step that produced a bundle to reload.

**What this amendment adds (all in `loom-facade`).**

1. `promote_generation` validates a built bundle, installs it with the existing `BundlePromoter`
   protocol (in-flight sentinel, write beside, rename, marker last) and appends one JSON line to
   `<data>/promotions.jsonl`. Validation is the strict reload check, plus: an `ontomark build`
   marker that declares a source commit; the scaffold index, prose index and both Turtle files parse;
   the commit exists in the source repository; and the bundle is not older than the installed
   generation (its commit is not a strict ancestor of the installed one) unless `--allow-rollback`.
   A refusal exits 1 and leaves the installed generation byte-for-byte untouched. The same
   generation already installed is a no-op (exit 0, no log line).
2. The marker it commits carries `promoted_at`, `promoted_by` and `previous_generation`. The service
   reads them with the rest of the marker, so `/health` (`generation.promoted_at`, `promoted_by`,
   `previous_generation`) and `/loom/generation` report them once a promoted bundle is loaded.
3. `deploy/loom-nightly-promotion.{sh,service,timer}` fetch visionGraph, build with the pinned
   release in `deploy/ontomark-release.env`, run `promote_vault_build` and `promote_generation`.

**What did not change, and why it matters.** Reload is still a process boundary (ADR-135 closeout):
a running process never swaps bundles, so it keeps serving the generation it loaded, and the reload
tick (D6) refuses to restart onto a bundle that does not verify. A promotion therefore takes effect
at the next restart, which the reload timer performs within five minutes; **the nightly is only
useful with the reload timer enabled**. A restart onto a corrupted data directory is handled by the start-up fallback below. Rollback is
`promote_generation --allow-rollback` on a retained bundle directory (see
`docs/published-generation-reload.md`).

**Drift corrected.** The operations document named `v0.1.0-rc.1` as the pinned `ontomark`; the pin is
`deploy/ontomark-release.env` (`v0.9.0`), which the nightly sources.

### Further decisions — 2026-11-16 (owner): start-up fallback, and the build flags

**Status: built and tested on branch `feat/nightly-promotion`; not merged, not deployed, no image
rebuilt, no timer enabled.** These two decisions supersede the paragraph above that left a start-up
fallback to the owner.

**A. Start-up fallback.** If the generation in the data directory fails to activate at start, the
service serves the most recent retained previous generation that validates, and says so everywhere.

- *Where previous generations are.* `loom-nightly-promotion.sh` keeps the newest `LOOM_KEEP_BUNDLES`
  (default 5) built bundles at `$LOOM_STATE_DIR/bundles/<commit>/data`. They are outside the data
  directory the container mounts, so the compose files mount that directory read-only at
  `/app/retained-bundles` and set `LOOM_RETAINED_BUNDLES_DIR`. Unset or missing means no fallback
  and the previous behaviour: refuse to serve.
- *Which one.* The promotion log (`<data>/promotions.jsonl`) is read newest first; the generation
  that failed is skipped; the first whose retained bundle passes promotion's own checks
  (`promote::validate_bundle`: strict reload check, an `ontomark build` marker naming a hex source
  commit, indexes and Turtle parse, id equal to the logged one) is served. A directory under the
  root that the log does not name is never chosen. The one promotion check it cannot repeat is that
  the commit exists in the source repository (the service has no checkout); the log line is its
  stand-in, because promotion wrote it only after that check passed.
- *Trigger.* Only an activation error with a commit marker present (a missing or mis-hashed
  artefact, a promotion in flight), or a marker file that is not valid JSON. A data directory with no marker at all
  still degrades as before, and the current generation's checks are not tightened.
- *Reporting.* `/health` gains `status` (`serving` or `fallback`) and a `fallback` block (failed
  generation or null if its marker is unreadable, the activation error, the generation served, and
  where from). `ok` stays `true` so that the container health check and clients keep the node:
  it answers, and what it serves is declared. `/loom/generation` carries the same `fallback` block;
  the loaded phase stays `activated` and never becomes `served`; `serving_bundle.disk_matches_loaded`
  is `false`; the MCP manifest lists `generation-fallback` as degraded; a warning is logged at start.
- *Reload tooling.* `served_matches` rejects any report with a `fallback` block, so the reload tool
  never records `served` for a fallback. If a restart lands in a fallback it exits 1 with
  `the service is serving a fallback generation ...` and leaves `reload-pending`. If the data
  directory itself no longer verifies, the tool refuses before touching the receipt, as it always
  has, so the last `served` receipt then describes the generation that was previously served, not
  the failed one; the non-zero exit and the `/health` fallback block are the signals.
- *Recovery.* No state is persisted. A successful `promote_generation` (a newer commit, or the
  same generation rebuilt, which repairs an installed copy that no longer verifies) replaces the data
  directory and the next restart serves it normally. The nightly's "already current" test uses
  `verify`, which fails on a corrupt install, so it rebuilds and promotes.
- *Never.* The service never writes into the data directory or a retained bundle. The failed bundle
  is left for inspection; the retained semantic database is copied to the runtime directory before it
  is opened (redb mutates on open), and when there is no writable runtime directory it is not opened
  and the semantic fallback is reported unavailable.
- *Cost.* Retained bundles are now the full publish-flag build (about 0.9 GB each with the markdown
  mirror and certificate; `data/` is about 160 MB of it), up to `LOOM_KEEP_BUNDLES` of them.

**B. Build flags.** The nightly builds with the flags of visionGraph's own publish workflow
(`.github/workflows/publish.yml` on `origin/main`, step "ontomark build → artefacts + content
staging"; no other workflow there calls ontomark), the same pinned `ontomark` (`v0.9.0`,
`deploy/ontomark-release.env`):

| | Flags |
|---|---|
| before | `ontomark --repo <clone> build --out <out> --with-rvdb --stats` |
| after | `ontomark --repo <clone> build --vault all --out <out> --publish-out <work>/publish --with-markdown-mirror --certificate-out <out>/certificate --stats --with-rvdb` |

From the publish workflow: `--vault all`, `--out`, `--publish-out`, `--with-markdown-mirror`,
`--certificate-out` (below `--out`, as there), `--stats`. Only the output paths differ (a private
directory; the staging tree sits beside the bundle so it is not retained). Loom addition:
`--with-rvdb`, because the bundle check requires `ontology-corpus.rvdb`, which the publish workflow
does not produce. `--repo` selects the clean clone and is not a build flag. The workflow's
`ontomark validate` and `repair bodies --check` are gates on the source and stay in visionGraph's CI.
The served bundle is unchanged by it: built both ways on the same visionGraph commit, `class_count`,
`page_count` and both digests in the marker are identical and the shared artefacts differ only in the
build-time stamp (`--vault all` widens only the `publish/` staging, which the nightly discards). The
retained bundles do grow, to about 0.9 GB each.


## Re-verification — 2026-12-20 (estate audit; decision status unchanged)

Checked against loom `main` at `7350f79`. The amendment of 2026-11-16 and its further decisions say "built and tested on branch `feat/nightly-promotion`; not merged, not deployed". That is no longer true of the code: the branch was merged on 16 November (`05b06fc`, "Merge nightly promotion and generation fallback for HP deployment"), and the nightly took its ontomark pin from the corpus revision from 8 December (`2a368d5`). What is built, by file:

- Generation identity `visionGraph@<sha>` (decision 1): `crates/loom-facade/src/mirror.rs:28`, `:275`.
- Ledger route `POST /loom/attest` (decision 4): `crates/loom-facade/src/routes/mod.rs:82`; `/loom/generation`: `:63`.
- Promotion with a recorded stamp (amendment 1 and 2): `crates/loom-facade/src/bin/promote_generation.rs:32`, validation in `crates/loom-facade/src/promote.rs:260` (`validate_bundle`); tests `crates/loom-facade/tests/promote_generation.rs` (21 tests).
- Nightly job (amendment 3): `deploy/loom-nightly-promotion.sh` with `.service` and `.timer`; tests `deploy/tests/nightly-promotion.test.sh`.
- Start-up fallback (further decision A): `crates/loom-facade/src/fallback.rs:63` (`select`), wired at `crates/loom-facade/src/lib.rs:101-108`; `/health` `status` and `fallback` block in `crates/loom-facade/src/routes/health.rs:34-39`; tests `promote_generation.rs:744`, `:763` and `reload_published_generation.rs:1107`, `:1124`.
- Build flags (further decision B): the flag set in `deploy/loom-nightly-promotion.sh`. On 15 December visionGraph's `publish.yml` added `--profile ontology/profile/profile.yaml` (visionGraph `342cb3add`), so the table in B no longer lists every publish flag. This change brings the nightly back into step: `--profile` is passed with the path inside the clone, because ontomark reads it from the working directory, not from `--repo`. `--with-rvdb` remains the one Loom-only addition.
- Pins: B and the amendment name `v0.9.0`. That release cannot read the vocabulary 3 corpus visionGraph has declared since 25 November. The same branch moves `deploy/ontomark-release.env` and the `ontomark-compile` crate to `v0.16.0` / `0.16.0`. The nightly normally takes the corpus's own pin, which has been `v0.16.0` since 18 December, so the fallback pin mattered only when the corpus names none, or under `LOOM_ONTOMARK_PIN=local`.

- The current corpus does not promote. ontomark v0.16.0 builds visionGraph `29d6a86dc` cleanly (9,900 classes, vocabulary 3) and `promote_vault_build` accepts it. `promote_generation` then refuses it because the Turtle does not load: `ontology.ttl` carries a `dc:source` address with an unescaped `[`, from one public page (28 November). The unescaped `[` is not a legal IRI character. The refusal is correct; the fix belongs in ontomark (percent-encode or refuse at `validate`) or in that page. Inferred: the nightly has failed at this step for every corpus revision since 28 November, whichever ontomark pin it used, and `$LOOM_STATE_DIR/last-failure` on the host should say so.

Header fields set by this note: implementation `complete` (decisions 1–6 and both amendments of 2026-11-16 are in code with tests). Activation is `live` for the served generation only, on the last runtime observation in this record (2026-10-02, `/loom/generation` reporting `source: VaultBuild`), not on a new one. On 2026-12-20 `http://<loom-host>:8084/health` could not be reached from the audit workspace: the proxy refused plain HTTP and a direct connection failed. That is unknown, not down. Whether the nightly and reload timers are enabled on the Loom's host is not known; nothing here establishes it.

Ruling proposed for the owner (estate decision census, 20 December 2026): accept the built parts. They are decisions 1–6, the 2026-11-16 amendment and further decisions A and B, and the producer is ontomark. Supersede the remainder by ADR-142. The 2026-10-12 amendment ("identity is not distribution") stays proposed. Its "served by Agentbox" path has no runtime now: Agentbox was replaced by Stratum (see below).

**Runtime note — 2026-12-20.** This record names the Agentbox workspace as where bundles were built and where the baked `vault` lived (Disposition, 2026-10-02, later). Agentbox is retired; the estate's agent runtime is now Stratum. Stratum does not build or promote bundles; the nightly runs on the Loom's own host. What Stratum does that touches this record: its gateway proxies the Loom's model and `/mcp` tool routes to members (`stratum` `deploy/gcpu/loom-routes.toml`, routes `loom` and `loom-tools`, at `1cef320`), and its workspaces ship the ontomark CLI in their tools layer.

## Note — 2026-12-20: the generation's ontology identity on `/health`, and the shared fixture

Decision status unchanged by this note.

- **Identity.** `/health` now reports the served generation in the ontology's own terms, beside `visionGraph@<sha>`: `generation.ontology_digest` is read from the `ontomark build` marker (`crates/loom-domain/src/model.rs`, `crates/loom-facade/src/mirror.rs`), and `graph.version_iri` is the `owl:versionIRI` of the loaded ontology header (`crates/loom-graph-oxigraph/src/lib.rs`, read once at load). The digest is the tail of the version IRI (VisionClaw ADR-2128), so an operator can see that the Turtle being served is the one the marker names.
- **Shared fixture.** `crates/loom-facade/tests/ontomark_adversarial_bundle.rs` vendors ontomark's adversarial bundle by hash, builds it with the pinned ontomark, serves it through the real router and requires the public classes and nothing private on every read path.
- **The cause of the stalled nightly, demonstrated.** The re-verification above inferred that the nightly has failed since 28 November because `ontology.ttl` carries a URL with `[`. The fixture carries such a URL, and under the pinned ontomark 0.16.0 the graph store refuses the whole file (`Invalid IRI code point '['`), so SPARQL and label search run degraded. ontomark has fixed it, unreleased. The two tests that need a loadable graph are ignored with that reason; with a temporary `[patch]` to the ontomark branch all six pass. Until an ontomark release carrying the fix is pinned here (`Cargo.toml` and `deploy/ontomark-release.env`) and in visionGraph's `publish.yml`, the current corpus cannot be promoted.

## Owner ruling (2026-12-20)

The owner accepted the built parts of this record and superseded the remainder by ADR-142, as the 2026-12-20 re-verification proposed. Section mapping:

- **Accepted (built):**
  - Decisions 1 to 6: the served generation `visionGraph@<sha>` read from the build marker (`crates/loom-facade/src/mirror.rs`), `stale_after` carried and reported, OKF vocabulary, the ledger route `POST /loom/attest` (`crates/loom-facade/src/routes/attest.rs`, `1a6a470`), `loom-mcp-stdio` deleted, the reload precondition written down.
  - Promotion with a recorded stamp (amendment of 2026-11-16): `crates/loom-facade/src/promote.rs`, `crates/loom-facade/src/bin/promote_generation.rs` (`dfe931c`), tests `crates/loom-facade/tests/promote_generation.rs`.
  - The nightly (same amendment): `deploy/loom-nightly-promotion.sh` and its units (`ee069ad`, `e458827`; pin taken from the corpus in `2a368d5`), tests `deploy/tests/nightly-promotion.test.sh`; merged in `05b06fc` (2026-11-16).
  - Start-up fallback (further decision A): `crates/loom-facade/src/fallback.rs`, wired in `crates/loom-facade/src/lib.rs` (`582851b`).
  - The build flags (further decision B), with the producer `ontomark build` at a pinned, digest-checked release (`deploy/ontomark-release.env`; `c016dab`, now `v0.16.0`).
- **Superseded by ADR-142:** the remainder of the record's scope, that is, how the Loom consumes the ontology contracts beyond the parts above.
- **Not ruled:** the 2026-10-12 amendment ("identity is not distribution") stays proposed, as the re-verification proposed. Its "served by Agentbox" path has no runtime.

Header: `decision_status: accepted`, `superseded_by: [ADR-142]`. The estate's status contract (VisionFlow `docs/architecture/adr-status-contract.md`) has no rule for the header of a record whose decisions have different outcomes, so the header takes the most conservative status that is true of every decision: every decision has an outcome, the accepted part is in force, and the supersession is partial, recorded by this mapping. Implementation (`complete`) and activation are unchanged. ADR-142 is still `proposed`.

## Ruling — 2026-12-20: expiry with signers on

On an agent's recommendation, applied under the owner's general instruction of 2026-12-20 to follow such recommendations (the owner did not choose this in their own words and may reverse it), it was decided on the ledger route's `expired` outcome. With `LOOM_ATTEST_SIGNERS` set the route used to refuse every `expired` request, because nobody signs an expiry, so a case that timed out could never be closed in its ledger. It now records an `expired` request that carries no `decision_event` as an unsigned row that admits nothing: `passed: false`, `detail.signed: false`, no signer and no event id (so it is absent from `GET /loom/attest/verify`'s `signed` list and satisfies no check that needs a signed decision), and no write beyond the row itself. Two refusals keep it from overriding a human: an expiry for a case that already has a signed row is refused (409 `expiry_refused_signed_case`), and a signed decision for a case that already has an expiry row is refused (409 `decision_after_expiry`) because the Loom had no rule for late decisions; the case needs a new proposal. An `expired` request that carries an event stays 403, since no signed action stands for an expiry; the same expiry twice is one row. With signers off nothing changed. Code `crates/loom-facade/src/routes/attest.rs`, tests `crates/loom-facade/tests/signed_attest.rs` (section 6), operator note `docs/auth-and-signed-attest.md` section 4. No header field changed: the ledger route is not among this record's `verified_paths`.

## Note — 2026-12-21: an invalid IRI costs the statements that carry it, not the generation

No header field changed; `promote.rs` and `lib.rs`, both governed paths, changed as described here.

The re-verification of 2026-12-20 found the nightly stalled on one value: a `dc:source` URL carrying an unencoded `[` made the strict Turtle load refuse the whole of `ontology.ttl`, so `promote_generation` refused every corpus revision after 28 November and, on a served bundle, SPARQL and label search fell back. The loader had two possible answers to a single bad IRI. It could percent-encode the IRI, or it could leave out the statement with a clear error. **It now leaves the statement out and names it.**

Why not percent-encode: the served generation is content-addressed (`visionGraph@<sha>`, the artefact digest, and the `owl:versionIRI` on `/health`), and a consumer that rewrote the producer's IRIs would serve Turtle that the marker does not name. Encoding is the producer's job: ontomark `e583c60` does it, unreleased.

- `crates/loom-graph-oxigraph/src/lib.rs`: the allowlisted Turtle is parsed leniently. Every term is then re-checked strictly: IRIs through `NamedNode::new`, language tags through `Literal::new_language_tagged_literal`, and `rdf:langString` without a tag is refused. A statement with an invalid term is left out, and nothing is rewritten, so every served statement is byte for byte the producer's. `/health` `graph.rejected_statements` counts what was left out, and `graph.rejected` names the first eight (file, subject, predicate, term, reason). The service logs a warning at start. A syntax error still refuses the graph, and so does losing more than 64 statements (`MAX_REJECTED_STATEMENTS`): a broken producer is not served as the corpus.
- `crates/loom-facade/src/promote.rs`: `parse_check` loads exactly as the service does, so a bundle that loses a handful of statements is promoted. The promotion log line carries `rejected_statements`, which is absent when nothing was left out.
- Tests: `loom-graph-oxigraph` (`one_invalid_iri_rejects_its_statement_and_keeps_the_graph`, the language-tag, syntax-error, cap and clean controls) and `promote_generation.rs` (`one_invalid_iri_does_not_stall_promotion_and_the_log_names_it`).

Against ontomark's adversarial fixture (built by the pinned 0.16.0), the graph now loads, and two statements are left out: the class's `dc:source` and the `owl:annotatedTarget` of the axiom annotation on it, both naming the bracketed URL. The annotation node keeps its other statements. `the_graph_serves_exactly_the_public_classes_and_the_version_iri` is therefore no longer ignored. `no_read_path_exports_a_private_name` stays ignored until the release. It would pass under 0.16.0, but for the wrong reason (corrected 22 December 2026): 0.16.0 still publishes a source locator naming a private page as written, and in the fixture that locator belongs to the one source left out for its address. `a_private_name_in_the_locator_of_a_loadable_source_leaks_exactly_while_we_say_so` puts the same locator on an address that loads and shows the name leaving over SPARQL.

What this does not do: the host's nightly journal is still unread (LOOM-NIGHTLY-FAILURE-UNVERIFIED), and the change takes effect only when the Loom is rebuilt and redeployed. The ontomark release is still wanted: it makes the served graph complete rather than one source short, and it un-ignores the private-name test.

## Note — 2026-12-22: the allowed ontomark releases, and what `verify` calls checked

- **The corpus chooses among releases; it does not bring its own.** The pin in the corpus's publish workflow carries the tag and its sha256 together, so the checksum proved only that the download was the one the workflow's author meant. The nightly now also requires tag, asset and sha256 to be a line of `deploy/ontomark-allowed.txt` in the Loom. A new ontomark release needs a reviewed line there before the nightly will use it.
- **`authority: "ledger"` is for decisions the Loom checked.** It is given only when the row holds the signed proposal the decision cites and the decision adopts it: verb, level, subject and deadline. Every other case answers `relay` and says why. An approved demotion is recorded as `demote`. The rules and their source are in `docs/auth-and-signed-attest.md`.
- **A decision signed after its proposal expired is never in force.** The Loom used to let it replace the expiry; the forum's relay refuses it.
- **Public `/health` counts left-out statements and shows none.** Shortened text is in `GET /loom/generation`. An axiom annotation is left out only when it is nothing but one; a node that is anything else as well refuses the graph.

## Note — 2026-12-21: who may record an expiry (owner decision open; today's behaviour pinned)

No header field changed, and nothing is decided here. Under the ruling of 2026-12-20 on expiry, any caller that the attest route admits may record an unsigned `expired` row. With caller tokens on, that means any token of `attest` scope; with tokens off, anyone who can reach the route. An expiry admits nothing, but it blocks a later signed decision on the same case (409 `decision_after_expiry`). `crates/loom-facade/tests/signed_attest.rs` (`today_any_attest_caller_may_record_an_expiry_that_then_blocks_a_signed_decision`) now pins exactly that. Whichever way the owner decides, the change is a deliberate edit to that test. The two options (register LOOM-EXPIRY-ANY-CALLER):

1. **Keep it.** Any admitted caller may close a case. This is simple, and it is safe while every `attest` token belongs to a trusted service. The cost is that a misbehaving or compromised attest caller can pre-empt a human decision on any open case, and the case then needs a new proposal.
2. **Restrict `expired` to the service's own caller.** Name the caller that runs the expiry timer, for example a `LOOM_ATTEST_EXPIRY_CALLER` naming one entry of the caller-token file. Refuse `expired` from every other caller with 403, and refuse it outright while caller tokens are off and signers are on. The cost is one more setting to deploy, and an expiry becomes impossible on a node that runs without caller tokens.

## Note — 2026-12-21: the expiry change of 20 December was unsafe as built; what the route does now

No header field changed, and nothing is decided for the owner here. This note corrects the two notes above on expiry; their text is left as written.

**What was wrong.** The 20 December change was an agent's recommendation, applied under the owner's general instruction; the owner did not rule on it in their own words. As built it made the service less safe. An independent review on 21 December traced that nothing checked that the case existed, that its deadline had passed, that the digest matched anything, or who was calling. With signers on and caller tokens off, which is the shipped compose default (`deploy/compose.profile-a.yml`, listening on 0.0.0.0), anyone on the network could post an unsigned `expired` row for any case, including one awaiting a human's signature or one not yet opened, and every later signed decision on that case was then refused with 409 `decision_after_expiry` for ever. Each new `case_id` also grew the ledger. Before that change the same request was refused. The test added on 21 December (`today_any_attest_caller_may_record_an_expiry_that_then_blocks_a_signed_decision`) pinned that behaviour rather than fixing it; it is removed.

**What the route does now** (`crates/loom-facade/src/routes/attest.rs`, `routes/decision_event.rs` `verify_case_request`, `access.rs` `ExpiryCallers`; operator note `docs/auth-and-signed-attest.md` section 4):

- **Default: refused, exactly as before that change.** With `LOOM_ATTEST_SIGNERS` set and `LOOM_ATTEST_EXPIRY_CALLERS` unset, an `expired` request without a `decision_event` is refused with 422, whatever the caller.
- **Accepted only when all of these hold:** `LOOM_ATTEST_EXPIRY_CALLERS` names the authenticated caller (each name must be an `attest` caller in the token file, or start-up fails); caller tokens are on (off: 403 `expiry_needs_caller_authentication`, and a start-up warning); the request carries the case's complete signed kind-31402 request in `request_event`, whose signature verifies and whose `d` tag is the case and the digest; and that request's `stale_after` has passed by the service's own clock (409 `expiry_not_due` before then). The Loom keeps no case registry, so the signed request is how it knows the case exists and its deadline. It cannot check the request's signer (there is no proposer roster) or that the relay holds the request.
- **A signed decision is never pre-empted by an unsigned event.** A later valid signed decision for a case with an expiry row is ledgered, and its detail names the expiry row it replaces (`replaces_expiry`). The case's outcome is the signed decision; the expiry row stays in the append-only chain as history. An expiry after a signed row is still refused (409 `expiry_refused_signed_case`).
- Signers off is unchanged: the route ledgers what it is sent.

Tests, `crates/loom-facade/tests/signed_attest.rs` sections 6 and 7: `by_default_an_unsigned_expiry_is_refused_as_before`, `an_unsigned_expiry_is_refused_while_caller_tokens_are_off`, `an_unsigned_expiry_from_a_caller_not_named_is_refused`, `an_unsigned_expiry_needs_the_cases_signed_request`, `an_unsigned_expiry_before_the_deadline_is_refused`, `a_named_caller_records_an_expiry_after_the_deadline_and_it_admits_nothing`, `an_expiry_for_a_case_with_a_signed_decision_is_refused`, `a_signed_decision_after_an_expiry_replaces_it`; and `access.rs` `expiry_callers_must_be_attest_callers_the_token_file_lists`. Each refusal test failed first against that change's route with 201 where a refusal was expected, and the replacement test with 409 `decision_after_expiry`.

**Still the owner's decision (LOOM-EXPIRY).** Whether an expiry should be recordable at all by anything but the service that runs the expiry timer. The options as they now stand:

1. **Keep the setting as built.** An operator may name one or more authenticated callers in `LOOM_ATTEST_EXPIRY_CALLERS`; unset (the default) nobody can record an unsigned expiry while signers are on.
2. **Restrict it to the service's own caller.** Allow exactly one name (the expiry timer's) and refuse a list. The cost is a deployment detail; nothing else changes.
3. **No unsigned expiry while signers are on.** Remove the setting; a timed-out case is then closed only by a signed `reject`, or by the service itself writing a row from its own record of cases, which the Loom does not keep today.

## Note — 2026-12-21: an invalid term in a structural statement refuses the graph

No header field changed. This amends the note above, whose "leave the statement out" rule was too wide: the independent review of 21 December showed that a class whose own IRI is invalid lost every statement about it from SPARQL while the scaffold and page API still listed it, and that a restriction lost its filler and was served as a weakened axiom. The Loom now fails closed on those, as it did before that note, and leaves out only what is annotation.

The rule, in `crates/loom-graph-oxigraph/src/lib.rs` (`treatment`, `axiom_closure`, `STRUCTURAL_NAMESPACES`, `MARKER_PREDICATES`):

- **Structural, so the whole graph is refused** whatever `MAX_REJECTED_STATEMENTS` allows, with an error naming the statement and why: the invalid term is the subject or the predicate; the subject is a blank node; the predicate is in the `rdf:`, `rdfs:` or `owl:` namespace; or the predicate is a deprecation, status or visibility marker. The markers are the ones ontomark's Turtle writer emits (`vc:hasMaturity`, `vc:validFrom`, `vc:validUntil`, `vc:supersessionReason`, `vc:slug`, `dcterms:isReplacedBy`, `prov:wasRevisionOf`, and `owl:deprecated`) plus `vc:visibility`, `vc:status`, `vc:public` and `vc:private`, which no producer writes today and are listed so that one that starts to is not silently dropped.
- **Annotation-like, so only the statement is left out** (still counted against the cap): a named valid IRI subject, a predicate in neither set, and the invalid term as the object, whether an IRI or a language tag on a literal. `vc:requires <bad>` is of this kind alone, but when the bad IRI is a class's own IRI its declaration has it as subject, so the graph is refused.
- **Axiom annotation closure**: an `owl:Axiom` blank node whose `owl:annotatedTarget` is the invalid IRI is left out as a unit, never in part, and only if its `owl:annotatedProperty` is a named non-structural non-marker IRI, it has exactly one named `owl:annotatedSource`, nothing refers to the node and none of its statements is a marker. Otherwise the graph is refused.

Consequence for ontomark's adversarial fixture under 0.16.0: the same bracketed URL still loads, but seven statements are left out, not two (the class's `dc:source`, and the six statements of the axiom annotation that carries its locator), because the annotation is one unit. `the_graph_serves_exactly_the_public_classes_and_the_version_iri` still passes, with its count updated. A real 0.16.0 bundle with a bracketed BIS URL as a source still promotes. A bundle whose page `resource` is invalid (the producer defect described above) is now refused again, which is the intended fail-closed behaviour; ontomark is being fixed to never emit it. Tests: the new `loom-graph-oxigraph` tests from `a_restriction_whose_filler_is_invalid_refuses_the_graph` to `an_axiom_annotation_that_something_refers_to_refuses_the_graph`. It takes effect when the Loom is rebuilt and redeployed.

## Note — 2026-12-21: what is served when statements are left out (count, list, digest, partial)

No header field changed. The independent review of 21 December found that when the graph store leaves statements out, the generation's `content_digest`, `ontology_digest` and `owl:versionIRI` still describe the full bundle, and the promotion log kept only the first eight samples with no count. They name what was published; they do not say what is served. Changes:

- **Everything left out is recorded.** `loom-graph-oxigraph` keeps every left-out statement in full (`loom_domain::RejectedStatement`: file, subject, predicate, object, reason; at most `MAX_REJECTED_STATEMENTS`, which is also the cap at which the bundle is refused). `PromotionRecord` carries `rejected_count` and the full `rejected_statements` list (the earlier string samples are replaced by these objects). `/health` keeps eight samples for brevity and the exact `graph.rejected_statements` count.
- **The served graph has a digest.** `graph.served_graph_digest` is `sha256:<hex>` (the workspace's `sha2`) over the statements actually loaded: one N-Triples line each, in parse order per file, `ontology.ttl` then `ontology-inferred.ttl`, with the left-out statements excluded and blank nodes renamed `_:b0`, `_:b1`, ... by first appearance in their file. Parse order, not a sorted serialisation, because it is deterministic for identical input bytes without a canonical-graph algorithm and the parser's blank-node labels, which vary per load, never enter it; the cost is that a re-serialisation of the same graph gives a different digest. It never equals `content_digest` (the artefact files) or `ontology_digest` (the producer's digest of the graph it emitted), with or without drops; the producer records no digest of the loaded statements. Defined in the `GraphStatus` and `HealthResponse` rustdoc and in `docs/published-generation-reload.md`, "What `/health` says about the graph that is served". The promotion record carries the same digest.
- **The generation is marked partial.** `/health` reports `graph.partial` and `generation.partial` whenever `rejected_statements > 0`, and the MCP manifest's `degraded` list names `graph-partial`. The start-up warning names the count and the served digest.
- Tests: `loom-graph-oxigraph` (`the_served_digest_is_stable_across_loads_of_the_same_bytes`, `the_served_digest_differs_when_a_statement_is_left_out`, `every_left_out_statement_is_kept_in_full_and_the_graph_is_partial`, `a_dropped_axiom_annotation_is_recorded_with_stable_blank_node_names`), `promote_generation.rs` (`a_promotion_records_the_count_and_every_statement_it_left_out`) and the adversarial bundle test (`/health` count, partial, served digest, manifest). It takes effect when the Loom is rebuilt and redeployed; a promotion log written by the earlier commit would hold strings where objects are now, and none has been deployed.

## Note — 2026-12-21: what an expiry attests; an optional requester set (owner decision on who may record expiries still open)

No header field changed and nothing is decided for the owner. The independent review of 21 December showed that the comment on `verify_case_request` ("the deadline is the one signed into the case's request, not a value the caller chose") was false: a named expiry caller can sign its own kind-31402 with any key, for any case id and any deadline, and the Loom checks that key against nothing. This note corrects the claim and adds what can be bound. The notes of 2026-12-21 above are left as written.

- **What an expiry attests**, now stated in the code and `docs/auth-and-signed-attest.md`: a named, authenticated caller presented a syntactically valid signed request whose stated deadline had passed. Nothing about who signed the request, or that the relay holds it. The expiry is the caller's word. `request_event_id` on an expiry row identifies the event presented, not its author's standing. No read path in the Loom treats an expiry row as evidence about the requester: `GET /loom/attest/verify` lists only signed rows, and `/health`, the MCP tools and the chat routes never read the ledger.
- **New, optional: `LOOM_ATTEST_REQUESTERS`**, a comma-separated list of 64-hex Nostr keys parsed as `LOOM_ATTEST_SIGNERS` is (a bad value stops the process). Set, an expiry whose request was signed by another key is refused with 403 `expiry_requester_not_allowed` and nothing is written. Unset, behaviour is as before and the start-up log says the expiry is the caller's word. An expiry row now also records `request_signed_by` and `request_signer_checked`.
- **Two contradictory signed decisions for one case** (promote then reject: both 201) predate the branch. They are left as they are and the behaviour is pinned and documented: each is a signed row, `verify` lists both in chain order with no winner, and a relay's 31403 is replaceable under its `d` tag, so a first-wins refusal could contradict the relay. Which should stand is for the owner.
- **Still the owner's decision (LOOM-EXPIRY):** whether, and by whom, an unsigned expiry may be recorded at all; and whether the second of two contradictory decisions should be refused. The requester set narrows who can have authored the deadline; it does not settle either.
- Tests (`crates/loom-facade/tests/signed_attest.rs`, section 8 and 9; `tests/caller_tokens.rs`): `an_expiry_whose_request_was_signed_outside_the_requester_set_is_refused`, `..._inside_the_requester_set_is_accepted`, `without_a_requester_set_a_stranger_signed_request_is_still_accepted`, `a_configured_but_unloaded_requester_set_refuses_an_expiry`, `two_contradictory_signed_decisions_for_one_case_are_both_ledgered_and_readers_see_both`, `a_requester_set_that_is_not_keys_stops_the_process`.

## Note — 2026-12-21: the drop rule is an allowlist, and datatype IRIs are checked

No header field changed and nothing here is for the owner to decide. This replaces the rule of the note "an invalid term in a structural statement refuses the graph" (its text is left as written). The independent review of 21 December showed the namespace denylist (`STRUCTURAL_NAMESPACES` and `MARKER_PREDICATES`, the latter tied to one namespace) still dropped silently an invalid object of `skos:broader`, `vc:isPartOf`, `vc:hasPart`, `prov:wasDerivedFrom` and any unlisted status predicate (`vc:supersededBy`), and did not check datatype IRIs at all (`"1"^^<urn:bad[1]>` loaded, `rejected=0`).

**What the real data contains.** `loom-graph-oxigraph`'s `#[ignore]`d test `real_bundle_loads_and_drops_only_listed_predicates` (set `LOOM_REAL_BUNDLE_DIR` to a bundle's `data` directory) loads the Turtle and checks what was left out. Run on the bundle visionGraph builds with ontomark 0.16.0 (the version production uses; 504,199 triples), exactly one statement carries an invalid term: a `dcterms:source` object, an address with an unescaped `[`. There is no invalid subject, predicate, datatype or language tag, and no other predicate. A bundle built by the current ontomark branch has none.

| Bundle | Invalid terms | By predicate and position |
|---|---|---|
| ontomark 0.16.0 | 1 | `dcterms:source`, object: 1 |
| ontomark branch tip | 0 | none |

**The rule now.** A statement with an invalid term is left out only when the invalid term is its object (an invalid IRI, or a language tag), its subject is a named node, and its predicate is on `DROPPABLE_OBJECT_PREDICATES`: today `dcterms:source` alone, the single predicate the real data needs. An `owl:Axiom` annotation whose `owl:annotatedTarget` is the invalid IRI is left out as a unit only when its `owl:annotatedProperty` is on that list, it has one named `owl:annotatedSource`, nothing refers to it, and every other statement of its own is citation detail (`vc:sourceLocator`, `vc:sourceRel`, `vc:sourceAt`). Everything else refuses the whole graph: an invalid subject, predicate or datatype IRI (on any predicate, including `rdfs:label` and a listed one), a blank-node subject, and an invalid object of any other predicate in any namespace. `MAX_REJECTED_STATEMENTS`, `partial`, the served-graph digest and the recorded rejected statements are unchanged. `rdfs:seeAlso`, `dc:source` (the Dublin Core elements term) and the `vc:source*` predicates are not listed: the real data has no invalid IRI under them, and they can be added by editing the constant if a producer starts to need it.

**Behaviour changes.** A bad language tag on a literal of an unlisted predicate (for example `skos:altLabel` or `skos:prefLabel`) used to be left out and now refuses the graph. No such term occurs in either real bundle. The refusal text now reads "refusing the whole graph over statement ...: it may not be left out because ...". Tests: `a_bad_object_of_a_hierarchy_or_status_predicate_refuses_the_graph`, `an_invalid_datatype_iri_refuses_the_graph_whatever_the_predicate`, `a_bad_object_of_each_listed_predicate_is_still_left_out_and_recorded`, `an_invalid_language_tag_is_left_out_only_on_a_listed_predicate`, `an_axiom_annotation_is_left_out_only_if_every_part_of_it_is_citation_detail`.


## Note — 2026-12-21: which signed decision is in force; `/health` reports exposure as a boolean (independent review). A recommendation; the owner has not ruled

Header unchanged; `verified_commit` is not re-stamped. Applied under the owner's general instruction of 21 December ("keep pushing on, follow your own recommendations…"); the owner may reverse it.

- **Done.** The documented reader rule "take the last signed row" gave the older decision when events arrived out of order. `GET /loom/attest/verify` now applies the relay's rule (nostr-rust-forum `relay_do/storage.rs`, `ADDRESSABLE_INSERT_SQL`: per kind, signer and `d`, the greatest `created_at` wins, ties to the lowest event id): each `signed[]` row carries `outcome`, `event_created_at` and `in_force`, and `cases[]` gives each signer's standing decision, `conflicting` and the agreed `outcome` (null when signers differ). Tests in `tests/signed_attest.rs`: `out_of_order_delivery_reports_the_newest_decision_in_force_*` (both arrival orders, failed first), the lowest-id tie in both orders, and two-signer conflict and agreement.
- **Done.** Unauthenticated `/health` reports `attest_exposure` as `true`/`false`; the sentence and bind address stay in the start-up log. A reverse proxy forwarding to a loopback bind reads `false` while the route is reachable (documented). Tests: `tests/attest_exposure.rs` (failed first on the old shape).
- **Not changed: case-id form on the expiry path.** The governance contract gives no digest form for a case id (it is the `d` tag, any non-empty string; its own vectors use `urn:agentbox:thing:golden:proposal-…` and members use `kanban-approval:…`), so requiring 64-hex would refuse case ids the forum accepts. Left free-form.

Parked for the owner, with options:
1. **Two contradictory signed decisions from different roster signers:** report both as conflicting (current); follow the forum contract's supersession chain (`supersedes` `e` tag, same signer or higher role), which needs the Loom to read roles; or refuse a second first-order decision per case as the forum does (`DECISION_CASE_ALREADY_DECIDED`).
2. **Who may record an expiry:** the caller's word (default); require `LOOM_ATTEST_REQUESTERS` to be set; or require the request to bind to an open case on the relay.
3. **Case-id form on the expiry path:** free-form (recommended, per the contract); or 64-hex digests only.

## Note — 2026-12-21: the decision in force follows the relay's rules; the renderer is the specification. A recommendation under the owner's standing instruction; reversible

Header unchanged. Applied under the owner's instruction of 2026-12-21 ("keep pushing on, follow your own recommendations and re-engineer around the design toward best utility"); the owner may reverse any of it.

**What an independent review on 21 December found.**
- **The decision in force (medium-low).** `GET /loom/attest/verify` reported "the newest `created_at` per signer and case". That is the relay's storage rule for one key, not the decision in force, so `verify` named outcomes the relay never accepted (a second first-order decision on a decided case; a far-future event), and read a normal higher-rank supersession as `conflicting: true` with no outcome. The relay's rules were read at nostr-rust-forum commit **6cb84b88**, not yet on its `main`.
- **Exposure on `/health` (information, not changed in this pass).** `/health` still reveals, in one boolean (`attest_exposure`), that the ledger is writable by anyone; and `build.ruvector_path` and `graph.error` still carry filesystem paths. Both are pre-existing.

**What is fixed.**
- `POST /loom/attest` refuses a decision event dated more than seven days AHEAD of the clock (`event.rs:28`, `nip_handlers.rs:2277-2282`): 422 `decision_event_created_at_out_of_window`, nothing recorded. The relay checks the bound at its own receipt time, which is no later than the Loom's now, so only the future direction is something the Loom can establish; an event dated long ago may have been accepted on time and is delivered late, and is accepted (corrected the same day from a first version that refused both directions).
- The `supersedes` marker is read as the relay reads it (fourth element of the first `e` tag, `governance.rs:1379-1392`) and recorded. `verify` marks as `relay_would_refuse` (still ledgered, never in force) a second first-order decision, a second successor, a supersession of an unknown event or another case's, and a same-signer supersession the relay's addressable store would not keep. The outcome is the head of the chain. A supersession by a different signer is reported with `authority: "relay"` and a reason, since the Loom has no roles.
- Tests in `crates/loom-facade/tests/signed_attest.rs`, one per relay rule above plus a two-hop chain, a double successor, an unknown target and others (see `docs/auth-and-signed-attest.md`); 13 of them failed before the change.

**What is not fixed.** Roles (the Loom cannot check that a supersession is by a higher role); the relay's own arrival order; appeals that reopen a case (the relay then takes a fresh first-order decision, `governance.rs:1597`, `:1671`, which the Loom would mark `case_already_decided`); such a case therefore reports `authority: "relay"` with a reason, though the first chain's head stays its `outcome` and the later row is never in force; whether the relay accepted the root decision; rows written before this change did not record the marker and read as first-order. `conflicting` is retained but always `false`; `standing` now holds one entry. Recommendation, reversible: keep the Loom as a ledger that reports its view and names the relay as the authority, rather than give it a role roster.

**Principle.** The renderer is the specification: where the Loom models another component's rule (here the relay's), the component itself is the authority, and the Loom says so wherever it cannot establish the answer.

## Note — 2026-12-21: which relay `verify` models, and ledgers written before the marker was recorded

Header unchanged: no decision, implementation or activation field moves, and `verified_commit` is not re-stamped. An independent review on 21 December found two ways `GET /loom/attest/verify` still misread a ledger, and one claim the code makes about the relay that the live relay does not yet meet. The note of 2026-12-21 above is left as written; this adds to it. Nothing here is for the owner to decide.

- **Which relay.** `verify` models the relay rules at nostr-rust-forum commit **6cb84b88** (`nostr-bbs-core/src/governance.rs`, `relay_do/storage.rs`, `relay_do/nip_handlers.rs`). That commit is **not on the forum's `main`**. The live relay may be older and keep different rules. At forum `main` there is no `case_already_decided` gate: a same-signer second first-order decision is accepted and the newest `created_at` of that signer is the one stored, where `verify` names the first decision and marks the second `case_already_decided`. Until the forum branch is deployed, `verify` reports what a relay at 6cb84b88 would hold, and the relay itself is the authority on what stands.
- **Rows written before the marker was recorded.** Rows from the Loom at `origin/main` (`7350f79`) carry no `event_supersedes` and keep no signed event. `verify` read a real same-signer supersession in such a ledger as a second first-order decision and named the first outcome, the one the relay had replaced. Now every new row records `event_supersedes` (the target's id, or `null`), and a row without the key is an old row. Its marker is recovered from the signed event when the row keeps one (`decision_event`, matched on id and `event_sha256`); otherwise a case holding it and any other decision reports no outcome, `authority: "relay"` and a reason beginning "recorded before this version: the relay is the authority". A lone old row is still read as the decision it says it is.
- **The date bound at read time.** The seven-day bound was applied only on `POST`, so a ledgered decision dated decades ahead stayed in force over a later one. `verify` now marks a row whose event `created_at` is more than seven days after the moment the row was ledgered as `relay_would_refuse: "decision_event_created_at_out_of_window"`, never in force.
- **Tests.** In `crates/loom-facade/tests/signed_attest.rs`, with ledgers generated from rows in the shape `7350f79` writes: a supersession with the signed event kept, the same with none kept, a promote dated decades ahead followed by a real reject, and controls. Each of the first three failed against the code before the change.
- **Not changed.** Whether the forum branch is deployed first, and whether the Loom should mirror a relay that is not yet live, are the forum's and the owner's to schedule; the Loom does not decide them.

## Note — 2026-12-22: what may take a decision out of force, and what may vouch for one. A recommendation under the owner's standing instruction; reversible

Header unchanged; `verified_commit` is not re-stamped. An independent review of the signed-decision route found the following. Behaviour is described in `docs/auth-and-signed-attest.md` and `docs/published-generation-reload.md`; this records the choices.

- **An expiry counts only for the request it was recorded for.** Its deadline used to apply to any decision of the case whose own request the ledger lacked, so a caller entitled to record expiries could keep a genuine decision out of force with a request it made up. Entitlement (the caller, and the request's signer when a list is set) is judged by the present settings whenever the ledger is read, not only when the row was written. A row is never removed: `cases[].expiries` lists it and says why it does not apply.
- **A repeat may bring the request, and only raises what is said.** A decision first delivered without its request stayed `authority: "relay"` for good. A later delivery of the same signed event with the request it cites now appends a row that records it, when and by which caller. The decision's row is unchanged, and nothing is recorded if any decision of the case would lose force by it. Chosen over rewriting the row, which an append-only chain forbids, and over a second decision row, which every reader would have to discount.
- **No requester list, no `authority: "ledger"`.** A signature shows which key signed a request, not that the forum knows the key. `LOOM_ATTEST_REQUESTERS` is therefore a condition of `ledger`. `LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER=1` lifts it for development, and never silently: every case that is `ledger` by it carries a `reason` that begins "development only", and `verify` and `/loom/generation` name the rule in force, as the start-up log does. An operator who relies on `ledger` must set the list. This settles nothing about who may record an expiry, which is still the owner's to rule on.
- **The rules are those of governance contract revision 1.1** (nostr-rust-forum `138f63a8`, release 1.0.0-beta.26), checked by its shared vectors; `/loom/generation` names the revision. `stale_after` is accepted in exactly the spellings of the forum's `ontology_governance::parse_rfc3339_utc`: an offset is required, since without one the instant is not known. `staleAfter`, an expiry only inside `fields`, and proposal content that is not a JSON object are refused. A verb opposite to the proposal decides nothing (`decision_level_mismatch`).
- **What a late request shows is recorded, and takes nothing back.** When the request shows a recorded decision to be late, opposite or about another subject, a row says so, and `verify` repeats it on the decision and in the case's `reason`. The outcome is left as recorded, by the rule above that a later delivery never lowers it.
- **A refused nightly is visible.** Refusing an unlisted ontomark release keeps the installed generation, which looked like health. The nightly now leaves a count and a code where the service can read them; `GET /loom/generation` explains, and `/health` has one boolean. Every run also records when it started and how it ended, so a nightly that stopped running can be told from a quiet corpus. No text from the corpus is passed on, and no unit or workflow file changed.
- **`/health` bounds `graph.version_iri`**, which comes from the corpus, in length and characters.

Tests: `tests/decision_proposal.rs`, `tests/signed_attest.rs`, `tests/nightly_refusal.rs`, `tests/health_left_out_statements.rs`, `tests/caller_tokens.rs` in `crates/loom-facade`, and `deploy/tests/nightly-promotion.test.sh`.
