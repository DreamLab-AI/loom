//! What `GET /health`, which needs no token, says about statements the graph
//! store left out or refused: how many, never which. Their text comes from the
//! corpus and can be of any length; the authenticated `GET /loom/generation`
//! carries a capped, shortened form for whoever has to mend it.

mod common;

use axum::http::StatusCode;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use common::{call, send, TestEnv, TestEnvBuilder};
use loom_facade::access::CallerTokens;
use loom_facade::Security;

const TOKEN: &str = "dashboard-read-token-for-tests";
const MARK: &str = "only-the-corpus-author-knows";

fn env(ttl: &str) -> TestEnv {
    let hash = hex::encode(Sha256::digest(TOKEN.as_bytes()));
    TestEnvBuilder::new()
        .with_graph_ttl(ttl)
        .with_security(Security {
            callers: Some(CallerTokens::parse(&format!("dashboard read {hash}\n")).expect("file")),
            ..Security::default()
        })
        .build()
}

/// Twelve left-out citations, each with a 100 kB address.
fn left_out() -> String {
    use std::fmt::Write as _;
    let mut ttl = "<urn:x:a> a <http://www.w3.org/2002/07/owl#Class> .\n".to_owned();
    for n in 0..12 {
        writeln!(
            ttl,
            "<urn:x:a> <http://purl.org/dc/terms/source> <https://e.org/{MARK}/{n}[{}]> .",
            "x".repeat(100_000)
        )
        .expect("write");
    }
    ttl
}

async fn health(env: &TestEnv) -> Value {
    let (status, body) = call(env.router(), "GET", "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn generation(env: &TestEnv) -> Value {
    let (status, _) = call(env.router(), "GET", "/loom/generation", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "it needs a token");
    let bearer = format!("Bearer {TOKEN}");
    let headers = [("authorization", bearer.as_str())];
    let (status, _, body) = send(env.router(), "GET", "/loom/generation", &headers, None).await;
    assert_eq!(status, StatusCode::OK);
    body
}

#[tokio::test]
async fn health_counts_the_statements_left_out_and_quotes_none() {
    let env = env(&left_out());
    let health = health(&env).await;
    assert_eq!(health["graph"]["available"], true, "{}", health["graph"]);
    assert_eq!(health["graph"]["rejected_statements"], 12);
    assert_eq!(health["graph"]["partial"], true);
    assert!(health["graph"].get("rejected").is_none());
    let text = health.to_string();
    assert!(!text.contains(MARK), "/health quotes the corpus");
    assert!(text.len() < 10_000, "/health is {} bytes", text.len());

    let graph = &generation(&env).await["graph"];
    assert_eq!(graph["rejected_statements"], 12);
    let samples = graph["rejected"].as_array().expect("samples");
    assert_eq!(samples.len(), 8);
    for sample in samples {
        let sample = sample.as_str().expect("text");
        assert!(sample.contains("urn:x:a"), "{sample}");
        assert!(sample.chars().count() <= 303, "{}", sample.len());
        assert!(sample.ends_with("..."), "a cut is marked: {sample}");
    }
}

#[tokio::test]
async fn health_says_that_a_graph_was_refused_and_not_over_which_statement() {
    let env = env(&format!(
        "<urn:x:a> <http://www.w3.org/2004/02/skos/core#broader> <https://e.org/{MARK}[{}]> .\n",
        "x".repeat(100_000)
    ));
    let health = health(&env).await;
    assert_eq!(health["graph"]["available"], false);
    let error = health["graph"]["error"].as_str().expect("an error");
    assert!(error.contains("/loom/generation"), "{error}");
    assert!(!health.to_string().contains(MARK));

    let graph = &generation(&env).await["graph"];
    let error = graph["error"].as_str().expect("the reason");
    assert!(error.contains("ontology.ttl"), "{error}");
    assert!(error.chars().count() <= 303, "{}", error.len());
}

#[tokio::test]
async fn a_graph_that_loaded_whole_reports_no_error() {
    let env = env("<urn:x:a> a <http://www.w3.org/2002/07/owl#Class> .");
    let health = health(&env).await;
    assert_eq!(health["graph"]["error"], Value::Null);
    assert_eq!(health["graph"]["rejected_statements"], 0);
    let graph = &generation(&env).await["graph"];
    assert_eq!(graph["rejected"], json!([]));
    assert_eq!(graph["error"], Value::Null);
}

#[tokio::test]
async fn a_service_call_spelt_like_a_prefix_label_is_refused_by_the_route() {
    let env = TestEnvBuilder::new()
        .with_graph_ttl("<urn:x:a> <urn:x:p> <urn:x:b> .")
        .build();
    let query = "PREFIX : <http://127.0.0.1:9/> SELECT * { SERVICE:x { ?s ?p ?o } }";
    let (status, body) = call(
        env.router(),
        "POST",
        "/loom/sparql",
        Some(json!({ "query": query })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("SERVICE is not served"), "{body}");
}
