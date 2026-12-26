//! `GET /health` — the operator's one-stop honesty surface, and the contract the
//! confidence-check evaluator deserialises.
//!
//! It is a SUPERSET of the Python façade's shape: every key the reference served
//! is still there and still means the same thing; the additions
//! (`injection_policy`, `serving`, `confidence`) answer the question the old
//! block could not — "is this node grounding anything, and how confidently?".
//! Without them a deployment can only discover a mis-set gate by diffing answers.
//!
//! [`HealthResponse`] is a typed, round-trippable struct rather than an ad-hoc
//! `json!` literal so an evaluator can `serde_json::from_slice` it and get a
//! compile error when the shape moves, instead of a silent `None`. The three
//! adapter-status members stay `Value`: they are re-serialised domain types
//! (`GraphStatus`, `Generation`) whose own shape is owned elsewhere, and pinning
//! them here would make this struct a second, drifting definition of them.

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use loom_domain::{GraphStatus, ScoreScale, ServingIdentity};

use crate::build_info::BuildInfo;
use crate::state::{AppState, ConfidenceStats};

/// The full `/health` body. Public + `Deserialize` so out-of-process checkers
/// (the confidence-check bin, deploy smoke tests) can consume it typed.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HealthResponse {
    /// Whether the node answers. A start-up fallback still answers, so this
    /// stays `true`; read `status` for whether it is the intended generation.
    pub ok: bool,
    /// `"serving"` for the generation in the data directory, `"fallback"` when
    /// the node started on a retained previous generation because the current
    /// one failed to activate. Anything keyed on health must read this.
    #[serde(default = "default_status")]
    pub status: String,
    /// Present only when `status` is `"fallback"`: the generation that failed
    /// and why, and the generation being served instead.
    #[serde(default)]
    pub fallback: Option<crate::fallback::FallbackInfo>,
    pub facet: String,
    pub mode: String,
    /// The backend endpoint, or `null` on a retrieval-only node.
    pub backend: Option<String>,
    /// `null` when there is no backend configured (Python parity).
    pub backend_reachable: Option<bool>,
    pub index_classes: usize,
    /// `GraphStatus` without the text of any statement ([`public_graph`]) —
    /// `{available, triples, loaded_files, error, version_iri,
    /// rejected_statements, partial, served_graph_digest}`. `error` is `null` or
    /// one fixed sentence; which statements were left out, and why a graph was
    /// refused, is in the authenticated `GET /loom/generation` under `graph`.
    ///
    /// `served_graph_digest` is the digest of the graph the store SERVES, over
    /// the statements actually loaded (see `GraphStatus::served_graph_digest`
    /// for its definition). It is not the bundle's `content_digest` (a digest
    /// of the artefact files) nor its `ontology_digest` (the producer's digest
    /// of the graph it emitted), and it never equals either; when
    /// `rejected_statements` is above zero the bundle digests describe more
    /// than is served, and `partial` is `true`.
    pub graph: Value,
    /// `{ready, generation, qualification}` for the HNSW artifact. The
    /// qualification block is the ADR-137 closeout surface: effective
    /// dimensions, effective metric, declared embedding model, and every reason
    /// the artefact was rejected. `ready` is DERIVED from it, so the two can
    /// never disagree.
    pub semantic: Value,
    /// The `Generation` this node is SERVING — the identity captured when the
    /// bundle was activated, not a fresh read of the data directory (ADR-135
    /// closeout). `serving_bundle` below carries the disk view beside it.
    ///
    /// Two keys are added to the serialised descriptor here rather than stored
    /// on it: `stale_after` (the generation's own OKF lifecycle promise, echoed
    /// so an operator does not have to open the bundle to find it) and `stale`,
    /// this node's judgement of that promise against its clock (ADR-141). A
    /// generation with no promise reports `stale: false, stale_after: null` —
    /// it cannot have broken a promise it never made.
    ///
    /// A third key, `partial`, is `true` when the graph store left any
    /// statement of the bundle's Turtle out for an invalid term
    /// (`graph.rejected_statements > 0`): the `content_digest` and
    /// `ontology_digest` here still name the WHOLE bundle, and the graph
    /// served is a subset, whose own digest is `graph.served_graph_digest`.
    pub generation: Value,
    /// The activated bundle: its immutable identity, its lifecycle phase, and
    /// how the disk currently compares to it.
    pub serving_bundle: ServingBundleBlock,
    /// The compile-time release identity, including the SIBLING RuVector
    /// revision a Loom commit cannot pin on its own (ADR-137 closeout).
    pub build: BuildInfo,
    pub deploy_profile: String,
    pub injection_policy: InjectionPolicyBlock,
    pub serving: ServingBlock,
    pub confidence: ConfidenceStats,
    /// The ontology producer this build pins and whether ontomark's
    /// private-name conformance test is active for it
    /// ([`crate::producer::ProducerStatus`]). `null` from a node built before
    /// the field existed.
    #[serde(default)]
    pub producer: Option<crate::producer::ProducerStatus>,
    /// Whether `POST /loom/attest` is open to the network: `true` when signers
    /// and caller tokens are both off while the listener is not on loopback,
    /// `false` otherwise. A plain boolean on purpose: this route needs no
    /// token, so it names no setting, no bind address and no consequence (the
    /// detailed sentence is in the start-up log). `false` also reads for a
    /// reverse proxy forwarding to a loopback bind, where the route is in fact
    /// reachable. `null` from a node built before the field existed. Before
    /// 2026-12-21 this was an object `{"open_to_network", "reason"}`. See
    /// `docs/auth-and-signed-attest.md`.
    #[serde(default)]
    pub attest_exposure: Option<bool>,
    /// Whether the nightly promotion refused the corpus's newest revision, so that
    /// the installed generation stays: `null` when this node cannot tell. How often
    /// and why are in the authenticated `GET /loom/generation` under `nightly`
    /// ([`crate::nightly::NightlyStatus`]).
    #[serde(default)]
    pub nightly_refused: Option<bool>,
}

fn default_status() -> String {
    "serving".to_owned()
}

/// The confidence gate's configuration, verbatim from `InjectionPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct InjectionPolicyBlock {
    pub confidence_injection: bool,
    pub strong_match_score: f64,
    pub min_inject_score: f64,
    pub min_inject_fraction: f64,
    /// Always `"lexical-additive"`: the gate's thresholds live on the lexical
    /// matcher's additive scale (`EXACT_TITLE_WEIGHT` per exactly-matched title
    /// word), whatever a given request's `signal` turned out to be. Naming the
    /// scale here stops a reader treating `min_inject_score: 2.0` as a
    /// probability.
    pub score_scale: ScoreScale,
}

/// The serving-regime configuration: when this node answers from the scaffold
/// itself, and whether the semantic fallback may run.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ServingBlock {
    pub verbatim_mode: bool,
    pub verbatim_threshold: f64,
    pub semantic_fallback: bool,
    /// Cosine floor for a semantic candidate to inject. `null` ⇒ unset, and with
    /// it unset NO semantic candidate may inject (bench-set, no default).
    pub semantic_min_inject: Option<f64>,
}

/// The serving-bundle block: which bundle is loaded, how far through its
/// lifecycle it is, and whether the data directory has moved on without it.
///
/// `disk_matches_loaded: false` is the review's mismatch made visible: a
/// promotion has landed that this process has NOT activated, and the answer is a
/// restart, not a reload. Reporting it here means an operator sees the pending
/// change instead of inferring it from a generation string that used to advance
/// on its own.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ServingBundleBlock {
    pub identity: ServingIdentity,
    /// What the data directory reports right now (`Generation`).
    pub disk_generation: Value,
    pub disk_matches_loaded: bool,
}

/// The most characters of a left-out statement, or of the reason a graph was
/// refused, that `GET /loom/generation` carries.
const MAX_STATEMENT_CHARS: usize = 300;

/// `text`, cut to [`MAX_STATEMENT_CHARS`] characters and `...` when it is longer.
fn shortened(text: &str) -> String {
    match text.char_indices().nth(MAX_STATEMENT_CHARS) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

/// The most characters of the ontology's version IRI that `/health` carries. The
/// producer's own (`<ontology>/sha256-12-<hex>`) is far shorter.
const MAX_VERSION_CHARS: usize = 200;

/// An IRI out of the corpus for a route that needs no token: letters, digits and
/// `-._~:/?#@%=&+` only, any other character as `_`, cut to
/// [`MAX_VERSION_CHARS`] and `...`.
fn public_iri(iri: &str) -> String {
    let mut out: String = iri
        .chars()
        .take(MAX_VERSION_CHARS)
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || "-._~:/?#@%=&+".contains(c) => c,
            _ => '_',
        })
        .collect();
    if iri.chars().nth(MAX_VERSION_CHARS).is_some() {
        out.push_str("...");
    }
    out
}

/// The graph status for a route that needs no token: counts, never the text of a
/// statement, and the version IRI bounded ([`public_iri`]). All of it comes from
/// the corpus, and nothing bounds its length there.
fn public_graph(graph: &GraphStatus) -> Value {
    let mut value = super::to_value(graph);
    if let Some(fields) = value.as_object_mut() {
        fields.remove("rejected");
        if let Some(iri) = &graph.version_iri {
            fields.insert("version_iri".to_owned(), json!(public_iri(iri)));
        }
        if graph.error.is_some() {
            fields.insert(
                "error".to_owned(),
                json!("the graph store did not load; GET /loom/generation says why"),
            );
        }
    }
    value
}

/// What the graph store left out or refused, shortened, for the authenticated
/// `GET /loom/generation`. The store keeps a handful of samples; the promotion
/// record carries every statement in full.
pub(super) fn left_out(graph: &GraphStatus) -> Value {
    json!({
        "rejected_statements": graph.rejected_statements,
        "partial": graph.partial,
        "rejected": graph.rejected.iter().map(|s| shortened(s)).collect::<Vec<_>>(),
        "error": graph.error.as_deref().map(shortened),
        "version_iri": graph.version_iri.as_deref().map(shortened),
    })
}

pub(super) async fn health(State(st): State<AppState>) -> Response {
    let backend_configured = !st.config.backend_url.is_empty();
    // `backend_reachable` is null when there is no backend (Python parity).
    let backend_reachable = if backend_configured {
        Some(st.backend.reachable().await)
    } else {
        None
    };
    let backend = if backend_configured {
        Some(st.backend.endpoint().to_owned())
    } else {
        None
    };

    let qualification = st.semantic.qualification();
    let semantic = json!({
        "ready": st.semantic.is_ready(),
        "generation": super::to_value(&st.semantic.generation()),
        "qualification": super::to_value(&qualification),
        // The metric a score from THIS artefact may honestly be labelled with.
        // `null` when the artefact is unqualified — an unqueryable artefact has
        // no score scale, rather than a default one.
        "score_metric": qualification.served_metric().map(loom_domain::VectorMetric::as_str),
        "rejections": qualification.reasons(),
    });

    let identity = st.generation.reported_identity();
    let graph = st.graph.status();
    let mut generation = super::to_value(&identity.generation);
    if let Some(obj) = generation.as_object_mut() {
        obj.insert(
            "stale".to_owned(),
            json!(crate::bundle::generation_is_stale(&identity.generation)),
        );
        // The bundle's digests name the whole bundle; when the graph store left
        // statements out, the generation is served in part, and says so.
        obj.insert("partial".to_owned(), json!(graph.partial));
    }
    let serving_bundle = ServingBundleBlock {
        disk_generation: super::to_value(&st.generation.disk_generation()),
        disk_matches_loaded: st.generation.disk_matches_loaded(),
        identity: identity.clone(),
    };

    let fallback = st.generation.fallback().cloned();
    Json(HealthResponse {
        ok: true,
        status: if fallback.is_some() {
            "fallback".to_owned()
        } else {
            default_status()
        },
        fallback,
        facet: "loom-facade".to_owned(),
        mode: "scaffold".to_owned(),
        backend,
        backend_reachable,
        index_classes: st.retriever.class_count(),
        graph: public_graph(&graph),
        semantic,
        generation,
        serving_bundle,
        build: BuildInfo::current(),
        deploy_profile: st.config.deploy_profile.clone(),
        injection_policy: InjectionPolicyBlock {
            confidence_injection: st.policy.confidence_injection,
            strong_match_score: st.policy.strong_match_score,
            min_inject_score: st.policy.min_inject_score,
            min_inject_fraction: st.policy.min_inject_fraction,
            score_scale: ScoreScale::LexicalAdditive,
        },
        serving: ServingBlock {
            verbatim_mode: st.config.verbatim_mode,
            verbatim_threshold: st.config.verbatim_threshold,
            semantic_fallback: st.config.semantic_fallback,
            semantic_min_inject: st.config.semantic_min_inject,
        },
        confidence: st.confidence.snapshot(),
        producer: Some(crate::producer::ProducerStatus::current()),
        attest_exposure: Some(st.attest_exposure().open_to_network),
        nightly_refused: crate::nightly::NightlyStatus::read(&st.config).refused,
    })
    .into_response()
}
