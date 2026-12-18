//! A SPARQL query cannot stall the façade (finding relayed 2026-12-18).
//!
//! Every test runs on ONE runtime thread. If a query were evaluated on it, as
//! it was before the fix, nothing else could be answered until the query
//! returned, and the concurrent requests below would time out.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::{call, TestEnvBuilder};
use loom_graph_oxigraph::QueryLimits;
use serde_json::json;

/// Returns one row, so neither the LIMIT clamp nor the row cap bounds it. Over
/// the fixture it is a 9e8-row product: only a deadline stops it.
const EXPENSIVE: &str = "SELECT (COUNT(*) AS ?n) WHERE { ?a ?b ?c . ?d ?e ?f }";

fn wide_turtle() -> String {
    let rows: Vec<String> = (0..30_000)
        .map(|i| format!("ex:s{i} ex:p ex:o{i} ."))
        .collect();
    format!("@prefix ex: <http://example.org/> .\n{}\n", rows.join("\n"))
}

fn env(timeout_ms: u64) -> common::TestEnv {
    TestEnvBuilder::new()
        .with_graph_ttl(&wide_turtle())
        .with_graph_limits(QueryLimits {
            timeout: Duration::from_millis(timeout_ms),
            max_concurrent: 1,
            ..QueryLimits::default()
        })
        .build()
}

#[tokio::test(flavor = "current_thread")]
async fn other_routes_answer_while_an_expensive_query_runs() {
    let env = env(3_000);
    let slow = tokio::spawn(call(
        env.router(),
        "POST",
        "/loom/sparql",
        Some(json!({ "query": EXPENSIVE })),
    ));
    // Let the query start, then use the façade while it is still running.
    // The wait is also the margin the queued query below has: its deadline
    // falls this long after the first query's.
    tokio::time::sleep(Duration::from_millis(400)).await;
    for _ in 0..3 {
        let health = tokio::time::timeout(
            Duration::from_millis(500),
            call(env.router(), "GET", "/health", None),
        )
        .await
        .expect("/health answered while the query ran");
        assert_eq!(health.0, StatusCode::OK);
        let scaffold = tokio::time::timeout(
            Duration::from_millis(500),
            call(
                env.router(),
                "POST",
                "/loom/scaffold",
                Some(json!({ "prompt": "anything at all" })),
            ),
        )
        .await
        .expect("/loom/scaffold answered while the query ran");
        assert_eq!(scaffold.0, StatusCode::OK);
    }
    assert!(!slow.is_finished(), "the query ended before the probes did");

    // The only slot is taken, so a second query waits. It is served as soon as
    // the first is stopped at its deadline, which shows the stopped query gave
    // its slot back. (A wait that outlasts the deadline is `query_busy`; the
    // store's own tests cover that.)
    let (status, body) = call(
        env.router(),
        "POST",
        "/loom/sparql",
        Some(json!({ "query": "ASK { ?s ?p ?o }" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["boolean"], true);

    let (status, body) = slow.await.expect("the query task did not panic");
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "body: {body}");
    assert_eq!(body["error"], "query_timeout");
}

#[tokio::test(flavor = "current_thread")]
async fn the_sparql_tool_is_stopped_at_the_same_deadline() {
    let env = env(300);
    let started = std::time::Instant::now();
    let (status, body) = call(
        env.router(),
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "loom.sparql", "arguments": { "query": EXPENSIVE } }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("timed out"), "body: {body}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the tool call took {:?} on a 300 ms deadline",
        started.elapsed()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_three_way_cross_product_is_refused_on_both_routes() {
    let env = env(300);
    let query = "SELECT * WHERE { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i }";
    let (status, body) = call(
        env.router(),
        "POST",
        "/loom/sparql",
        Some(json!({ "query": query })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|d| d.contains("cross product")),
        "body: {body}"
    );

    let (_, body) = call(
        env.router(),
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "loom.sparql", "arguments": { "query": query } }
        })),
    )
    .await;
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("cross product")),
        "body: {body}"
    );
}

/// Each of these took the whole process down before the fix: the first by
/// overflowing the parser's stack, the second by building a 2 GiB string with
/// no store read for a deadline to act on. Both are a few kilobytes of text.
#[tokio::test(flavor = "current_thread")]
async fn queries_that_killed_the_process_are_refused_on_both_routes() {
    let env = env(2_000);
    let nested = format!("ASK {}?s ?p ?o{}", "{".repeat(1_000), "}".repeat(1_000));
    let binds: Vec<String> = (1..=31)
        .map(|i| format!("BIND(CONCAT(?v{p}, ?v{p}) AS ?v{i})", p = i - 1))
        .collect();
    let doubling = format!("SELECT ?v31 {{ BIND(\"x\" AS ?v0) {} }}", binds.join(" "));

    for (query, reason) in [(nested, "nests"), (doubling, "bytes")] {
        let (status, body) = call(
            env.router(),
            "POST",
            "/loom/sparql",
            Some(json!({ "query": query })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
        assert!(
            body["detail"].as_str().is_some_and(|d| d.contains(reason)),
            "body: {body}"
        );

        let (_, body) = call(
            env.router(),
            "POST",
            "/mcp",
            Some(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "loom.sparql", "arguments": { "query": query } }
            })),
        )
        .await;
        assert!(
            body["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains(reason)),
            "body: {body}"
        );
    }

    // Still serving.
    let (status, body) = call(
        env.router(),
        "POST",
        "/loom/sparql",
        Some(json!({ "query": "ASK { ?s ?p ?o }" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["boolean"], true);
}
