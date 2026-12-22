//! What the service says when the nightly promotion refused the corpus's newest
//! revision and kept the installed generation: a count and one fixed sentence on
//! the authenticated `GET /loom/generation`, one boolean on `GET /health`.
//!
//! The nightly writes `nightly-status.json` beside the bundles it keeps, which
//! the service reads through `LOOM_RETAINED_BUNDLES_DIR`
//! (`deploy/tests/nightly-promotion.test.sh` tests the writer).

mod common;

use axum::http::StatusCode;
use serde_json::{json, Value};

use common::{call, TestEnvBuilder};

const FILE: &str = "nightly-status.json";

/// `(health.nightly_refused, generation.nightly)` over a directory holding `text`.
async fn told(text: Option<&str>) -> (Value, Value) {
    let dir = tempfile::tempdir().expect("tempdir");
    if let Some(text) = text {
        std::fs::write(dir.path().join(FILE), text).expect("write");
    }
    let env = TestEnvBuilder::new()
        .with_retained_bundles_dir(dir.path())
        .build();
    let (status, health) = call(env.router(), "GET", "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, generation) = call(env.router(), "GET", "/loom/generation", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        health.get("nightly").is_none(),
        "/health has the boolean only"
    );
    (
        health["nightly_refused"].clone(),
        generation["nightly"].clone(),
    )
}

#[tokio::test]
async fn a_refused_release_is_counted_and_explained() {
    let (health, nightly) = told(Some(r#"{"refusals":3,"code":"release_not_allowed"}"#)).await;
    assert_eq!(health, true);
    assert_eq!(nightly["refused"], true);
    assert_eq!(nightly["refusals"], 3);
    let reason = nightly["reason"].as_str().expect("a sentence");
    assert!(reason.contains("deploy/ontomark-allowed.txt"), "{reason}");
}

#[tokio::test]
async fn each_kind_of_refusal_has_its_own_fixed_sentence() {
    let mut seen = std::collections::BTreeSet::new();
    for code in [
        "release_not_allowed",
        "pin_unusable",
        "download_mismatch",
        "profile_link",
    ] {
        let (_, nightly) = told(Some(&format!(r#"{{"refusals":1,"code":"{code}"}}"#))).await;
        seen.insert(nightly["reason"].as_str().expect("a sentence").to_owned());
    }
    assert_eq!(seen.len(), 4, "{seen:?}");
    // An unknown code is a refusal all the same, and is never repeated.
    let (health, nightly) = told(Some(r#"{"refusals":1,"code":"<b>secret</b>"}"#)).await;
    assert_eq!(health, true);
    assert!(!nightly.to_string().contains("secret"), "{nightly}");
    assert!(nightly["reason"].is_string());
}

#[tokio::test]
async fn no_record_means_nothing_was_refused() {
    let none = json!({ "refused": false, "refusals": 0, "reason": null, "last_run": null });
    assert_eq!(told(None).await, (json!(false), none));
}

#[tokio::test]
async fn what_cannot_be_read_is_unknown_and_not_a_clean_bill() {
    let huge = format!(
        r#"{{"refusals":1,"code":"release_not_allowed","x":"{}"}}"#,
        "x".repeat(100_000)
    );
    for text in ["", "{}", "not json", r#"{"refusals":-1,"code":"x"}"#, &huge] {
        let (health, nightly) = told(Some(text)).await;
        let start = &text[..text.len().min(40)];
        assert!(health.is_null(), "{start}: {health}");
        assert!(nightly["refused"].is_null(), "{start}: {nightly}");
        assert!(nightly["reason"].is_string(), "{start}: {nightly}");
    }
    // Nor when the directory it was told of is not there.
    let gone = tempfile::tempdir().expect("tempdir").path().join("gone");
    let env = TestEnvBuilder::new()
        .with_retained_bundles_dir(&gone)
        .build();
    let (_, health) = call(env.router(), "GET", "/health", None).await;
    assert!(health["nightly_refused"].is_null());
    // Nor does a node that was never told where to look claim to know.
    let env = TestEnvBuilder::new().build();
    let (_, health) = call(env.router(), "GET", "/health", None).await;
    assert!(health["nightly_refused"].is_null());
    let (_, generation) = call(env.router(), "GET", "/loom/generation", None).await;
    assert!(generation["nightly"]["refused"].is_null(), "{generation}");
}

/// `nightly.last_run` over a directory whose run record holds `text`.
async fn last_run(text: &str) -> Value {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("nightly-last-run.json"), text).expect("write");
    let env = TestEnvBuilder::new()
        .with_retained_bundles_dir(dir.path())
        .build();
    let (_, health) = call(env.router(), "GET", "/health", None).await;
    assert!(!health.to_string().contains("last_run"), "not on /health");
    let (_, generation) = call(env.router(), "GET", "/loom/generation", None).await;
    generation["nightly"]["last_run"].clone()
}

#[tokio::test]
async fn a_nightly_that_stopped_running_shows_its_age() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs();
    let started = now - 300_000;
    let run = last_run(&format!(
        r#"{{"started_at":{started},"result":"failed","ok_at":{}}}"#,
        started - 86_400
    ))
    .await;
    assert_eq!(run["started_at"], started);
    assert_eq!(run["result"], "failed");
    assert_eq!(run["ok_at"], started - 86_400);
    let age = run["age_seconds"].as_u64().expect("age");
    assert!((300_000..300_120).contains(&age), "{age}");

    let never_ok = last_run(r#"{"started_at":1,"result":"refused","ok_at":null}"#).await;
    assert!(never_ok["ok_at"].is_null());
    // A result this service does not know is not repeated.
    let odd = last_run(r#"{"started_at":1,"result":"<b>x</b>","ok_at":null}"#).await;
    assert_eq!(odd["result"], "unknown");
    for unreadable in [
        "",
        "{}",
        "not json",
        r#"{"started_at":-1,"result":"failed"}"#,
    ] {
        assert!(last_run(unreadable).await.is_null(), "{unreadable}");
    }
}
