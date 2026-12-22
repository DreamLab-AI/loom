//! The nouns the whole Loom speaks. Serde-serialisable because they cross the
//! HTTP and mirror boundaries, but they carry NO I/O. THE PRIZE — the
//! human-scrutible markdown-with-ontology block — is `CanonicalUnit`; every
//! other type is a projection that resolves back to an `Iri` (Invariant I-P1).

use crate::grounding::{Grounding, DEFAULT_MIN_INJECT_SCORE};
use crate::okf::Provenance;

// --- identity ---------------------------------------------------------------

/// A concept-class IRI, e.g. `urn:ngm:class:knowledge-graph`. The addressing key
/// for EVERY `CanonicalUnit`. Newtype so an adapter can never hand back a bare
/// String and pretend it is an answer (I-P1 at the type level).
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Iri(String);

impl Iri {
    /// Wrap an arbitrary reference string. Tolerates both the full
    /// `urn:ngm:class:<slug>` form and a bare `<slug>` (the `_ref_to_slug`
    /// leniency carried from Python).
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The kebab slug after the last `:` — the join key across ttl / scaffold /
    /// prose / HNSW projections. A bare slug (no `:`) returns itself.
    pub fn slug(&self) -> &str {
        self.0.rsplit(':').next().unwrap_or(&self.0)
    }

    /// Build the canonical `urn:ngm:class:<slug>` IRI from a bare slug.
    pub fn from_slug(slug: &str) -> Self {
        Self(format!("urn:ngm:class:{slug}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for Iri {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for Iri {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

// --- THE PRIZE, as a type ---------------------------------------------------

/// The canonical served unit — a per-IRI markdown-with-ontology block. Aggregate
/// root of the bounded context. `dfull`, `landscape` and `provenance` are never
/// dropped by a compact serialiser (the frame forbids degrading legibility).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CanonicalUnit {
    pub iri: Iri,
    pub title: String,             // scaffold "t"
    pub definition: String,        // scaffold "d" (<=400 chars, truncated)
    pub dfull: Option<String>,     // prose "dfull" — untruncated curated prose (THE PRIZE body)
    pub landscape: Option<String>, // prose "cl" — Current Landscape research prose
    pub domain: Option<String>,    // "dom"
    pub maturity: Option<String>,  // "m"
    pub quality: Option<f32>,      // "q"
    pub is_a: Vec<Iri>,            // "sup" (direct parents)
    pub ancestors: Vec<Iri>,       // "isup" (inferred ancestors from the reasoned closure)
    pub relations: Vec<Relation>,  // typed ontology-relation header ("rel")
    pub backlinks: Vec<Iri>,       // "bl"
    /// OKF trust (ADR-140 D4 as amended 2026-09-22): who generated this unit
    /// and who has verified it. Replaces the single `corpus_nature` label,
    /// which could say only *how* the corpus was made and never *who stands
    /// behind this entry*.
    pub provenance: Provenance,
    pub generation: GenerationId, // which build this unit belongs to
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Relation {
    pub predicate: RelationKind,
    pub targets: Vec<Iri>,
}

/// The 12 ordered relation types from `REL_ORDER` + an open `Other(String)` tail.
/// Round-trips as the hyphenated scaffold-index predicate strings (`has-part`,
/// `depends-on`, …) via the manual serde impls below — NOT the derive, so the
/// `Other` tail stays a plain string on the wire rather than a tagged object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelationKind {
    HasPart,
    Requires,
    Enables,
    DependsOn,
    Implements,
    Uses,
    PartOf,
    RelatedTo,
    BridgesTo,
    Supports,
    StandardizedBy,
    ContrastsWith,
    Other(String),
}

impl RelationKind {
    /// The on-the-wire predicate string. `Other` carries its own literal.
    pub fn as_predicate(&self) -> &str {
        match self {
            Self::HasPart => "has-part",
            Self::Requires => "requires",
            Self::Enables => "enables",
            Self::DependsOn => "depends-on",
            Self::Implements => "implements",
            Self::Uses => "uses",
            Self::PartOf => "part-of",
            Self::RelatedTo => "related-to",
            Self::BridgesTo => "bridges-to",
            Self::Supports => "supports",
            Self::StandardizedBy => "standardized-by",
            Self::ContrastsWith => "contrasts-with",
            Self::Other(s) => s.as_str(),
        }
    }

    /// Parse a predicate string; unknown predicates fall to `Other`.
    pub fn from_predicate(s: &str) -> Self {
        match s {
            "has-part" => Self::HasPart,
            "requires" => Self::Requires,
            "enables" => Self::Enables,
            "depends-on" => Self::DependsOn,
            "implements" => Self::Implements,
            "uses" => Self::Uses,
            "part-of" => Self::PartOf,
            "related-to" => Self::RelatedTo,
            "bridges-to" => Self::BridgesTo,
            "supports" => Self::Supports,
            "standardized-by" => Self::StandardizedBy,
            "contrasts-with" => Self::ContrastsWith,
            other => Self::Other(other.to_owned()),
        }
    }
}

impl serde::Serialize for RelationKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_predicate())
    }
}

impl<'de> serde::Deserialize<'de> for RelationKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = <String as serde::Deserialize>::deserialize(deserializer)?;
        Ok(Self::from_predicate(&s))
    }
}

// --- the retrieval nouns ----------------------------------------------------

/// One scored candidate from ANY retriever. `iri` is mandatory; `score` is the
/// retriever's own confidence in its own scale. `provenance` records WHICH
/// engine surfaced it (audit + fusion telemetry). Serialises to the §9
/// `{iri, score, provenance}` seed shape (the doc's `Clone`-only derive cannot
/// satisfy `Scaffold`'s derived `Serialize` — minimal deviation).
#[derive(Clone, Debug, serde::Serialize)]
pub struct ConceptMatch {
    pub iri: Iri,
    pub score: f32,
    pub provenance: MatchProvenance,
}

impl ConceptMatch {
    /// Map the retriever's raw score onto the comparable scale the injection
    /// gate reads. Identity for now — the lexical↔cosine normalisation constant
    /// (`LOOM_SEMANTIC_SCORE_SCALE`) is bench-tuned and lives in the facade
    /// config, not baked in here.
    pub fn score_normalised(&self) -> f32 {
        self.score
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum MatchProvenance {
    Lexical,
    SemanticHnsw,
}

impl MatchProvenance {
    /// The lower-case wire spelling used inside `SeedGrounding::provenance`,
    /// which is a plain string so the grounding contract stays readable in JSON
    /// without importing this enum's CamelCase variant names.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lexical => "lexical",
            Self::SemanticHnsw => "semantic-hnsw",
        }
    }
}

/// The assembled, budget-clamped `[ONTOLOGY CONTEXT] … [END …]` block — the
/// exact string injected into the system message. Carries the grounding
/// telemetry, now typed.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Scaffold {
    pub block: String, // the markdown; "" ⇒ nothing injected
    pub engaged: bool,
    pub approx_tokens: usize,
    pub seeds: Vec<ConceptMatch>, // which units injected, with scores + provenance
    pub top_score: f32,
    pub effective_budget: usize,
    pub fusion_path: FusionPath, // lexical-only | semantic-fallback | none
    pub generation: GenerationId,
    /// The typed confidence-surfacing contract (PRD-026 FR-11). `top_score` and
    /// `effective_budget` above are retained as flat ALIASES of
    /// `grounding.top_score` / `grounding.effective_budget` for the existing
    /// telemetry consumers; `grounding` is the authoritative, self-describing
    /// form (it carries the scale, the normalised confidence, the gate decision
    /// and per-seed detail). Present even when nothing matched.
    pub grounding: Grounding,
}

impl Scaffold {
    /// The "nothing injected" scaffold — caller falls back to the raw prompt.
    ///
    /// DEPRECATED because the grounding it stamps is measured against the
    /// COMPILED-IN `DEFAULT_MIN_INJECT_SCORE`, not the caller's gate. On a node
    /// with a tuned `min_inject_score` that makes the reported `threshold` a
    /// quiet lie: the miss is judged against one bar and reported against
    /// another. Pass your real gate's threshold via
    /// [`Self::empty_with_grounding`] instead — it is the same call with a
    /// `Grounding::none(gate.min_inject_score)` argument.
    #[must_use]
    #[deprecated(
        since = "0.1.0",
        note = "stamps the compiled-in default threshold, which misreports a miss on a tuned gate; \
                use `Scaffold::empty_with_grounding(path, generation, Grounding::none(gate.min_inject_score))`"
    )]
    pub fn empty(fusion_path: FusionPath, generation: Generation) -> Self {
        Self::empty_with_grounding(
            fusion_path,
            generation,
            Grounding::none(DEFAULT_MIN_INJECT_SCORE),
        )
    }

    /// The "nothing injected" scaffold, carrying a grounding the caller built
    /// from its OWN gate — so the reported `threshold` is the one that actually
    /// judged this request rather than the compiled-in default.
    #[must_use]
    pub fn empty_with_grounding(
        fusion_path: FusionPath,
        generation: Generation,
        grounding: Grounding,
    ) -> Self {
        Self {
            block: String::new(),
            engaged: false,
            approx_tokens: 0,
            seeds: Vec::new(),
            top_score: 0.0,
            effective_budget: 0,
            fusion_path,
            generation: generation.id,
            grounding,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum FusionPath {
    LexicalHit,
    SemanticFallback,
    NoMatch,
}

/// How the answer was DELIVERED — orthogonal to `FusionPath` (which records how
/// candidates were RETRIEVED). A verbatim serve still arrives via `LexicalHit`
/// retrieval; overloading `FusionPath` with a `Verbatim` variant would conflate
/// the retrieval axis with the delivery axis (and perturb every existing
/// `FusionPath` serialisation/test). A distinct type keeps the two concerns
/// separable in the telemetry — the paper's finding is precisely that these are
/// different decisions (retrieve-and-restate vs serve-the-scaffold).
///
/// Serialises lowercase (`"delegated"`/`"verbatim"`) to sit beside the existing
/// lowercase `loom.mode` telemetry rather than the CamelCase enum-variant form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServedMode {
    /// The scaffold was injected and the request delegated to the model backend
    /// (the current, default behaviour).
    Delegated,
    /// The high-confidence scaffold was served verbatim WITHOUT calling the
    /// backend — the paper's serving-regime finding realised (F1).
    Verbatim,
    /// The caller asked for the model alone (`loom_options.scaffold = false`):
    /// no retrieval, no injection, no thinking control. The façade acted as a
    /// plain proxy, so nothing on this path is corpus-backed, by design (ADR-139).
    Passthrough,
    /// No answer was delivered: the delegation failed (backend unreachable,
    /// non-2xx, or absent). The grounding contract still applies — a consumer
    /// must be able to tell "the corpus had nothing" from "the model was down",
    /// and only a grounding block on the failure path can carry that (ADR-138
    /// closeout).
    Failed,
}

impl ServedMode {
    /// The mode of a request the backend answered: a passthrough when the
    /// caller asked for the model alone, a plain delegation otherwise.
    #[must_use]
    pub fn delegated(passthrough: bool) -> Self {
        if passthrough {
            Self::Passthrough
        } else {
            Self::Delegated
        }
    }
}

/// Exposure telemetry (F2): after an answer returns, how many of the injected
/// scaffold's titles the answer actually restated. `targets` is the count of
/// distinct served titles (class titles + serialised relation-target titles that
/// survived the budget clamp), `delivered` how many of those appear in the
/// answer, and `dropped` the (capped) list of served-but-omitted titles. This is
/// the paper's copy-fidelity deficit made observable per request (~1 in 14
/// exposed items dropped, n10).
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ExposureReport {
    pub targets: usize,
    pub delivered: usize,
    pub dropped: Vec<String>,
}

/// Knobs for a scaffold assembly (the Python `scaffold()` arguments, typed).
/// `path` is threaded so the assembled `Scaffold` records which fusion route
/// produced it; use `with_path` to stamp it inside the fusion pipeline.
#[derive(Clone, Debug)]
pub struct ScaffoldOpts {
    pub budget_tokens: usize,
    pub hops: usize,
    pub prose: bool,
    pub confidence_injection: bool,
    pub max_seeds: usize,
    pub k_semantic: usize,
    pub path: FusionPath,
}

impl ScaffoldOpts {
    /// Stamp the fusion route this assembly is taking (consumed builder-style).
    #[must_use]
    pub fn with_path(mut self, path: FusionPath) -> Self {
        self.path = path;
        self
    }
}

impl Default for ScaffoldOpts {
    fn default() -> Self {
        // Defaults mirror the §10 config table: ONTOLOGY_BUDGET=1500,
        // LOOM_SEMANTIC_K=5, LOOM_CONFIDENCE_INJECTION=0.
        Self {
            budget_tokens: 1500,
            hops: 1,
            prose: true,
            confidence_injection: false,
            max_seeds: 6,
            k_semantic: 5,
            path: FusionPath::NoMatch,
        }
    }
}

// --- the graph + backend value types (§4 supporting types) ------------------

/// A read-only SPARQL result, engine-neutral. `boolean` is set for ASK;
/// `columns`/`rows` for SELECT; `truncated` flags a server-side row-cap hit.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SparqlResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub boolean: Option<bool>,
    pub truncated: bool,
}

/// A label/substring hit from the graph store's `rdfs:label` / `skos:prefLabel`
/// / `ngm:title` search. Resolves to an addressable `Iri` (I-P1).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LabelHit {
    pub iri: Iri,
    pub label: String,
    pub predicate: String,
}

/// The graph adapter's health. `/health` serves it without the text of any
/// statement (no `rejected`, and one fixed sentence for `error`); the
/// authenticated `GET /loom/generation` carries that text, shortened.
#[derive(Clone, Debug, serde::Serialize)]
pub struct GraphStatus {
    pub available: bool,
    pub triples: usize,
    pub loaded_files: Vec<String>,
    pub error: Option<String>,
    /// The `owl:versionIRI` of the loaded `owl:Ontology` header: the served
    /// ontology's own identity, which addresses its asserted graph (ADR-2128).
    /// `None` when the graph is unavailable or carries no header.
    pub version_iri: Option<String>,
    /// Statements of the published Turtle left out because a term in them is
    /// invalid (an IRI or language tag a strict parser refuses). Only
    /// statements of the few allowlisted citation predicates, and the axiom
    /// annotations that carry them, are ever left out; any other statement
    /// with an invalid term refuses the whole graph instead. A bundle with more than the adapter's cap is
    /// refused whole. `0` when everything loaded, and exact: this count is not
    /// limited to the samples below.
    pub rejected_statements: usize,
    /// The first rejected statements, each naming its file, subject, predicate,
    /// the offending term and why (at most a handful, for brevity; the count
    /// above is exact, and the promotion record carries every statement).
    pub rejected: Vec<String>,
    /// `true` when `rejected_statements > 0`: the store serves a SUBSET of the
    /// published Turtle, so the generation is partial however well its marker
    /// and digests verify. `/health` repeats it as `generation.partial` and the
    /// MCP manifest names `graph-partial` among its `degraded` entries.
    pub partial: bool,
    /// `sha256:<64 hex>` over the statements ACTUALLY LOADED into the store
    /// (the digest of the SERVED graph), or `None` when the graph is
    /// unavailable.
    ///
    /// It is computed over the input statements in parse order, each file in
    /// the adapter's fixed order, excluding the statements left out, each
    /// rendered as one N-Triples line in which blank nodes are renamed
    /// `_:b0`, `_:b1`, ... by first appearance in the file (the parser's own
    /// blank-node labels vary from load to load, parse order does not). It is
    /// therefore stable for identical input bytes, and it changes when a
    /// statement is left out, which the bundle digests below cannot show.
    ///
    /// It is NOT any digest the producer records, and never equals one, even
    /// when nothing was left out: `content_digest` (here and on the bundle
    /// identity) covers the artefact FILES' bytes as the build or this process
    /// read them, and `ontology_digest` (the tail of `version_iri`) is the
    /// producer's digest of the graph it emitted, in its own canonical form.
    /// Both name the full bundle. Compare this field with the digest of
    /// the same bytes loaded elsewhere, not with those.
    pub served_graph_digest: Option<String>,
}

/// One statement of the published Turtle that the graph store left out
/// because a term in it is invalid, in full. A promotion records every one
/// (the count is bounded by the adapter's `MAX_REJECTED_STATEMENTS`).
///
/// Terms are N-Triples text (`<iri>`, `"text"@en`, `_:b0`); a blank node is
/// renamed by first appearance in its file, as in the served-graph digest.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RejectedStatement {
    /// The published file the statement was in (`ontology.ttl`, ...).
    pub file: String,
    /// The subject term.
    pub subject: String,
    /// The predicate term.
    pub predicate: String,
    /// The object term.
    pub object: String,
    /// Why it was left out: the invalid term, or the axiom annotation it went
    /// with.
    pub reason: String,
}

/// The model backend's reply — HTTP status + the raw OpenAI-shaped JSON body,
/// so the facade can annotate the 200 with its `loom:{…}` block or propagate a
/// labelled failure.
#[derive(Clone, Debug, serde::Serialize)]
pub struct BackendResponse {
    pub status: u16,
    pub body: serde_json::Value,
}

/// Chain-hash id of an attestation-ledger entry (build/CI path only).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LedgerEntryId(pub String);

// --- the generation boundary (ADR-135 D2.1) ---------------------------------

/// Content-addressed corpus snapshot identity. Two units with different
/// `GenerationId` must NEVER be served together (never-mixed-build).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GenerationId(pub String); // commitSha||buildId, or the mirror generation ISO stamp

/// The full generation descriptor the mirror promotes and `/health` reports.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Generation {
    /// Recorded bundle compiler; legacy missing metadata remains unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_by: Option<ontomark_parse::provenance::BuildProducer>,
    pub id: GenerationId,
    pub source: GenerationSource, // build-manifest | mirror-manifest | scaffold-index
    pub generated_at: Option<String>,
    pub commit_sha: Option<String>,
    /// When this generation was put in service by `promote_generation`
    /// (RFC 3339 UTC). `None` for a bundle nobody promoted explicitly.
    pub promoted_at: Option<String>,
    /// Who or what promoted it (an operator name or `loom-nightly`), as
    /// recorded in the commit marker at promotion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_by: Option<String>,
    /// The generation id this promotion replaced, if one was in service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_generation: Option<String>,
    pub cluster_span_seconds: Option<f64>,
    pub artifacts: Vec<ArtifactSha>, // per-artifact sha256 (never-mixed proof)
    pub verified_single_generation: bool,
    pub class_count: Option<usize>,
    /// The digest the BUILD recorded over its own artefact set (`content_digest`
    /// in the `vault build` marker). Distinct from
    /// [`ServingIdentity::content_digest`](crate::bundle::ServingIdentity),
    /// which this process computes over the bytes it actually read: when both
    /// are present and disagree, the disk is not the bundle the builder
    /// committed. `None` on the older mirror marker, which records no such
    /// digest. It names the artefact FILES of the whole bundle, so it does not
    /// change when the graph store leaves statements out of what it serves;
    /// [`GraphStatus::served_graph_digest`] covers that.
    #[serde(default)]
    pub content_digest: Option<String>,
    /// Pages in the source vault at this generation (`page_count`). Reported
    /// beside `class_count` because a class count alone cannot show that a
    /// build dropped half the corpus.
    #[serde(default)]
    pub page_count: Option<usize>,
    /// The `ontology/vocabulary.yaml` version the build validated against —
    /// the schema half of the generation's identity.
    #[serde(default)]
    pub vocabulary_version: Option<u32>,
    /// `sha256-12-<hex>` over the asserted graph the build emitted
    /// (`ontology_digest` in the `ontomark build` marker): the tail of the
    /// served `ontology.ttl`'s `owl:versionIRI` (VisionClaw ADR-2128). Unlike
    /// `content_digest` it moves when the vocabulary or the emitter changes
    /// the ontology under unchanged pages. `None` on a marker that records
    /// none (older builds, the mirror marker). Like `content_digest` it names
    /// the whole bundle as the producer emitted it, not the graph the store
    /// serves when it leaves statements out ([`GraphStatus::served_graph_digest`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ontology_digest: Option<String>,
    /// OKF lifecycle: the instant after which this generation should be treated
    /// as stale (RFC 3339, or a bare `YYYY-MM-DD` date). Carried, reported on
    /// `/health` and named in the MCP manifest's `degraded` list — never
    /// enforced: a stale generation is still served, honestly labelled.
    #[serde(default)]
    pub stale_after: Option<String>,
}

impl Generation {
    /// Whether `now` is past [`Self::stale_after`].
    ///
    /// `None` when the generation declares no expiry — which is a different
    /// answer from "not stale", and the caller must be able to tell them apart.
    ///
    /// Both stamps are compared as ISO-8601 strings, which order correctly by
    /// ordinary string comparison when they are UTC and equally precise. A
    /// date-only `stale_after` (`2026-10-06`) is compared against the date half
    /// of `now`, so a generation stales at the END of its declared day rather
    /// than at midnight of it.
    ///
    /// The clock is the caller's: the domain holds no I/O, and that includes
    /// the time.
    #[must_use]
    pub fn is_stale(&self, now: &str) -> Option<bool> {
        let stale_after = self.stale_after.as_deref()?.trim();
        if stale_after.is_empty() {
            return None;
        }
        Some(if stale_after.len() == 10 {
            now.get(..10).unwrap_or(now) > stale_after
        } else {
            now > stale_after
        })
    }
}

impl PartialEq for Generation {
    /// Generation equality is IDENTITY equality — two descriptors are the same
    /// generation iff their `id` matches. The fusion parity guard (§6) compares
    /// generations this way; the descriptor's mutable metadata is irrelevant.
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ArtifactSha {
    pub name: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GenerationSource {
    BuildManifest,
    /// The `vault build` generation marker (PRD sovereign-corpus C3): an `id`
    /// of `visionGraph@<sha>`, a content digest, corpus counts and a lifecycle
    /// `stale_after`. The current source for a bundle built by the vault CLI.
    VaultBuild,
    MirrorManifest,
    ScaffoldIndex,
    Unavailable,
}

// --- the gate verdict (ADR-136 D5) ------------------------------------------

/// Outcome of a domain-predicate check (SSOT/conflict predicates stay
/// Loom-owned). On the build/CI path this becomes a chain-hashed
/// `AttestationLedger` entry.
#[derive(Clone, Debug, serde::Serialize)]
pub struct GateVerdict {
    pub predicate: String, // e.g. "class_count_parity", "no_mixed_generation"
    pub passed: bool,
    pub detail: Option<String>,
    pub subject: Option<Iri>, // the unit/generation the predicate ran over
}
