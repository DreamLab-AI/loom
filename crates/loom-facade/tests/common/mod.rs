//! Shared test scaffolding for the loom-facade oneshot router tests: an
//! in-memory `AppState` built from the golden fixture + a tempdir, plus port
//! stubs (a call-counting `VectorIndex`, a canned/erroring `EmbeddingProvider`).
//!
//! Every EXP file drives the real `build_router` through
//! `tower::ServiceExt::oneshot` — no socket, no network (except EXP-006's
//! wiremock backend, which is a localhost mock).

#![allow(dead_code)] // each integration test compiles this module independently

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

use loom_backend_openai::OpenAiBackend;
use loom_domain::{
    ArtefactContract, ArtefactQualification, ConceptMatch, EmbeddingProvider, Generation,
    GenerationId, GenerationSource, Iri, LexicalIndex, LoomError, MatchProvenance, ModelBackend,
    VectorIndex, VectorMetric,
};
use loom_facade::bundle::LoadedBundle;
use loom_facade::state::AppState;
use loom_facade::{build_router, Config};
use loom_graph_oxigraph::{OxigraphStore, QueryLimits};
use loom_scaffold::policy::InjectionPolicy;
use loom_scaffold::LexicalRetriever;

/// The 7-class golden fixture (EXP-002 anchor), embedded at compile time.
pub const FIXTURE: &str = include_str!("../../../../tests/golden-python/fixture.json");

/// A `VectorIndex` stub: canned hits, a configurable generation + readiness, and
/// a call counter so a test can PROVE the hot path never touched it.
pub struct StubVector {
    pub ready: bool,
    pub generation: Generation,
    pub hits: Vec<ConceptMatch>,
    pub calls: Arc<AtomicUsize>,
    /// What this stub claims its artefact IS. Defaults to a qualified
    /// cosine/384/bge artefact when `ready`, and an unopened one when not — so
    /// the port invariant "readiness IS qualification" holds for the stub too,
    /// and a test that wants a rejected artefact states which axis failed.
    pub qualification: ArtefactQualification,
}

impl StubVector {
    pub fn new(ready: bool, generation: Generation, hits: Vec<ConceptMatch>) -> Self {
        let contract = ArtefactContract::bge_small_384();
        let qualification = if ready {
            contract.qualify(384, VectorMetric::Cosine, Some("bge-small-en-v1.5"))
        } else {
            ArtefactQualification::unopened(contract, "stub not ready")
        };
        Self {
            ready,
            generation,
            hits,
            calls: Arc::new(AtomicUsize::new(0)),
            qualification,
        }
    }

    /// A stub whose artefact opened but FAILED its contract — ready in the old
    /// sense, unqualified in the new one.
    pub fn unqualified(generation: Generation, observed: VectorMetric) -> Self {
        let contract = ArtefactContract::bge_small_384();
        Self {
            ready: false,
            generation,
            hits: Vec::new(),
            calls: Arc::new(AtomicUsize::new(0)),
            qualification: contract.qualify(384, observed, Some("bge-small-en-v1.5")),
        }
    }
}

#[async_trait]
impl VectorIndex for StubVector {
    async fn nearest(&self, _q: &[f32], _k: usize) -> Result<Vec<ConceptMatch>, LoomError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.hits.clone())
    }
    fn is_ready(&self) -> bool {
        self.ready
    }
    fn generation(&self) -> Generation {
        self.generation.clone()
    }
    fn qualification(&self) -> ArtefactQualification {
        self.qualification.clone()
    }
}

/// An `EmbeddingProvider` stub: returns a canned 384-vec, or an error to model a
/// disabled/unreachable embedder (the fusion degrade path).
pub struct StubEmbed {
    pub fail: bool,
}

#[async_trait]
impl EmbeddingProvider for StubEmbed {
    async fn embed(&self, _text: &str) -> Result<Vec<f32>, LoomError> {
        if self.fail {
            Err(LoomError::Embed("stub embedder disabled".to_owned()))
        } else {
            Ok(vec![0.0_f32; 384])
        }
    }
    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, LoomError> {
        if self.fail {
            return Err(LoomError::Embed("stub embedder disabled".to_owned()));
        }
        Ok(texts.iter().map(|_| vec![0.0_f32; 384]).collect())
    }
    #[allow(clippy::unnecessary_literal_bound)]
    fn model_id(&self) -> &str {
        "bge-small-en-v1.5"
    }
    fn dimensions(&self) -> usize {
        384
    }
}

/// Build a `ConceptMatch` from a fixture slug + cosine score (semantic provenance).
pub fn semantic_hit(slug: &str, score: f32) -> ConceptMatch {
    ConceptMatch {
        iri: Iri::from_slug(slug),
        score,
        provenance: MatchProvenance::SemanticHnsw,
    }
}

/// A generation descriptor with a given id (for the parity-guard tests).
pub fn generation_with_id(id: &str) -> Generation {
    Generation {
        id: GenerationId(id.to_owned()),
        built_by: None,
        source: GenerationSource::MirrorManifest,
        generated_at: Some(id.to_owned()),
        commit_sha: None,
        promoted_at: None,
        promoted_by: None,
        previous_generation: None,
        cluster_span_seconds: None,
        artifacts: Vec::new(),
        verified_single_generation: true,
        class_count: None,
        content_digest: None,
        page_count: None,
        ontology_digest: None,
        vocabulary_version: None,
        stale_after: None,
    }
}

/// A fully-wired in-memory façade for a test. Owns the `TempDir` so the mirror /
/// graph data outlives the router.
pub struct TestEnv {
    pub state: AppState,
    pub lexical_generation_id: String,
    _dir: TempDir,
    pub vector_calls: Arc<AtomicUsize>,
}

/// Builder for a `TestEnv` — sensible defaults (fixture index, not-ready vector,
/// working embedder, retrieval-only backend, graph over an empty dir); override
/// the pieces a given EXP needs.
#[allow(clippy::struct_excessive_bools)] // a test builder of independent knobs
pub struct TestEnvBuilder {
    ttl: Option<String>,
    backend: Option<OpenAiBackend>,
    vector: Option<Arc<StubVector>>,
    embed_fail: bool,
    semantic_fallback: bool,
    semantic_min_inject: Option<f64>,
    semantic_debug_surface: bool,
    verbatim_mode: bool,
    verbatim_threshold: f64,
    exposure_append: bool,
    backend_no_think: bool,
    think_token_floor: u64,
    commit_marker: bool,
    vault_marker: Option<(String, Option<String>)>,
    ledger_path: Option<String>,
    profile: Option<String>,
    data_dir: Option<std::path::PathBuf>,
    jev: Option<loom_facade::jev::JevConfig>,
    security: Option<loom_facade::Security>,
    auth_tokens_file: Option<String>,
    attest_signers: Option<String>,
    attest_requesters: Option<String>,
    facade_bind: Option<String>,
    retained_bundles_dir: Option<String>,
    graph_limits: Option<QueryLimits>,
}

impl TestEnvBuilder {
    pub fn new() -> Self {
        Self {
            ttl: None,
            backend: None,
            vector: None,
            embed_fail: false,
            semantic_fallback: false,
            semantic_min_inject: None,
            semantic_debug_surface: false,
            verbatim_mode: false,
            verbatim_threshold: 8.0,
            exposure_append: false,
            backend_no_think: false,
            think_token_floor: 0, // matches Config::default — F3 off unless a test opts in
            commit_marker: false,
            vault_marker: None,
            ledger_path: None,
            profile: None,
            data_dir: None,
            jev: None,
            security: None,
            auth_tokens_file: None,
            attest_signers: None,
            attest_requesters: None,
            facade_bind: None,
            retained_bundles_dir: None,
            graph_limits: None,
        }
    }

    /// Install loaded security settings (caller tokens, CORS origins, the
    /// attestation signer roster), as the binary does after `Security::load`.
    pub fn with_security(mut self, security: loom_facade::Security) -> Self {
        self.security = Some(security);
        self
    }

    /// Set `LOOM_AUTH_TOKENS_FILE` in the config WITHOUT loading it: the state
    /// a caller would be in if it built the router and skipped `Security::load`.
    pub fn with_unloaded_auth_tokens_file(mut self, path: &str) -> Self {
        self.auth_tokens_file = Some(path.to_owned());
        self
    }

    /// Set `LOOM_ATTEST_SIGNERS` in the config WITHOUT loading it.
    pub fn with_unloaded_attest_signers(mut self, list: &str) -> Self {
        self.attest_signers = Some(list.to_owned());
        self
    }

    /// Set `LOOM_ATTEST_REQUESTERS` in the config WITHOUT loading it.
    pub fn with_unloaded_attest_requesters(mut self, list: &str) -> Self {
        self.attest_requesters = Some(list.to_owned());
        self
    }

    /// Set `LOOM_FACADE_BIND` in the config (the router is built in memory;
    /// this is only what `/health` reports on).
    pub fn with_facade_bind(mut self, bind: &str) -> Self {
        self.facade_bind = Some(bind.to_owned());
        self
    }

    /// Set `LOOM_RETAINED_BUNDLES_DIR`: where the nightly keeps its bundles and
    /// writes what it refused.
    pub fn with_retained_bundles_dir(mut self, dir: &std::path::Path) -> Self {
        self.retained_bundles_dir = Some(dir.to_string_lossy().into_owned());
        self
    }

    /// Jev option settings (default: the off default).
    pub fn with_jev(mut self, jev: loom_facade::jev::JevConfig) -> Self {
        self.jev = Some(jev);
        self
    }

    /// Build over an EXTERNAL data directory instead of a private tempdir, so
    /// two environments can be activated over literally the same bytes on the
    /// same disk — what the profile-parity test means by "the same loaded
    /// generation".
    pub fn with_data_dir(mut self, dir: &std::path::Path) -> Self {
        self.data_dir = Some(dir.to_path_buf());
        self
    }

    /// Write a real `.generation.json` commit marker over the fixture files, so
    /// the environment activates as an ATTESTED bundle rather than a degraded
    /// one (ADR-135). Without this the fixture directory is a development
    /// checkout: content-bound, but not publisher-attested.
    pub fn with_commit_marker(mut self, enabled: bool) -> Self {
        self.commit_marker = enabled;
        self
    }

    /// Write a `vault build` commit marker (contract C3, ADR-141): an
    /// `id` of `visionGraph@<sha>`, the build's own `content_digest`, corpus
    /// counts and an optional OKF `stale_after`. Mutually exclusive with
    /// [`Self::with_commit_marker`], which writes the legacy mirror shape.
    pub fn with_vault_marker(mut self, sha: &str, stale_after: Option<&str>) -> Self {
        self.vault_marker = Some((sha.to_owned(), stale_after.map(ToOwned::to_owned)));
        self
    }

    /// Point `LOOM_LEDGER_PATH` at a test-owned file so `POST /loom/attest`
    /// appends somewhere the test can inspect and throw away.
    pub fn with_ledger_path(mut self, path: &std::path::Path) -> Self {
        self.ledger_path = Some(path.to_string_lossy().into_owned());
        self
    }

    /// Set `LOOM_DEPLOY_PROFILE` for this environment (the A/B parity test).
    pub fn with_profile(mut self, profile: &str) -> Self {
        self.profile = Some(profile.to_owned());
        self
    }

    /// F1: turn on verbatim serving with an explicit top-score threshold.
    pub fn with_verbatim(mut self, enabled: bool, threshold: f64) -> Self {
        self.verbatim_mode = enabled;
        self.verbatim_threshold = threshold;
        self
    }

    /// F2: append the `Not covered above` line to answer content on drops.
    pub fn with_exposure_append(mut self, enabled: bool) -> Self {
        self.exposure_append = enabled;
        self
    }

    /// F3: no-think + think-token floor knobs.
    pub fn with_thinking(mut self, no_think: bool, think_floor: u64) -> Self {
        self.backend_no_think = no_think;
        self.think_token_floor = think_floor;
        self
    }

    /// Bound the graph store's queries explicitly instead of from the
    /// environment (deadline, slots, row limits).
    pub fn with_graph_limits(mut self, limits: QueryLimits) -> Self {
        self.graph_limits = Some(limits);
        self
    }

    /// Load a small ontology into the graph store (writes `ontology.ttl`, which
    /// is on the store's allowlist), making the graph AVAILABLE.
    pub fn with_graph_ttl(mut self, ttl: &str) -> Self {
        self.ttl = Some(ttl.to_owned());
        self
    }

    pub fn with_backend(mut self, backend: OpenAiBackend) -> Self {
        self.backend = Some(backend);
        self
    }

    pub fn with_vector(mut self, vector: Arc<StubVector>) -> Self {
        self.vector = Some(vector);
        self
    }

    pub fn with_embed_fail(mut self, fail: bool) -> Self {
        self.embed_fail = fail;
        self
    }

    pub fn with_semantic_fallback(mut self, enabled: bool, min_inject: Option<f64>) -> Self {
        self.semantic_fallback = enabled;
        self.semantic_min_inject = min_inject;
        self
    }

    /// Turn on the `/loom/search/semantic` debug surface (default-off, audit
    /// finding 1). Off ⇒ the route answers 404.
    pub fn with_semantic_debug_surface(mut self, enabled: bool) -> Self {
        self.semantic_debug_surface = enabled;
        self
    }

    pub fn build(self) -> TestEnv {
        // The tempdir is always created (it owns cleanup); an external
        // `data_dir` simply redirects where the fixture is written and read.
        let dir = TempDir::new().expect("tempdir");
        let data_dir = self
            .data_dir
            .clone()
            .unwrap_or_else(|| dir.path().to_path_buf());
        let index_path = data_dir.join("scaffold-index.json");
        std::fs::write(&index_path, FIXTURE).expect("write fixture index");
        if let Some(ttl) = &self.ttl {
            std::fs::write(data_dir.join("ontology.ttl"), ttl).expect("write ttl");
        }
        if self.commit_marker {
            write_commit_marker(&data_dir, &["scaffold-index.json"]);
        }
        if let Some((sha, stale_after)) = &self.vault_marker {
            write_vault_marker(
                &data_dir,
                &["scaffold-index.json"],
                sha,
                stale_after.as_deref(),
            );
        }

        let retriever = LexicalRetriever::from_json_str(FIXTURE).expect("fixture retriever");
        let lexical_generation_id = retriever.generation().id.0.clone();

        let vector: Arc<StubVector> = self.vector.unwrap_or_else(|| {
            Arc::new(StubVector::new(false, generation_with_id("none"), vec![]))
        });
        let vector_calls = Arc::clone(&vector.calls);

        let backend = self
            .backend
            .unwrap_or_else(|| OpenAiBackend::new("", Duration::from_secs(5), 1536));

        let config = Config {
            index_path: index_path.to_string_lossy().into_owned(),
            backend_url: backend.endpoint().to_owned(),
            semantic_fallback: self.semantic_fallback,
            semantic_min_inject: self.semantic_min_inject,
            semantic_debug_surface: self.semantic_debug_surface,
            verbatim_mode: self.verbatim_mode,
            verbatim_threshold: self.verbatim_threshold,
            exposure_append: self.exposure_append,
            backend_no_think: self.backend_no_think,
            think_token_floor: self.think_token_floor,
            jev: self.jev.clone().unwrap_or_default(),
            deploy_profile: self
                .profile
                .clone()
                .unwrap_or_else(|| Config::default().deploy_profile),
            ledger_path: self
                .ledger_path
                .clone()
                .unwrap_or_else(|| Config::default().ledger_path),
            auth_tokens_file: self.auth_tokens_file.clone(),
            attest_signers: self.attest_signers.clone(),
            attest_requesters: self.attest_requesters.clone(),
            facade_bind: self
                .facade_bind
                .clone()
                .unwrap_or_else(|| Config::default().facade_bind),
            retained_bundles_dir: self.retained_bundles_dir.clone(),
            ..Config::default()
        };

        let graph = match self.graph_limits {
            Some(limits) => OxigraphStore::load_with_limits(&data_dir, limits),
            None => OxigraphStore::load(&data_dir),
        };
        let embedder = StubEmbed {
            fail: self.embed_fail,
        };
        // Activate the fixture directory as a bundle — the same entry point the
        // composition root uses, so the tests exercise real activation rather
        // than a test-only generation source.
        let generation = LoadedBundle::activate_or_degraded(&config.index_path)
            .expect("fixture directory activates");

        let retriever = Arc::new(retriever);

        let state = AppState::new(
            retriever.clone(),
            retriever,
            vector,
            Arc::new(graph),
            Arc::new(embedder),
            Arc::new(backend),
            Arc::new(generation),
            InjectionPolicy::default(),
            config,
        );
        let state = match self.security {
            Some(security) => state.with_security(security),
            None => state,
        };

        TestEnv {
            state,
            lexical_generation_id,
            _dir: dir,
            vector_calls,
        }
    }
}

impl TestEnv {
    pub fn router(&self) -> Router {
        build_router(self.state.clone())
    }

    pub fn vector_call_count(&self) -> usize {
        self.vector_calls.load(Ordering::SeqCst)
    }
}

/// Fire a request at the router and return `(status, json_body)`. A non-JSON
/// body parses to `Value::Null` so callers can still assert the status.
pub async fn call(
    router: Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    let request = if let Some(b) = body {
        req = req.header("content-type", "application/json");
        req.body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap()
    } else {
        req.body(Body::empty()).unwrap()
    };
    let resp = router.oneshot(request).await.expect("router oneshot");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

/// [`call`] with request headers, returning the response headers too — for
/// the tests that are about `Authorization`, `WWW-Authenticate` and CORS.
pub async fn send(
    router: Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let request = if let Some(b) = body {
        req = req.header("content-type", "application/json");
        req.body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap()
    } else {
        req.body(Body::empty()).unwrap()
    };
    let resp = router.oneshot(request).await.expect("router oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, json)
}

// --- bundle fixtures ---------------------------------------------------------

/// SHA-256 of `bytes`, lower-case hex — the same digest the mirror records and
/// the activator recomputes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write as _;
        let _ = write!(acc, "{b:02x}");
        acc
    })
}

/// Write a `.generation.json` commit marker over `names` in `dir`, recording
/// each file's real digest. This is the shape `app/mirror.sh` promotes.
pub fn write_commit_marker(dir: &std::path::Path, names: &[&str]) {
    write_commit_marker_at(dir, dir, names, "2026-09-05T00:00:00Z");
}

/// As [`write_commit_marker`], but hashing the files in `content_dir` while
/// writing the marker into `marker_dir`, and stamping a chosen generation. The
/// split lets a test build a STAGING directory whose marker is correct for its
/// own contents, then promote it.
pub fn write_commit_marker_at(
    marker_dir: &std::path::Path,
    content_dir: &std::path::Path,
    names: &[&str],
    generation: &str,
) {
    let mut artifacts = serde_json::Map::new();
    for name in names {
        let bytes = std::fs::read(content_dir.join(name))
            .unwrap_or_else(|e| panic!("marker source {name}: {e}"));
        artifacts.insert(
            (*name).to_owned(),
            serde_json::json!({ "sha256": sha256_hex(&bytes), "bytes": bytes.len() }),
        );
    }
    let marker = serde_json::json!({
        "generation": generation,
        "promoted_at": generation,
        "cluster_span_seconds": 0.0,
        "artifacts": artifacts,
    });
    std::fs::write(
        marker_dir.join(".generation.json"),
        serde_json::to_vec_pretty(&marker).unwrap(),
    )
    .expect("write commit marker");
}

/// Write a `vault build` `.generation.json` (contract C3) over `names` in
/// `dir`: the `visionGraph@<sha>` identity, the build's own content digest, and
/// the artefact LIST shape (the mirror marker uses a map).
pub fn write_vault_marker(
    dir: &std::path::Path,
    names: &[&str],
    sha: &str,
    stale_after: Option<&str>,
) {
    let mut artifacts = Vec::new();
    let mut pairs: Vec<String> = Vec::new();
    for name in names {
        let bytes = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("marker source: {e}"));
        let digest = sha256_hex(&bytes);
        pairs.push(format!("{name}:{digest}"));
        artifacts.push(serde_json::json!({
            "name": name, "sha256": digest, "bytes": bytes.len()
        }));
    }
    pairs.sort();
    let mut marker = serde_json::json!({
        "id": format!("visionGraph@{sha}"),
        "commit": sha,
        "content_digest": sha256_hex(pairs.join("\n").as_bytes()),
        "generated_at": "2026-09-22T00:00:00Z",
        "class_count": 7,
        "page_count": 7,
        "vocabulary_version": 1,
        "artifacts": artifacts,
    });
    if let Some(stale_after) = stale_after {
        marker["stale_after"] = serde_json::json!(stale_after);
    }
    std::fs::write(
        dir.join(".generation.json"),
        serde_json::to_vec_pretty(&marker).unwrap(),
    )
    .expect("write vault marker");
}
