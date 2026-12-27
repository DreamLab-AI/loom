---
id: ADR-142
title: Consume versioned shared ontology contracts without moving authored authority
date: 2026-10-11
decision_status: proposed
implementation_status: partial
activation_status: inactive
supersedes: [ADR-140, ADR-141]
superseded_by: []
verified_commit:
verified_paths: []
owner: jjohare
review_trigger: Before shared workspace extraction or any consumer dependency or generation migration
repo: loom
---

# ADR-142 — Consume versioned shared ontology contracts without moving authored authority

## Context

Loom consumes asserted/inferred Turtle, scaffold/prose indexes and generation markers produced elsewhere. It verifies an activated bundle and reports loaded content. A shared ontology workspace can align these contracts without moving authorship into Loom or making its graph store mandatory for authoring.

Estate proposal: [VisionFlow ADR-2014](../../../VisionFlow/docs/adr/ADR-2014-shared-ontology-workspace.md). Evidence: [workspace investigation](../../../visionGraph/planning/ontology-workspace/README.md). Proposed extension to [ADR-141](ADR-141-loom-consumes-the-vault-build.md) and [pipeline contract](ONTOLOGY-LOOM-PIPELINE.md); no accepted contract is superseded.

## Decision

This extension is partially implemented. Step 10 uses the shared typed index contracts and the pinned publishing CLI; IRI and provenance adoption remain separate migrations. Existing accepted invariants remain in force, and no live activation is claimed.

<!-- lands with ontomark step 10 -->
When the ontomark migration (EXP-10) lands, the extension is adopted in three steps. Class IRIs are minted by one function that follows `ontomark-model` (step 2). The provenance default names the producer from the bundle manifest through `ontomark-compile`, taken without its reasoner (step 6). The scaffold-index and prose-index readers take their typed structs from `ontomark-compile` (step 10, decision D9 of the deprecation inventory, not step 6), and the publishing runbook builds with a pinned released `ontomark` (step 10). Once all three steps are verified, the front matter becomes `decision_status: accepted` and `implementation_status: implemented`. `activation_status` becomes `active` only when the first clean promotion of an `ontomark build` bundle is served and its reload receipt reads `served` (the event in `docs/published-generation-reload.md`), and `verified_commit` and `verified_paths` are filled from that run. Until all three migration steps are verified, this ADR stays proposed; step-10 implementation is recorded as partial and activation stays inactive. The reload binary is step 11 and is not part of this adoption.

1. Consume versioned bundle contracts from the independent ontology workspace. Markdown and machine-readable headers remain the sole authored ontology authority. Oxigraph, lexical/vector indexes and loaded bundles remain rebuildable serving projections; Loom does not become an alternate ontology authoring database.
2. Prefer the existing artefact boundary initially. Shared contract crates may replace duplicated schema/identity logic only after licence and API review. This MIT/Apache workspace must not silently import the producer's AGPL implementation. No copy of ontology parsing or reasoning is introduced to avoid that boundary.
3. Preserve rich optional estate capabilities independently of the Obsidian plugin. Consumers negotiate or reject unsupported contract versions explicitly. Open-world truth, asserted/inferred basis, provenance and ontology version IRI survive projection; an empty response does not become a negative assertion.
4. Retain stage, digest verification and activation as separate operations. Report the loaded generation and ontology version IRI, not merely the latest files on disk. Coordinate producer release, reader compatibility and reload receipt; retain the prior bundle for rollback. Source commit alone is insufficient identity when vocabulary, policy or emitter versions change.
5. Test the same released fixture bundle across native, WASM and serving consumers. A compatible optimisation or richer native reasoner must label its semantic profile and completeness. Existing-vault proposal automation may use established external governance; OCR and document ingestion are out of scope.

## Consequences

Loom keeps its serving architecture and licence boundary while gaining an explicit producer compatibility contract. Shared types reduce drift only when they describe actual consumed bytes; wholesale dependency merger would increase coupling. Optional indexes remain valuable, but rebuilding them must never require reconstructing authored knowledge from a database.

## Verification

Step-10 reader and publishing adoption is implemented: `loom-scaffold` aliases the producer's scaffold/prose structs, binds its own OKF trust types, and disables the compiler reasoner. `deploy/ontomark-release.env` pins the CLI tag and asset digest; promotion refusal text names `ontomark build`. The release-identity reader also supports linked worktrees and watches the selected branch ref. Native fixture, lifecycle and migration contracts verify these behaviours. No IRI/provenance adoption or activation is claimed. Earlier source inspected at `37a320ce3f15787a1ee10fac0faae043ab1ac12e`: `crates/loom-graph-oxigraph/src/lib.rs:38` fixes the Turtle allowlist; `crates/loom-facade/src/bundle.rs:16` defines verification and loaded identity. Before adoption run graph allowlist/inferred-closure integration tests, `mirror_generation`, MCP ancestor/provenance tests and producer-fixture compatibility. Add vocabulary-only and emitter-only identity changes, unsupported-version rejection, mixed-bundle rejection and rollback/restart tests. A reload receipt must prove the intended generation is served; no deployment was exercised here.

<!-- lands with ontomark step 10 -->
After step 10, the verification record names the executed evidence: the three migration tests (`ontomark_iri_migration`, `ontomark_rdf_migration`, `ontomark_cli_publish_migration`) green, the pre-existing suites listed above green, and the receipt of the first served `ontomark build` bundle. Those fields stay empty until that evidence exists.

No implementation or activation is claimed. Source inspected at `37a320ce3f15787a1ee10fac0faae043ab1ac12e`: `crates/loom-graph-oxigraph/src/lib.rs:38` fixes the Turtle allowlist; `crates/loom-facade/src/bundle.rs:16` defines verification and loaded identity. Before adoption run graph allowlist/inferred-closure integration tests, `mirror_generation`, MCP ancestor/provenance tests and producer-fixture compatibility. Add vocabulary-only and emitter-only identity changes, unsupported-version rejection, mixed-bundle rejection and rollback/restart tests. A reload receipt must prove the intended generation is served; no deployment was exercised here.

## Note — 2026-10-12

The producer of every bundle this record consumes is the released `ontomark` CLI; VisionClaw's in-tree build is retired behind gates ([Ontomark ADR-OM-005](https://github.com/DreamLab-AI/ontomark/blob/ffe06e4/docs/adr/ADR-OM-005-estate-alignment-one-producer-explicit-projections.md), DEPRECATION VC-60). Two bundles now exist from one producer: the public generation (served here) and a private `--vault all` machine bundle for VisionClaw's GPU view, which the Loom does not serve. ADR-141's identity rule is amended (proposed) to separate identity from distribution; the versioned contracts here are unaffected. Status unchanged.
## Verification — first served Ontomark bundle (2026-10-12)

Served: `visionGraph@45976a8c7ca4305dd38bf66c7c6128732f6de4d7` on the HP façade (`/loom/generation` id and `class_count` 9244; `/health` graph 429,294 triples from `ontology.ttl` + `ontology-inferred.ttl`, semantic layer `ready`, `verified_single_generation: true`). Image `loom:rust` built from `c751fba`; data built by the released `ontomark` CLI (`ontomark build --with-rvdb` on a clean checkout; `dirty: false`; 20 artefacts) and promoted by `promote_vault_build` (9,244 records → `ontology-corpus.rvdb`). Verified on the host by `reload_published_generation verify` before the swap, then reloaded by the systemd timer (`Result=success`).

Root cause of the preceding staleness (served 23 Sep `ae913f93a` while the site was current): the installed user unit still invoked the deleted Python `scripts/reload-published-generation.py` after the Rust port, so every 5-minute tick failed with `INVALIDARGUMENT`. Fixed by installing `deploy/loom-generation-reload.{service,timer}` from this repo. Host binaries are static musl builds; glibc binaries built in the agentbox do not exec on the HP. The `scope` field added to the generation marker (Ontomark ADR-OM-005, C3) needs no change here: the reader is field-by-field and ignores unknown keys.

Previous data retained at `data.prev-ae913f93a` on the host for rollback.

## Note — 2026-12-20: shared contracts now tested from both sides

Decision status unchanged by this note.

- **Pins.** The workspace takes `ontomark-compile 0.16.0` and `ontomark-parse 0.1.5`, and the publishing CLI pin is `v0.16.0`, the first release that reads the vocabulary 3 corpus. The `al` alias key is pinned against bytes that release wrote.
- **Fixture.** The Loom vendors ontomark's adversarial fixture bundle by the sha256 of its manifest and serves it through the real router (`crates/loom-facade/tests/ontomark_adversarial_bundle.rs`); ADR-141's note of the same date gives what it found.
- **The producer side.** ontomark now carries `crates/ontomark-consumer-contract`, which uses exactly the six `ontomark-compile` and `ontomark-parse` types this repository imports, read at `7350f79` and at this branch, so a breaking change fails in ontomark before a release reaches here.

Still open for this record's adoption: the bump to the ontomark release that carries the percent-encoding and locator fixes, which un-ignores two tests, and the first clean served promotion of an `ontomark build` bundle.

## Owner ruling (2026-12-20)

By the owner's ruling recorded in ADR-140 and ADR-141 on this date, this record supersedes the parts of those two records that were not built (their section mappings say which). The built parts stay accepted there. This record's own decision status is not ruled and stays `proposed`: the supersession hands the remaining scope to a proposal, which still needs adopting.

## Note — 2026-12-21: the producer gap is reported, not just recorded (independent review)

No header field changed. The independent review of 21 December found that the vendored adversarial fixture is an early copy, from before ontomark's fail-closed visibility ruling, and that `no_read_path_exports_a_private_name` is ignored because the Loom pins ontomark 0.16.0, which publishes a source locator naming a private page; so production serves that text, and nothing outside a test file says so. The pin is not bumped (there is no release). Instead `GET /health` reports `producer` (the pinned CLI release and `ontomark-compile` version, the vendored fixture's manifest digest, and `private_name_conformance_active: false` with a `warning`), the service warns at start-up (`crates/loom-facade/src/producer.rs`), and `tests/ontomark_adversarial_bundle.rs` `health_reports_the_pinned_producer_and_whether_the_private_name_test_runs` holds those values to the test's `#[ignore]` and the workspace pin. The re-vendoring checklist for the next ontomark release, with the new fixture digest on ontomark's branch (`d3771558…cf8f`, bundle contract 2), is in `docs/published-generation-reload.md` ("When ontomark releases"). This is the open item above ("the bump to the ontomark release … which un-ignores two tests"); it stays open.

## Note — 2026-12-27: the pin is ontomark 0.17.2, and the private-name test runs

No header field changed. The Loom pins ontomark 0.17.2 (`ontomark-compile` 0.17.2, `ontomark-parse` 0.1.6, `ontomark-profile-estate` 0.17.0) and vendors that tag's adversarial fixture. This closes the gap in the note of 2026-12-21, but not the way that note expected. ontomark does not remove a private page's name from public text: it refuses the build unless the corpus's owner allows the name, and then publishes it as written. So `no_read_path_exports_a_private_name` now requires that no private page's content is served and that its name appears only in text the fixture's contract lists. A new test holds that the build is refused without the owner's permission. `/health` reports `private_name_conformance_active: true` and no warning. The source URL with a `[`, which 0.16.0 wrote unencoded, is now encoded, so the graph of the fixture loads whole.
