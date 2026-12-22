//! The axum router (§9) + handlers, endpoint-parity with the Python façade
//! (`app/loom_facade.py` do_GET/do_POST), same paths, same aliases.
//!
//! Handler parity notes carried from the reference:
//! - `chat_completions` scaffolds the LAST user message, merges the block into
//!   the first system message (or inserts one at position 0), delegates via
//!   `ModelBackend` (which floors `max_tokens` and strips `stream` — the façade
//!   does NOT re-do that), and annotates the 200 JSON with the `loom:{…}` block.
//!   Explicit scaffold-disabled streaming bypasses this path and proxies SSE;
//! - `scaffold` returns the served block + the audit surface (`seeds`,
//!   `fusion_path`) over Python's shape, plus the `grounding` contract block;
//! - `health` (see `health.rs`) is a superset: `semantic` readiness/generation
//!   plus the gate/serving configuration and the rolling confidence window;
//! - `semantic_search` is the ONE endpoint that may show the raw index shape
//!   (bare IRI + cosine), because it is labelled as the index, not an answer —
//!   it never feeds `/v1/chat/completions`.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use loom_domain::{FusionPath, GenerationStore, Scaffold, ScaffoldOpts, ServedMode};
use loom_scaffold::message_text;
use loom_scaffold::tuning::SYSTEM_PREAMBLE;

use crate::access::CallerPolicy;
use crate::error::ApiError;
use crate::fusion::build_scaffold;
use crate::jev;
use crate::serving;
use crate::state::AppState;

#[cfg(feature = "attest")]
pub mod attest;
#[cfg(feature = "attest")]
pub mod decision_event;
pub mod grounding;
mod guard;
pub mod health;
#[cfg(feature = "attest")]
pub mod proposal;

/// Build the full §9 router around an `AppState`, with the tower layer stack:
/// the caller guard (a no-op unless `LOOM_AUTH_TOKENS_FILE` is set), timeout
/// (`LOOM_TIMEOUT`, 408 on elapse), body-size cap, CORS (permissive, mirroring
/// `Access-Control-Allow-Origin: *`, until caller tokens are on) and HTTP
/// tracing.
pub fn build_router(state: AppState) -> Router {
    let timeout = Duration::from_secs(state.config.timeout_secs);
    let max_body = state.config.max_body_bytes;
    let router = Router::new()
        .route("/health", get(health::health))
        .route("/loom/generation", get(generation))
        .route("/generation", get(generation)) // alias (Python parity)
        .route("/loom/scaffold", post(scaffold))
        .route("/scaffold", post(scaffold)) // alias
        .route("/loom/sparql", post(sparql))
        .route("/sparql", post(sparql)) // alias
        .route("/loom/search", post(search))
        .route("/search", post(search)) // alias
        .route("/loom/search/semantic", post(semantic_search)) // NEW: HNSW debug surface (gated)
        // ADR-140 D1: the agentic plane, same listener, same AppState, same gate.
        .route("/mcp", post(mcp).get(mcp_no_sse))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/models", get(models));
    // ADR-141 / contract C5: the governance ledger. Compiled only with the
    // `attest` feature (default-on) so a strictly read-only node can build
    // without a writer on the serving path at all.
    #[cfg(feature = "attest")]
    let router = router
        .route(
            "/loom/attest",
            // Writing the ledger needs the `attest` scope; the check is a
            // layer on this method of this route, not a path compared as text.
            post(attest::attest).route_layer(middleware::from_fn_with_state(
                state.clone(),
                guard::require_attest_scope,
            )),
        )
        .route("/loom/attest/verify", get(attest::verify));
    let cors = cors_layer(&state);
    router
        // Innermost of the stack, around every route and the 404 fallback:
        // a request is identified before any handler sees it, and the layers
        // outside still time, size-limit and trace a refusal.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            guard::require_caller,
        ))
        .with_state(state)
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            timeout,
        ))
        .layer(RequestBodyLimitLayer::new(max_body))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
}

/// Permissive while the node is open, as it always was. Once callers need a
/// token, a wildcard origin would let any web page spend a token a browser
/// holds, so only the origins in `LOOM_CORS_ORIGINS` are allowed (none, by
/// default) and they may send `Authorization`.
fn cors_layer(state: &AppState) -> CorsLayer {
    match state.callers {
        CallerPolicy::Open => CorsLayer::permissive(),
        CallerPolicy::Required(_) | CallerPolicy::Unloaded => CorsLayer::new()
            .allow_origin(AllowOrigin::list(state.cors_origins.iter().cloned()))
            .allow_methods([Method::GET, Method::POST])
            .allow_headers([AUTHORIZATION, CONTENT_TYPE]),
    }
}

// --- POST /mcp — the agentic plane (ADR-140 D1) -----------------------------

/// One JSON-RPC message in, one response out.
///
/// Streamable HTTP without the SSE half: this server has no server-initiated
/// messages to push, so an open event stream would be a channel that never
/// carries anything. Batching is accepted because the specification allows an
/// array, and a client that sends one should not have to discover we only take
/// singles.
async fn mcp(State(st): State<AppState>, body: Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return Json(loom_mcp::parse_error("request body is not valid JSON")).into_response();
    };

    if let Some(batch) = request.as_array() {
        let mut responses = Vec::with_capacity(batch.len());
        for message in batch {
            if let Some(r) = loom_mcp::dispatch(&st, message).await {
                responses.push(r);
            }
        }
        // An all-notification batch has no response by definition.
        return if responses.is_empty() {
            StatusCode::ACCEPTED.into_response()
        } else {
            with_serving_identity(Json(Value::Array(responses)).into_response(), &st)
        };
    }

    match loom_mcp::dispatch(&st, &request).await {
        Some(response) => with_serving_identity(Json(response).into_response(), &st),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// A GET on the MCP endpoint asks to open an SSE stream. We answer honestly
/// rather than holding a connection open that will never emit: 405 is what the
/// specification prescribes for a server that does not offer the stream.
async fn mcp_no_sse() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({
            "error": "this MCP endpoint is POST-only; it has no server-initiated stream"
        })),
    )
        .into_response()
}

// --- GET /loom/generation (+ /generation) -----------------------------------

/// The generation surface, and the one place `verify_atomicity` runs PER
/// REQUEST (ADR-135 closeout).
///
/// The review found the verifier defined and never invoked from state
/// construction or request handling. Activation now calls it once, which closes
/// the startup half; this route closes the running half, re-hashing the
/// artefacts the process actually loaded so post-activation tampering surfaces
/// as `drift.ok: false` instead of being invisible until the next restart.
///
/// The response separates the three facts the review said were being conflated:
/// what is LOADED (`identity`), what is on DISK right now (`disk`), and whether
/// the loaded bytes still verify (`drift`).
#[cfg(feature = "attest")]
fn attest_rules(st: &AppState) -> Value {
    json!({
        "requester_rule": st.attest_requesters.rule(),
        "governance_contract": {
            "revision": proposal::CONTRACT_REVISION,
            "commit": proposal::CONTRACT_COMMIT,
        },
    })
}

#[cfg(not(feature = "attest"))]
fn attest_rules(_: &AppState) -> Value {
    Value::Null
}

async fn generation(State(st): State<AppState>) -> Response {
    let identity = st.generation.reported_identity();
    let embedding = st.semantic.qualification();
    let drift = match st.generation.verify_atomicity().await {
        Ok(()) => json!({ "checked": true, "ok": true, "detail": Value::Null }),
        Err(e) => json!({ "checked": true, "ok": false, "detail": e.to_string() }),
    };
    Json(json!({
        // Python-parity: the top level still IS the served generation descriptor.
        "id": identity.generation.id,
        "source": identity.generation.source,
        "generated_at": identity.generation.generated_at,
        "commit_sha": identity.generation.commit_sha,
        "promoted_at": identity.generation.promoted_at,
        "cluster_span_seconds": identity.generation.cluster_span_seconds,
        "artifacts": identity.generation.artifacts,
        "verified_single_generation": identity.generation.verified_single_generation,
        "class_count": identity.generation.class_count,
        // The closeout additions.
        "identity": to_value(&identity),
        "embedding": {
            "model_id": embedding.model_id,
            "dimensions": embedding.dimensions,
            "metric": embedding.metric.as_str(),
            "rejections": embedding.reasons(),
        },
        "semantic_generation": to_value(&st.semantic.generation()),
        "disk": {
            "generation": to_value(&st.generation.disk_generation()),
            "matches_loaded": st.generation.disk_matches_loaded(),
        },
        "drift": drift,
        // Which statements the graph store left out, or why it refused the
        // graph, shortened. `/health`, which needs no token, has only the count.
        "graph": health::left_out(&st.graph.status()),
        // `null` for the generation in the data directory; the descriptor when
        // the node started on a retained previous generation (never `served`).
        "fallback": st.generation.fallback().map_or(Value::Null, to_value),
        // Whose case requests the ledger route relies on, and the contract its
        // rules were checked against. `null` in a build without the route.
        "attest": attest_rules(&st),
        // Whether the nightly refused the corpus's newest revision, how many runs
        // in a row and why, and its last run. `/health` has only the boolean.
        "nightly": to_value(&crate::nightly::NightlyStatus::read(&st.config)),
    }))
    .into_response()
}

// --- POST /loom/scaffold (+ /scaffold) --------------------------------------

async fn scaffold(State(st): State<AppState>, body: Bytes) -> Response {
    let j = parse_body(&body);
    let prompt = first_str(&j, &["prompt", "query"]).unwrap_or_default();
    if prompt.is_empty() {
        return bad_request("missing prompt");
    }
    let prose = j
        .get("prose")
        .and_then(Value::as_bool)
        .unwrap_or(st.config.default_prose);
    let opts = ScaffoldOpts {
        budget_tokens: usize_field(&j, "budget_tokens", st.config.budget),
        hops: usize_field(&j, "hops", st.config.default_hops),
        prose,
        confidence_injection: st.policy.confidence_injection,
        max_seeds: usize_field(&j, "max_seeds", st.config.default_max_seeds),
        k_semantic: st.config.semantic_k,
        path: FusionPath::NoMatch,
    };

    match build_scaffold(&st, &prompt, opts).await {
        Ok(s) => {
            let g = grounding::build(&st, Some(&s));
            st.confidence.record(g.decision, g.confidence);
            st.generation.mark_served();
            let status = grounding::scaffold_status(Some(&s));
            let envelope = grounding::envelope(&st, &g, status);
            debug_assert!(
                grounding::missing_contract_fields(&envelope).is_empty(),
                "scaffold path must satisfy the grounding contract"
            );
            Json(json!({
                "scaffold": s.block,
                "engaged": s.engaged,
                "approx_tokens": s.approx_tokens,
                "prose": prose,
                // `grounding` is the contract; the five keys below are the
                // pre-contract shape, kept as ALIASES for one release so
                // existing consumers (evaluators, dashboards) do not break.
                "grounding": envelope,
                "seeds": s.seeds,
                "top_score": s.top_score,
                "effective_budget": s.effective_budget,
                "fusion_path": s.fusion_path,
                "generation": to_value(&st.generation.reported_identity().generation),
            }))
            .into_response()
        }
        Err(e) => ApiError(e).into_response(),
    }
}

// --- POST /loom/sparql (+ /sparql) ------------------------------------------

async fn sparql(State(st): State<AppState>, body: Bytes) -> Response {
    let j = parse_body(&body);
    let query = first_str(&j, &["query"]).unwrap_or_default();
    if query.is_empty() {
        return bad_request("missing query");
    }
    match st.graph.query(&query).await {
        Ok(r) => with_serving_identity(Json(to_value(&r)).into_response(), &st),
        Err(e) => ApiError(e).into_response(), // BadQuery→400; GraphUnavailable→200 degraded
    }
}

// --- POST /loom/search (+ /search) ------------------------------------------

async fn search(State(st): State<AppState>, body: Bytes) -> Response {
    let j = parse_body(&body);
    let needle = first_str(&j, &["q", "query"]).unwrap_or_default();
    if needle.is_empty() {
        return bad_request("missing q");
    }
    let limit = usize_field(&j, "limit", 20);
    match st.graph.search_labels(&needle, limit).await {
        Ok(hits) => with_serving_identity(Json(to_value(&hits)).into_response(), &st),
        Err(e) => ApiError(e).into_response(),
    }
}

// Preserve existing read bodies; identity travels with the actual response.
fn with_serving_identity(mut response: Response, st: &AppState) -> Response {
    let identity = st.generation.reported_identity();
    for (name, value) in [
        ("x-loom-generation", identity.generation.id.0),
        ("x-loom-content-digest", identity.content_digest),
        (
            "x-loom-atomicity-verified",
            identity.atomicity_verified.to_string(),
        ),
    ] {
        if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

// --- POST /loom/search/semantic ---------------------------------------------

async fn semantic_search(State(st): State<AppState>, body: Bytes) -> Response {
    // Default-OFF (LOOM_SEMANTIC_DEBUG_SURFACE, audit finding 1): the labelled
    // index-debug surface is disabled unless explicitly turned on, so a bare
    // IRI+score shape can never be reached by default.
    if !st.config.semantic_debug_surface {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "semantic debug surface disabled" })),
        )
            .into_response();
    }
    let j = parse_body(&body);
    let query = first_str(&j, &["q", "query", "prompt"]).unwrap_or_default();
    if query.is_empty() {
        return bad_request("missing q");
    }
    // Debug/eval surface: honest about readiness, never markdown.
    if !st.semantic.is_ready() {
        return Json(json!({
            "ready": false,
            "results": [],
            "generation": to_value(&st.semantic.generation()),
        }))
        .into_response();
    }
    let k = usize_field(&j, "k", st.config.semantic_k);
    let qvec = match st.embedder.embed(&query).await {
        Ok(v) => v,
        Err(e) => return ApiError(e).into_response(), // embed error → 502 (labelled)
    };
    match st.semantic.nearest(&qvec, k).await {
        Ok(hits) => {
            // Bare IRI + cosine — the one place the raw index shape may show,
            // BECAUSE it is labelled as the index, not as an answer (I-P1 safe).
            let results: Vec<Value> = hits
                .iter()
                .map(|h| json!({ "iri": h.iri.as_str(), "score": h.score }))
                .collect();
            Json(json!({
                "ready": true,
                "results": results,
                "generation": to_value(&st.semantic.generation()),
            }))
            .into_response()
        }
        Err(e) => ApiError(e).into_response(), // SemanticUnready→200 degraded
    }
}

// --- POST /v1/chat/completions ----------------------------------------------

// One request handler read top to bottom; splitting it would scatter the
// order in which the scaffold, the Jev options and the upstream call happen.
#[allow(clippy::too_many_lines)]
async fn chat_completions(State(st): State<AppState>, body: Bytes) -> Response {
    let mut body_obj: Map<String, Value> = match parse_body(&body) {
        Value::Object(m) => m,
        _ => Map::new(),
    };

    let messages: Vec<Value> = body_obj
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    // Switches read from the ORIGINAL request; `loom_options` stripped in the same step.
    let flags = serving::request_flags(&mut body_obj);
    // Streaming passthrough is an opaque OpenAI transport: bypass retrieval,
    // prompt rewriting and JSON annotations, including the adapter token floor.
    // Keep scaffold-enabled streaming on its established JSON path.
    if flags.passthrough && flags.streaming {
        return streaming_passthrough(&st, Value::Object(body_obj)).await;
    }
    let delivery_shape = serving::is_delivery_lookup_shape(&messages);

    let opts = chat_scaffold_opts(&st, &body_obj);

    // Scaffold from the LAST user message; merge into the messages array.
    let last_user_text = messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| message_text(m.get("content").unwrap_or(&Value::Null)));

    let before = content_sum(&messages);
    let mut new_msgs = messages;
    let mut scaffold: Option<Scaffold> = None;

    // Jev option (default off): the query kept for the post-generation support
    // annotation, and the per-request report of what the Jev stages did.
    let jev_query = last_user_text.clone().filter(|_| !flags.passthrough);
    let mut jev_report = jev::JevReport::default();

    if let Some(text) = last_user_text.filter(|_| !flags.passthrough) {
        match build_scaffold(&st, &text, opts.clone()).await {
            Ok(s) => {
                // Jev stages run AFTER retrieval, the generation guard and the
                // scaffold=false opt-out (which skips this block entirely).
                scaffold = Some(if st.config.jev.enabled {
                    jev_stages(&st, &text, &opts, s, &mut jev_report).await
                } else {
                    s
                });
            }
            Err(e) => {
                // Parity with Python: a scaffold failure skips injection and
                // still delegates the raw prompt (never 500s the chat path).
                tracing::warn!(error = %e, "scaffold skip on chat path");
            }
        }
    }

    let engaged = scaffold.as_ref().is_some_and(|s| !s.block.is_empty());
    let fusion_path = scaffold
        .as_ref()
        .map_or(FusionPath::NoMatch, |s| s.fusion_path);
    // The contract block, built once and ALWAYS present (an honest zero on a
    // no-match, never `null`).
    let ground = grounding::build(&st, scaffold.as_ref());

    // --- F1: VERBATIM SERVING — high-confidence scaffold, no backend call. -----
    // A verbatim serve was possible in principle but declined by THIS request:
    // the distinction the grounding contract reports as `opt-out` rather than
    // folding into a plain delegation.
    let verbatim_possible =
        engaged && st.config.verbatim_mode && !flags.streaming && delivery_shape;
    let verbatim_declined = verbatim_possible && flags.opted_out;
    let verbatim_eligible = verbatim_possible && !flags.opted_out;
    if let Some(resp) = try_serve_verbatim(
        &st,
        scaffold.as_ref(),
        &ground,
        fusion_path,
        verbatim_eligible,
    ) {
        return resp;
    }
    if !flags.passthrough {
        // A passthrough never consulted the gate: keep it out of the counters.
        st.confidence.record(ground.decision, ground.confidence);
        st.generation.mark_served();
    }
    let status = grounding::chat_status(flags.passthrough, engaged, fusion_path, verbatim_declined);
    let grounding_json = grounding::envelope(&st, &ground, status);
    debug_assert!(
        grounding::missing_contract_fields(&grounding_json).is_empty(),
        "chat path must satisfy the grounding contract"
    );

    // --- DELEGATE PATH ---------------------------------------------------------
    if let Some(s) = scaffold.as_ref().filter(|s| !s.block.is_empty()) {
        merge_scaffold(&mut new_msgs, &s.block);
    }
    let after = content_sum(&new_msgs);
    let injected = after.saturating_sub(before).div_ceil(4);
    body_obj.insert("messages".to_owned(), Value::Array(new_msgs));

    // F3: thinking + budget control — only for an ENGAGED delegation. Mutates the
    // body in place (chat_template_kwargs and/or the think-token floor); never
    // touches a passthrough request. `stream` stripping and the general
    // `max_tokens` floor still happen in the backend adapter (single-sourced).
    if engaged {
        serving::apply_thinking_controls(
            &mut body_obj,
            st.config.backend_no_think,
            st.config.think_token_floor,
        );
    }
    let delegated = Value::Object(body_obj);

    match st.backend.chat(delegated).await {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::OK);
            let mut out = resp.body;
            // Annotate the 200 JSON with the fail-labelled honesty block (incl. F2).
            if resp.status == 200 {
                grounding::annotate_delegated(
                    &st,
                    &mut out,
                    scaffold.as_ref(),
                    &grounding_json,
                    fusion_path,
                    injected,
                    ServedMode::delegated(flags.passthrough),
                );
                if st.config.jev.enabled {
                    if let (Some(q), Some(s)) = (jev_query.as_deref(), scaffold.as_ref()) {
                        let answer = serving::answer_text(&out);
                        jev::check_support(&st.config.jev, q, s, &answer, &mut jev_report).await;
                    }
                    if let (Some(j), Value::Object(map)) = (jev_report.to_json(), &mut out) {
                        map.insert("jev".to_owned(), j);
                    }
                }
            }
            (status, Json(out)).into_response()
        }
        Err(e) => {
            // ADR-138 closeout: a failed delegation is still a grounded REQUEST.
            // The §7 status is unchanged; what is added is the contract, so a
            // consumer can tell an unreachable model from an empty corpus.
            let (code, body) =
                grounding::backend_failure_response(&st, e, &ground, fusion_path, injected);
            (code, Json(body)).into_response()
        }
    }
}

/// The Jev stages in order: gate (may withhold), then rank (may reorder). Each
/// is a no-op that returns its input on any fallback.
async fn jev_stages(
    st: &AppState,
    query: &str,
    opts: &ScaffoldOpts,
    scaffold: Scaffold,
    report: &mut jev::JevReport,
) -> Scaffold {
    let cfg = &st.config.jev;
    let scaffold = jev::apply_gate(
        cfg,
        st.retriever.as_ref(),
        st.policy.min_inject_score,
        query,
        scaffold,
        report,
    )
    .await;
    jev::apply_rank(cfg, st.retriever.as_ref(), query, opts, scaffold, report).await
}

/// Proxy opaque upstream SSE without inventing completion chunks or buffering.
async fn streaming_passthrough(st: &AppState, body: Value) -> Response {
    match st.backend.chat_stream(body).await {
        Ok(stream) => (
            [
                ("content-type", "text/event-stream"),
                ("cache-control", "no-cache"),
                ("x-accel-buffering", "no"),
                ("x-loom-served-mode", "passthrough"),
            ],
            Body::from_stream(stream),
        )
            .into_response(),
        Err(e) => ApiError(e).into_response(),
    }
}

/// The chat path's scaffold knobs (Python `ontology_budget`/`ontology_prose`,
/// with the §10 config as the default for each).
fn chat_scaffold_opts(st: &AppState, body: &Map<String, Value>) -> ScaffoldOpts {
    ScaffoldOpts {
        budget_tokens: body
            .get("ontology_budget")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(st.config.budget),
        hops: st.config.default_hops,
        prose: body
            .get("ontology_prose")
            .and_then(Value::as_bool)
            .unwrap_or(st.config.default_prose),
        confidence_injection: st.policy.confidence_injection,
        max_seeds: st.config.default_max_seeds,
        k_semantic: st.config.semantic_k,
        path: FusionPath::NoMatch,
    }
}

/// F1: serve the scaffold AS the answer when every precondition holds and the
/// top score clears the verbatim threshold. `None` ⇒ fall through to delegation.
///
/// The grounding is restamped here rather than at the call site because the
/// decision and the threshold BOTH change on this path: the bar cleared was the
/// verbatim threshold, not `min_inject_score`, and reporting the latter would
/// name the wrong gate.
fn try_serve_verbatim(
    st: &AppState,
    scaffold: Option<&Scaffold>,
    ground: &loom_domain::Grounding,
    fusion_path: FusionPath,
    eligible: bool,
) -> Option<Response> {
    if !eligible {
        return None;
    }
    let s = scaffold?;
    if f64::from(s.top_score) < st.config.verbatim_threshold {
        return None;
    }
    let ground = grounding::as_verbatim(ground.clone(), st.config.verbatim_threshold);
    st.confidence.record(ground.decision, ground.confidence);
    st.generation.mark_served();
    let envelope = grounding::envelope(st, &ground, loom_domain::GroundingStatus::Verbatim);
    let body = grounding::verbatim_response(st, s, &envelope, fusion_path);
    Some((StatusCode::OK, Json(body)).into_response())
}

// --- GET /v1/models ---------------------------------------------------------

async fn models(State(st): State<AppState>) -> Response {
    match st.backend.models().await {
        Ok(v) => Json(v).into_response(),
        Err(e) => ApiError(e).into_response(),
    }
}

// --- helpers ----------------------------------------------------------------

/// Merge the scaffold block into the messages array, byte-identically to
/// `loom_scaffold::scaffold_messages`: append to the first string-content system
/// message (trim-end + blank line), else insert a fresh system message at 0.
fn merge_scaffold(msgs: &mut Vec<Value>, block: &str) {
    let injection = format!("{SYSTEM_PREAMBLE}\n\n{block}");
    // Parity: it is the FIRST system message that is considered, and only if its
    // content is a plain string. A first system message carrying a parts-array
    // content falls through to the insert-at-0 branch even if a LATER system
    // message would have been appendable.
    let sys_pos = msgs
        .iter()
        .position(|m| m.get("role").and_then(Value::as_str) == Some("system"));
    match sys_pos.and_then(|i| {
        msgs[i]
            .get("content")
            .and_then(Value::as_str)
            .map(|c| (i, c.trim_end().to_owned()))
    }) {
        Some((i, existing)) => {
            msgs[i]["content"] = Value::String(format!("{existing}\n\n{injection}"));
        }
        None => {
            msgs.insert(0, json!({ "role": "system", "content": injection }));
        }
    }
}

/// Sum of message-content character counts — Python `sum(len(str(content)))`.
/// A string content counts its chars; a non-string counts its JSON text length
/// (the string case is what the chat clients send, and what parity needs exact).
fn content_sum(msgs: &[Value]) -> usize {
    msgs.iter()
        .map(|m| match m.get("content") {
            Some(Value::String(s)) => s.chars().count(),
            Some(other) => other.to_string().len(),
            None => 0,
        })
        .sum()
}

/// First present, non-empty string among `keys`.
fn first_str(j: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = j.get(*k).and_then(Value::as_str) {
            if !s.is_empty() {
                return Some(s.to_owned());
            }
        }
    }
    None
}

fn usize_field(j: &Value, key: &str, default: usize) -> usize {
    j.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(default)
}

fn parse_body(bytes: &Bytes) -> Value {
    if bytes.is_empty() {
        return Value::Object(Map::new());
    }
    serde_json::from_slice(bytes).unwrap_or_else(|_| Value::Object(Map::new()))
}

fn bad_request(detail: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": detail }))).into_response()
}

/// Serialise a domain value, falling back to `null` on the (impossible for these
/// types) serialise error rather than panicking a handler.
fn to_value<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}
