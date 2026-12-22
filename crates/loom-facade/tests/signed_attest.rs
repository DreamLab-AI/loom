//! Signed attestations (`LOOM_ATTEST_SIGNERS`) — docs/auth-and-signed-attest.md.
//!
//! 1. Unset, `POST /loom/attest` ledgers what it is sent, exactly as before.
//! 2. Set, a row is written only for a kind-31403 event that verifies, was
//!    signed by a listed key and says what the request says; the row's signer
//!    is the verified key, and the event's id and hash are recorded.
//! 3. Each refusal has its status, and none of them writes a row.
//! 4. The same event twice is one row.
//! 5. A ledger written before any of this still verifies, and still chains.
//! 6. With the roster on, an expiry (which nobody signs) is refused, as before,
//!    unless `LOOM_ATTEST_EXPIRY_CALLERS` names the
//!    authenticated caller sending it, the request carries the case's signed
//!    kind-31402 request, and that request's `stale_after` has passed by the
//!    service's clock. Then it is an unsigned row that admits nothing.
//! 7. A valid signed decision for the case replaces the expiry when it was signed
//!    before the deadline, however late it is delivered. One signed after it is
//!    recorded and never in force.
//!
//! What a decision adopts, and when the Loom vouches for it, is in
//! `decision_proposal.rs`.
#![cfg(feature = "attest")]

mod common;

use axum::http::StatusCode;
use k256::schnorr::SigningKey;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use common::{call, send, TestEnv, TestEnvBuilder};
use loom_facade::access::{CallerTokens, ExpiryCallers};
use loom_facade::routes::decision_event::SignerRoster;
use loom_facade::Security;

/// A proposal digest: the 31402's `d` tag, and so the 31403's (contract C5).
const CASE: &str = "4f1c2d3e5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f";
const IRI: &str = "urn:ngm:class:test-page";

/// The moment the tests treat as "when the events were signed": an hour ago,
/// fixed for the run. The route refuses a `created_at` more than seven days
/// from the service's clock (the forum relay's bound), so fixed historic
/// timestamps would be refused; every event here is dated from this base.
fn base() -> u64 {
    static BASE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BASE.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the clock is after 1970")
            .as_secs()
            - 3_600
    })
}

/// The default `created_at` of [`sign`].
fn signed_at() -> u64 {
    base() + 60
}

/// A human on the roster, and somebody who is not.
fn human() -> SigningKey {
    SigningKey::from_slice(&[0x11; 32]).expect("a valid secret key")
}
fn stranger() -> SigningKey {
    SigningKey::from_slice(&[0x22; 32]).expect("a valid secret key")
}
/// The agent whose proposal the decisions answer.
fn agent() -> SigningKey {
    SigningKey::from_slice(&[0x44; 32]).expect("a valid secret key")
}
fn pubkey_hex(key: &SigningKey) -> String {
    hex::encode(key.verifying_key().to_bytes())
}

/// The seven NIP-01 fields in the order the docs define for `event_sha256`.
#[derive(serde::Serialize)]
struct Event<'a> {
    id: &'a str,
    pubkey: &'a str,
    created_at: u64,
    kind: u64,
    tags: &'a [Vec<String>],
    content: &'a str,
    sig: &'a str,
}

/// Sign an event the way the forum does (nostr-bbs-core
/// `sign_event_deterministic`): id = SHA-256 of the NIP-01 array, signature =
/// BIP-340 over the id itself, zero auxiliary randomness.
fn sign(key: &SigningKey, kind: u64, tags: &[Vec<String>], content: &str) -> Value {
    sign_at(key, kind, tags, content, signed_at())
}

/// [`sign`] with the event's `created_at` chosen, for ordering tests.
fn sign_at(
    key: &SigningKey,
    kind: u64,
    tags: &[Vec<String>],
    content: &str,
    created_at: u64,
) -> Value {
    let pubkey = pubkey_hex(key);
    let canonical = serde_json::to_vec(&(0_u8, &pubkey, created_at, kind, tags, content))
        .expect("serialise the NIP-01 array");
    let id: [u8; 32] = Sha256::digest(&canonical).into();
    let signature = key.sign_raw(&id, &[0_u8; 32]).expect("schnorr sign");
    serde_json::to_value(Event {
        id: &hex::encode(id),
        pubkey: &pubkey,
        created_at,
        kind,
        tags,
        content,
        sig: &hex::encode(signature.to_bytes()),
    })
    .expect("event to JSON")
}

/// SHA-256 of `event` as compact JSON with the seven fields in NIP-01 order:
/// the documented `event_sha256`, computed here independently of the facade.
fn event_sha256(event: &Value) -> String {
    let tags: Vec<Vec<String>> =
        serde_json::from_value(event["tags"].clone()).expect("tags are string arrays");
    let text = |field: &str| event[field].as_str().expect("a string field");
    let canonical = serde_json::to_vec(&Event {
        id: text("id"),
        pubkey: text("pubkey"),
        created_at: event["created_at"].as_u64().expect("created_at"),
        kind: event["kind"].as_u64().expect("kind"),
        tags: &tags,
        content: text("content"),
        sig: text("sig"),
    })
    .expect("serialise the event");
    hex::encode(Sha256::digest(&canonical))
}

/// The signed content proposal of `case` that a decision here answers, with no
/// expiry.
fn case_request(case: &str) -> Value {
    let tag = |name: &str, value: &str| vec![name.to_owned(), value.to_owned()];
    sign_at(
        &agent(),
        31402,
        &[
            tag("d", case),
            tag("context_url", IRI),
            tag("level", "content"),
            tag("panel", "ontology-governance"),
        ],
        &json!({ "iri": IRI, "level": "content" }).to_string(),
        base() - 3_600,
    )
}

fn request_id(case: &str) -> String {
    case_request(case)["id"].as_str().expect("id").to_owned()
}

fn tags_for(d: &str) -> Vec<Vec<String>> {
    vec![
        vec!["d".to_owned(), d.to_owned()],
        vec!["e".to_owned(), request_id(d)],
    ]
}

/// A 31403 as the forum publishes it for an ontology decision.
fn decision_event(key: &SigningKey, action: &str) -> Value {
    let content = json!({
        "action": action, "iri": IRI, "case_id": CASE,
        "reasoning": "the diff matches its hypothesis",
    })
    .to_string();
    sign(key, 31403, &tags_for(CASE), &content)
}

/// [`decision_event`] signed at a chosen `created_at`.
fn decision_event_at(key: &SigningKey, action: &str, created_at: u64) -> Value {
    let content = json!({
        "action": action, "iri": IRI, "case_id": CASE,
        "reasoning": "the diff matches its hypothesis",
    })
    .to_string();
    sign_at(key, 31403, &tags_for(CASE), &content, created_at)
}

/// The old body plus the event and the request it answers. `signer` here is a lie on
/// purpose, to show the row does not take it from the body.
fn request(outcome: &str, event: &Value) -> Value {
    json!({
        "case_id": CASE,
        "digest": format!("sha256:{CASE}"),
        "outcome": outcome,
        "signer": "human:npub1whoeverthecallersays",
        "at": "2026-09-22T12:00:00Z",
        "decision_event": event,
        "request_event": case_request(CASE),
    })
}

/// The human's key as the roster, and the keys that sign the requests here as
/// the listed requesters.
fn roster() -> Security {
    let requesters = format!("{},{}", pubkey_hex(&agent()), pubkey_hex(&stranger()));
    Security {
        attest_signers: Some(SignerRoster::parse(&pubkey_hex(&human())).expect("roster")),
        attest_requesters: Some(SignerRoster::parse(&requesters).expect("requesters")),
        ..Security::default()
    }
}

struct Rig {
    env: TestEnv,
    ledger: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new(security: Option<Security>) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        Self::over(dir, security)
    }

    fn over(dir: tempfile::TempDir, security: Option<Security>) -> Self {
        let ledger = dir.path().join("ledger.jsonl");
        let builder = TestEnvBuilder::new().with_ledger_path(&ledger);
        let env = match security {
            Some(security) => builder.with_security(security).build(),
            None => builder.build(),
        };
        Self {
            env,
            ledger,
            _dir: dir,
        }
    }

    async fn attest(&self, body: Value) -> (StatusCode, Value) {
        call(self.env.router(), "POST", "/loom/attest", Some(body)).await
    }

    async fn verify(&self) -> Value {
        let (status, body) = call(self.env.router(), "GET", "/loom/attest/verify", None).await;
        assert_eq!(status, StatusCode::OK);
        body
    }

    /// The ledger's rows as written, with each `detail` parsed.
    fn rows(&self) -> Vec<(Value, Value)> {
        let Ok(text) = std::fs::read_to_string(&self.ledger) else {
            return Vec::new();
        };
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let row: Value = serde_json::from_str(line).expect("ledger row is JSON");
                let detail: Value =
                    serde_json::from_str(row["detail"].as_str().expect("detail is a string"))
                        .expect("detail is JSON");
                (row, detail)
            })
            .collect()
    }
}

// --- 1. unset = the route as it was ------------------------------------------

#[tokio::test]
async fn without_a_roster_the_request_is_ledgered_as_sent() {
    let rig = Rig::new(None);

    // The body Agentbox sends today.
    let (status, body) = rig
        .attest(json!({
            "case_id": "case-1",
            "digest": "sha256:deadbeef",
            "outcome": "promote",
            "signer": "human:npub1testsigner",
            "at": "2026-09-22T12:00:00Z",
        }))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["entry_id"], body["chain_head"]);

    // A caller that already sends the event is not judged by it: here it is
    // nonsense, signed by nobody, and about another case.
    let (status, _) = rig
        .attest(json!({
            "case_id": "case-2",
            "digest": "sha256:deadbeef",
            "outcome": "expired",
            "signer": "human:npub1testsigner",
            "at": "2026-09-22T12:00:00Z",
            "decision_event": {"id": "nonsense"},
        }))
        .await;
    assert_eq!(status, StatusCode::CREATED);

    // Each row is exactly the old shape: the body's own signer, nothing added.
    let rows = rig.rows();
    assert_eq!(rows.len(), 2);
    for (row, detail) in &rows {
        assert_eq!(
            row["detail"].as_str().expect("detail"),
            json!({
                "digest": "sha256:deadbeef",
                "signer": "human:npub1testsigner",
                "at": "2026-09-22T12:00:00Z",
            })
            .to_string(),
        );
        assert_eq!(detail.as_object().expect("object").len(), 3);
    }

    // And the verify body is exactly the two fields it always had.
    assert_eq!(rig.verify().await, json!({"ok": true, "length": 2}));
}

// --- 2. set = a verified decision, and only that -----------------------------

#[tokio::test]
async fn a_verified_decision_is_ledgered_under_the_key_that_signed_it() {
    let rig = Rig::new(Some(roster()));
    let event = decision_event(&human(), "promote");

    let (status, body) = rig.attest(request("promote", &event)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let entry_id = body["entry_id"].as_str().expect("entry_id").to_owned();
    assert_eq!(body["chain_head"], entry_id.as_str());

    let rows = rig.rows();
    assert_eq!(rows.len(), 1);
    let (row, detail) = &rows[0];
    assert_eq!(row["predicate"], "governance-decision:promote");
    assert_eq!(row["passed"], true);
    assert_eq!(row["subject"], CASE);
    assert_eq!(row["entry_sha256"], entry_id.as_str());

    // The signer is the verified key, not the string the caller sent.
    assert_eq!(
        detail["signer"],
        format!("human:{}", pubkey_hex(&human())).as_str()
    );
    assert_eq!(detail["digest"], format!("sha256:{CASE}").as_str());
    assert_eq!(detail["at"], "2026-09-22T12:00:00Z");
    assert_eq!(detail["event_id"], event["id"]);
    assert_eq!(detail["event_action"], "promote");
    assert_eq!(detail["event_created_at"], signed_at());
    let event_sha256 = event_sha256(&event);
    assert_eq!(detail["event_sha256"], event_sha256.as_str());

    // `verify` lists the signed rows, so they can be checked against a relay.
    let verify = rig.verify().await;
    assert_eq!(verify["ok"], true);
    assert_eq!(verify["length"], 1);
    assert_eq!(
        verify["signed"],
        json!([{
            "seq": 0,
            "entry_id": entry_id,
            "case_id": CASE,
            "event_id": event["id"],
            "event_sha256": event_sha256,
            "signer": format!("human:{}", pubkey_hex(&human())),
            "outcome": "promote",
            "action": "promote",
            "request": request_id(CASE),
            "subject": IRI,
            "proposal": {
                "event_id": request_id(CASE),
                "signed_by": pubkey_hex(&agent()),
                "signer_checked": true,
                "level": "content",
                "subject": IRI,
                "stale_after": null,
            },
            "adopts": true,
            "event_created_at": signed_at(),
            "in_force": true,
        }])
    );
}

#[tokio::test]
async fn each_signed_outcome_is_ledgered_as_what_it_means() {
    // (signed action, request outcome, admits content)
    for (action, outcome, admits) in [
        ("promote", "promote", true),
        ("demote", "demote", false),
        ("reject", "reject", false),
        // The forum's answer to an ontology amendment; Agentbox applies it as
        // a promotion. The row keeps the word that was signed.
        ("approve", "promote", true),
    ] {
        let rig = Rig::new(Some(roster()));
        let event = decision_event(&human(), action);
        let (status, body) = rig.attest(request(outcome, &event)).await;
        assert_eq!(status, StatusCode::CREATED, "{action}: {body}");
        let rows = rig.rows();
        let (row, detail) = &rows[0];
        assert_eq!(
            row["predicate"],
            format!("governance-decision:{outcome}").as_str()
        );
        assert_eq!(row["passed"], admits, "{action}");
        assert_eq!(detail["event_action"], action);
    }
}

#[tokio::test]
async fn the_older_outcome_key_is_not_a_decision_and_a_bare_digest_is_understood() {
    // The forum reads `action` only: `outcome` alone names no decision.
    let rig = Rig::new(Some(roster()));
    let event = sign(
        &human(),
        31403,
        &tags_for(CASE),
        &json!({"outcome": "demote", "iri": IRI, "case_id": CASE}).to_string(),
    );
    let (status, body) = rig.attest(request("demote", &event)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let mut body = request("demote", &decision_event(&human(), "demote"));
    body["digest"] = json!(CASE.to_uppercase());
    let (status, body) = rig.attest(body).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

// --- 3. each refusal, and none of them writes --------------------------------

/// Post `body` to a node with the roster on; expect `status`, an error body,
/// and an untouched ledger.
async fn refused(what: &str, body: Value, status: StatusCode) -> Value {
    let rig = Rig::new(Some(roster()));
    let (got, response) = rig.attest(body).await;
    assert_eq!(got, status, "{what}: {response}");
    assert!(response["error"].is_string(), "{what}: {response}");
    assert_eq!(rig.rows().len(), 0, "{what}: a refusal must not write");
    assert_eq!(rig.verify().await["length"], 0, "{what}");
    response
}

#[tokio::test]
async fn a_request_without_a_well_formed_event_is_422() {
    let event = decision_event(&human(), "promote");

    let mut absent = request("promote", &event);
    absent
        .as_object_mut()
        .expect("object")
        .remove("decision_event");
    refused("absent", absent, StatusCode::UNPROCESSABLE_ENTITY).await;

    let mut null = request("promote", &event);
    null["decision_event"] = Value::Null;
    refused("null", null, StatusCode::UNPROCESSABLE_ENTITY).await;

    let mut string = request("promote", &event);
    string["decision_event"] = json!(event.to_string());
    refused("a string", string, StatusCode::UNPROCESSABLE_ENTITY).await;

    for field in [
        "id",
        "pubkey",
        "created_at",
        "kind",
        "tags",
        "content",
        "sig",
    ] {
        let mut missing = request("promote", &event);
        missing["decision_event"]
            .as_object_mut()
            .expect("object")
            .remove(field);
        refused(field, missing, StatusCode::UNPROCESSABLE_ENTITY).await;
    }

    let mut short_sig = request("promote", &event);
    short_sig["decision_event"]["sig"] = json!("abcd");
    refused("short sig", short_sig, StatusCode::UNPROCESSABLE_ENTITY).await;
}

#[tokio::test]
async fn an_event_whose_id_or_signature_does_not_hold_is_401() {
    let event = decision_event(&human(), "promote");

    // Edited after signing: the id no longer matches the content.
    let mut edited = request("demote", &event);
    edited["decision_event"]["content"] =
        json!(json!({"action": "demote", "iri": IRI}).to_string());
    refused("edited content", edited, StatusCode::UNAUTHORIZED).await;

    let mut retagged = request("promote", &event);
    retagged["decision_event"]["tags"] = json!([["d", "another-case"]]);
    retagged["case_id"] = json!("another-case");
    retagged["digest"] = json!("another-case");
    refused("edited tags", retagged, StatusCode::UNAUTHORIZED).await;

    // A listed key's event carrying somebody else's signature.
    let theirs = decision_event(&stranger(), "promote");
    let mut borrowed = request("promote", &event);
    borrowed["decision_event"]["sig"] = theirs["sig"].clone();
    refused(
        "another key's signature",
        borrowed,
        StatusCode::UNAUTHORIZED,
    )
    .await;

    // A stranger's event relabelled with a listed key: the id covers the
    // pubkey, so the id check catches it.
    let mut relabelled = request("promote", &theirs);
    relabelled["decision_event"]["pubkey"] = json!(pubkey_hex(&human()));
    refused("relabelled pubkey", relabelled, StatusCode::UNAUTHORIZED).await;

    // The id is checked before the kind and the roster: an event that is
    // wrong in every way is still reported as not verifying.
    let mut hopeless = request("promote", &sign(&stranger(), 1, &tags_for(CASE), "hello"));
    hopeless["decision_event"]["content"] = json!("hello!");
    refused(
        "edited, wrong kind, unlisted",
        hopeless,
        StatusCode::UNAUTHORIZED,
    )
    .await;
}

#[tokio::test]
async fn a_genuine_event_that_does_not_authorise_the_request_is_403() {
    let promote = json!({"action": "promote", "iri": IRI}).to_string();

    // Properly signed by a listed key, but it is the request kind (31402).
    let wrong_kind = sign(&human(), 31402, &tags_for(CASE), &promote);
    let response = refused(
        "wrong kind",
        request("promote", &wrong_kind),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(
        response["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("31402"),
        "{response}"
    );

    // A perfectly good 31403 by a key nobody listed.
    let unlisted = decision_event(&stranger(), "promote");
    let response = refused(
        "not on the roster",
        request("promote", &unlisted),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(
        response["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("roster"),
        "{response}"
    );

    // A listed key's decision on ANOTHER case, presented for this one.
    let other_case = "0000000000000000000000000000000000000000000000000000000000000001";
    let elsewhere = sign(&human(), 31403, &tags_for(other_case), &promote);
    refused(
        "another case",
        request("promote", &elsewhere),
        StatusCode::FORBIDDEN,
    )
    .await;

    // The right case, but the request claims a different proposal digest.
    let event = decision_event(&human(), "promote");
    let mut other_digest = request("promote", &event);
    other_digest["digest"] = json!(format!("sha256:{other_case}"));
    refused("another digest", other_digest, StatusCode::FORBIDDEN).await;

    // The human promoted; the request says demote (and the reverse of every
    // pair that is not the signed one).
    for (action, outcome) in [
        ("promote", "demote"),
        ("promote", "reject"),
        ("promote", "expired"),
        ("demote", "promote"),
        ("reject", "promote"),
        ("approve", "demote"),
        // Decisions that are not ledger outcomes at all.
        ("amend", "promote"),
        ("delegate", "promote"),
        ("precedent", "promote"),
    ] {
        let event = decision_event(&human(), action);
        refused(
            &format!("signed {action}, claimed {outcome}"),
            request(outcome, &event),
            StatusCode::FORBIDDEN,
        )
        .await;
    }

    // No `d` tag, two `d` tags, content that names no action.
    let no_d = sign(
        &human(),
        31403,
        &[vec!["e".to_owned(), request_id(CASE)]],
        &promote,
    );
    refused("no d tag", request("promote", &no_d), StatusCode::FORBIDDEN).await;
    let mut two = tags_for(CASE);
    two.push(vec!["d".to_owned(), other_case.to_owned()]);
    let two_d = sign(&human(), 31403, &two, &promote);
    refused(
        "two d tags",
        request("promote", &two_d),
        StatusCode::FORBIDDEN,
    )
    .await;
    let wordless = sign(&human(), 31403, &tags_for(CASE), "approved, thanks");
    refused(
        "no action",
        request("promote", &wordless),
        StatusCode::FORBIDDEN,
    )
    .await;
}

#[tokio::test]
async fn a_configured_but_unloaded_roster_refuses_rather_than_ledgers_unverified() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ledger = dir.path().join("ledger.jsonl");
    let env = TestEnvBuilder::new()
        .with_ledger_path(&ledger)
        .with_unloaded_attest_signers(&pubkey_hex(&human()))
        .build();
    let event = decision_event(&human(), "promote");
    let (status, body) = call(
        env.router(),
        "POST",
        "/loom/attest",
        Some(request("promote", &event)),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "attest_signers_not_loaded");
    assert_eq!(
        body["detail"],
        "LOOM_ATTEST_SIGNERS is set but the roster was never loaded into this node; \
         refusing rather than ledgering an unverified decision"
    );
    assert!(!ledger.exists(), "nothing may be written");
}

// --- 4. the same event twice is one row --------------------------------------

#[tokio::test]
async fn a_repeated_event_is_answered_with_the_row_it_already_has() {
    let rig = Rig::new(Some(roster()));
    let event = decision_event(&human(), "promote");

    let (status, first) = rig.attest(request("promote", &event)).await;
    assert_eq!(status, StatusCode::CREATED);

    // A different decision in between, so "the same row" is not just "the head".
    let other_case = "0000000000000000000000000000000000000000000000000000000000000002";
    let other = sign(
        &human(),
        31403,
        &tags_for(other_case),
        &json!({"action": "demote", "iri": IRI}).to_string(),
    );
    let (status, second) = rig
        .attest(json!({
            "case_id": other_case, "digest": other_case, "outcome": "demote",
            "signer": "x", "at": "2026-09-22T12:05:00Z", "decision_event": other,
        }))
        .await;
    assert_eq!(status, StatusCode::CREATED);

    // The first event again (a retry, with a later `at`).
    let mut retry = request("promote", &event);
    retry["at"] = json!("2026-09-22T13:00:00Z");
    let (status, again) = rig.attest(retry).await;
    assert_eq!(status, StatusCode::OK, "a repeat is 200, not a second 201");
    assert_eq!(again["entry_id"], first["entry_id"], "the same row");
    assert_eq!(again["chain_head"], second["entry_id"], "the current head");

    let rows = rig.rows();
    assert_eq!(rows.len(), 2, "no third append");
    assert_eq!(
        rows[0].1["at"], "2026-09-22T12:00:00Z",
        "the row is untouched"
    );
    let verify = rig.verify().await;
    assert_eq!(verify["ok"], true);
    assert_eq!(verify["length"], 2);
}

// Simultaneous deliveries of one event are in `decision_proposal.rs`, which starts
// them together over a ledger that is slow to read.

// --- 5. a ledger from before -------------------------------------------------

/// One row and its head checkpoint exactly as the facade wrote them before
/// signed attestations existed (captured from `POST /loom/attest` at 355946d).
const OLD_ROW: &str = r#"{"seq":0,"ts":1796688471,"predicate":"governance-decision:promote","passed":true,"detail":"{\"digest\":\"sha256:4f1c2d3e5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f\",\"signer\":\"human:npub1testsigner\",\"at\":\"2026-09-22T12:00:00Z\"}","subject":"4f1c2d3e5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f","prev_sha256":"","entry_sha256":"a7fdf6767125c03da6bdd8db2d1fce286bd31cdac68bf16d92ce00cd9f1bfc0b"}"#;
const OLD_HEAD: &str = r#"{"seq":0,"entry_sha256":"a7fdf6767125c03da6bdd8db2d1fce286bd31cdac68bf16d92ce00cd9f1bfc0b"}"#;

fn old_ledger() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("ledger.jsonl"), format!("{OLD_ROW}\n")).expect("row");
    std::fs::write(dir.path().join("ledger.jsonl.head"), OLD_HEAD).expect("head");
    dir
}

#[tokio::test]
async fn a_ledger_written_before_still_verifies_with_the_roster_off_and_on() {
    let rig = Rig::over(old_ledger(), None);
    assert_eq!(rig.verify().await, json!({"ok": true, "length": 1}));

    let rig = Rig::over(old_ledger(), Some(roster()));
    assert_eq!(
        rig.verify().await,
        json!({"ok": true, "length": 1, "requester_rule": "listed"}),
        "an old row is not a signed row, and is not reported as one"
    );
}

#[tokio::test]
async fn a_signed_row_chains_onto_an_old_one() {
    let rig = Rig::over(old_ledger(), Some(roster()));

    // The old row is about the same case; it carries no event id, so the
    // signed decision is a new row and not a repeat of it.
    let event = decision_event(&human(), "promote");
    let (status, body) = rig.attest(request("promote", &event)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let rows = rig.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        serde_json::to_string(&rows[0].0).expect("row"),
        OLD_ROW,
        "the old row is byte-for-byte what it was"
    );
    assert_eq!(
        rows[1].0["prev_sha256"],
        "a7fdf6767125c03da6bdd8db2d1fce286bd31cdac68bf16d92ce00cd9f1bfc0b"
    );
    let verify = rig.verify().await;
    assert_eq!(verify["ok"], true);
    assert_eq!(verify["length"], 2);
    assert_eq!(verify["signed"].as_array().map(Vec::len), Some(1));
    assert_eq!(verify["signed"][0]["seq"], 1);
}

// --- both features together --------------------------------------------------

#[tokio::test]
async fn with_tokens_and_a_roster_the_caller_is_checked_before_the_event() {
    const ATTEST_TOKEN: &str = "agentbox-attest-token-for-tests";
    const READ_TOKEN: &str = "dashboard-read-token-for-tests";
    let hash = |token: &str| hex::encode(Sha256::digest(token.as_bytes()));
    let security = Security {
        callers: Some(
            CallerTokens::parse(&format!(
                "agentbox attest {}\ndashboard read {}\n",
                hash(ATTEST_TOKEN),
                hash(READ_TOKEN)
            ))
            .expect("token file"),
        ),
        ..roster()
    };
    let rig = Rig::new(Some(security));
    let event = decision_event(&human(), "promote");
    let post = |credential: Option<String>, body: Value| {
        let router = rig.env.router();
        async move {
            let headers: Vec<(&str, &str)> = credential
                .as_deref()
                .map(|c| vec![("authorization", c)])
                .unwrap_or_default();
            let (status, _, _) = send(router, "POST", "/loom/attest", &headers, Some(body)).await;
            status
        }
    };

    // A valid signed decision does not stand in for a token.
    assert_eq!(
        post(None, request("promote", &event)).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(
            Some(format!("Bearer {READ_TOKEN}")),
            request("promote", &event)
        )
        .await,
        StatusCode::FORBIDDEN
    );
    // And a token does not stand in for a signed decision.
    let unlisted = decision_event(&stranger(), "promote");
    assert_eq!(
        post(
            Some(format!("Bearer {ATTEST_TOKEN}")),
            request("promote", &unlisted)
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(rig.rows().len(), 0);

    assert_eq!(
        post(
            Some(format!("Bearer {ATTEST_TOKEN}")),
            request("promote", &event)
        )
        .await,
        StatusCode::CREATED
    );
    assert_eq!(rig.rows().len(), 1);
}

// --- 6. expiry with the roster on ---------------------------------------------

/// An `expired` request with no decision event and no request event.
fn expiry() -> Value {
    let mut body = request("expired", &Value::Null);
    let fields = body.as_object_mut().expect("object");
    fields.remove("decision_event");
    fields.remove("request_event");
    body
}

/// The case's kind-31402 request as the forum publishes it: `d` is the
/// proposal digest, and the content is the `PatchProposal` with its
/// `stale_after` (contract C4).
fn proposal_event(case: &str, stale_after: &Value) -> Value {
    proposal_event_by(&stranger(), case, stale_after)
}

/// The same request, signed by `key`.
fn proposal_event_by(key: &SigningKey, case: &str, stale_after: &Value) -> Value {
    let content = json!({ "iri": IRI, "stale_after": stale_after }).to_string();
    sign(
        key,
        31402,
        &[
            vec!["d".to_owned(), case.to_owned()],
            vec!["level".to_owned(), "content".to_owned()],
            vec!["panel".to_owned(), "ontology-governance".to_owned()],
        ],
        &content,
    )
}

/// A deadline long past, and one far ahead, by any clock this runs under.
const PAST: &str = "2020-01-01T00:00:00Z";
const FUTURE: &str = "2999-01-01T00:00:00Z";

/// An expiry carrying the case's request event.
fn expiry_with(request_event: &Value) -> Value {
    let mut body = expiry();
    body["request_event"] = request_event.clone();
    body
}

const GATEWAY_TOKEN: &str = "expiry-timer-attest-token-for-tests";
const OTHER_TOKEN: &str = "some-other-attest-caller-token-for-tests";

/// Caller tokens on (`gateway` and `other-tool`, both `attest` scope), the
/// roster on, and `LOOM_ATTEST_EXPIRY_CALLERS` as given.
fn expiry_security(expiry_callers: Option<&str>) -> Security {
    let hash = |token: &str| hex::encode(Sha256::digest(token.as_bytes()));
    Security {
        callers: Some(
            CallerTokens::parse(&format!(
                "gateway attest {}\nother-tool attest {}\n",
                hash(GATEWAY_TOKEN),
                hash(OTHER_TOKEN)
            ))
            .expect("token file"),
        ),
        expiry_callers: expiry_callers.map(|list| ExpiryCallers::parse(list).expect("names")),
        ..roster()
    }
}

impl Rig {
    async fn verify_as(&self, token: &str) -> Value {
        let credential = format!("Bearer {token}");
        let (status, _, body) = send(
            self.env.router(),
            "GET",
            "/loom/attest/verify",
            &[("authorization", credential.as_str())],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        body
    }

    async fn attest_as(&self, token: &str, body: Value) -> (StatusCode, Value) {
        let credential = format!("Bearer {token}");
        let (status, _, body) = send(
            self.env.router(),
            "POST",
            "/loom/attest",
            &[("authorization", credential.as_str())],
            Some(body),
        )
        .await;
        (status, body)
    }
}

/// The files the ledger lives among: an expiry must write nothing but the
/// ledger's own row.
fn files_beside(rig: &Rig) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(rig.ledger.parent().expect("dir"))
        .expect("read the ledger directory")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn by_default_an_unsigned_expiry_is_refused_as_before() {
    // No LOOM_ATTEST_EXPIRY_CALLERS: refused as before, with
    // or without caller tokens, with or without a request event.
    let open = Rig::new(Some(roster()));
    let past = proposal_event(CASE, &json!(PAST));
    for body in [expiry(), expiry_with(&past)] {
        let (status, reply) = open.attest(body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    }
    let tokens = Rig::new(Some(expiry_security(None)));
    let (status, reply) = tokens.attest_as(GATEWAY_TOKEN, expiry_with(&past)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    assert_eq!(open.rows().len() + tokens.rows().len(), 0);
}

#[tokio::test]
async fn an_unsigned_expiry_is_refused_while_caller_tokens_are_off() {
    let rig = Rig::new(Some(Security {
        expiry_callers: Some(ExpiryCallers::parse("gateway").expect("names")),
        ..roster()
    }));
    let (status, reply) = rig
        .attest(expiry_with(&proposal_event(CASE, &json!(PAST))))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["error"], "expiry_needs_caller_authentication");
    assert_eq!(rig.rows().len(), 0);
}

#[tokio::test]
async fn an_unsigned_expiry_from_a_caller_not_named_is_refused() {
    let rig = Rig::new(Some(expiry_security(Some("gateway"))));
    let (status, reply) = rig
        .attest_as(
            OTHER_TOKEN,
            expiry_with(&proposal_event(CASE, &json!(PAST))),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["error"], "expiry_caller_not_allowed");
    assert_eq!(rig.rows().len(), 0);
}

#[tokio::test]
async fn an_unsigned_expiry_needs_the_cases_signed_request() {
    let rig = Rig::new(Some(expiry_security(Some("gateway"))));
    // No request event: the Loom cannot know the case exists or its deadline.
    let (status, reply) = rig.attest_as(GATEWAY_TOKEN, expiry()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");

    // A request for another case.
    let other = "0000000000000000000000000000000000000000000000000000000000000001";
    let (status, reply) = rig
        .attest_as(
            GATEWAY_TOKEN,
            expiry_with(&proposal_event(other, &json!(PAST))),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");

    // A forged deadline: the content no longer matches the signed id.
    let mut forged = proposal_event(CASE, &json!(FUTURE));
    forged["content"] = json!(json!({ "iri": IRI, "stale_after": PAST }).to_string());
    let (status, reply) = rig.attest_as(GATEWAY_TOKEN, expiry_with(&forged)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{reply}");

    // A decision event is not a request event.
    let decision = decision_event(&human(), "reject");
    let (status, reply) = rig.attest_as(GATEWAY_TOKEN, expiry_with(&decision)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");

    // A request whose deadline cannot be read is not expired.
    for unreadable in [json!(null), json!("next tuesday"), json!("2020-01-01")] {
        let (status, reply) = rig
            .attest_as(
                GATEWAY_TOKEN,
                expiry_with(&proposal_event(CASE, &unreadable)),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{unreadable}: {reply}"
        );
    }
    assert_eq!(rig.rows().len(), 0, "no refusal writes");
}

#[tokio::test]
async fn an_unsigned_expiry_before_the_deadline_is_refused() {
    let rig = Rig::new(Some(expiry_security(Some("gateway"))));
    for deadline in [json!(FUTURE), json!(32_503_680_000_i64)] {
        let (status, reply) = rig
            .attest_as(GATEWAY_TOKEN, expiry_with(&proposal_event(CASE, &deadline)))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{deadline}: {reply}");
        assert_eq!(reply["error"], "expiry_not_due");
    }
    assert_eq!(rig.rows().len(), 0);
}

#[tokio::test]
async fn a_named_caller_records_an_expiry_after_the_deadline_and_it_admits_nothing() {
    let rig = Rig::new(Some(expiry_security(Some("other-tool, gateway"))));
    let past = proposal_event(CASE, &json!(PAST));
    let (status, body) = rig.attest_as(GATEWAY_TOKEN, expiry_with(&past)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["entry_id"], body["chain_head"]);

    let rows = rig.rows();
    assert_eq!(rows.len(), 1);
    let (row, detail) = &rows[0];
    assert_eq!(row["predicate"], "governance-decision:expired");
    assert_eq!(row["passed"], false, "an expiry admits nothing");
    assert_eq!(row["subject"], CASE);
    // Unsigned, and says so; it names who recorded it and what it relied on.
    assert_eq!(detail["signed"], false);
    assert!(detail.get("event_id").is_none(), "{detail}");
    assert!(detail.get("signer").is_none(), "{detail}");
    assert_eq!(detail["expired_by"], "gateway");
    assert_eq!(detail["request_event_id"], past["id"]);
    assert_eq!(detail["stale_after"], PAST);

    let verify = rig.verify_as(GATEWAY_TOKEN).await;
    assert_eq!(verify["ok"], true);
    assert!(verify.get("signed").is_none(), "{verify}");

    // The same expiry twice is one row, and nothing is written beside it.
    let before = files_beside(&rig);
    let (status, _) = rig.attest_as(GATEWAY_TOKEN, expiry_with(&past)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rig.rows().len(), 1);
    assert_eq!(files_beside(&rig), before);
}

#[tokio::test]
async fn an_expiry_for_a_case_with_a_signed_decision_is_refused() {
    for action in ["promote", "approve", "reject", "demote"] {
        let rig = Rig::new(Some(expiry_security(Some("gateway"))));
        let outcome = if action == "approve" {
            "promote"
        } else {
            action
        };
        let proposed = fitting(action, &case_request(CASE));
        let mut tags = tags_for(CASE);
        proposed["id"]
            .as_str()
            .expect("id")
            .clone_into(&mut tags[1][1]);
        let content = json!({ "action": action, "iri": IRI }).to_string();
        let event = sign_at(&human(), 31403, &tags, &content, base());
        let mut body = request(outcome, &event);
        body["request_event"] = proposed;
        let (status, body) = rig.attest_as(GATEWAY_TOKEN, body).await;
        assert_eq!(status, StatusCode::CREATED, "{action}: {body}");

        let (status, body) = rig
            .attest_as(
                GATEWAY_TOKEN,
                expiry_with(&proposal_event(CASE, &json!(PAST))),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "after {action}: {body}");
        assert_eq!(body["error"], "expiry_refused_signed_case");
        assert_eq!(
            rig.rows().len(),
            1,
            "after {action}: a refusal must not write"
        );
    }
}

#[tokio::test]
async fn an_expiry_does_not_satisfy_anything_that_needs_a_decision() {
    let rig = Rig::new(Some(expiry_security(Some("gateway"))));
    let (status, _) = rig
        .attest_as(
            GATEWAY_TOKEN,
            expiry_with(&proposal_event(CASE, &json!(PAST))),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);

    // A decision still needs its signed event: the expiry row is not one.
    let event = decision_event(&human(), "promote");
    let mut unsigned_promote = request("promote", &event);
    unsigned_promote
        .as_object_mut()
        .expect("object")
        .remove("decision_event");
    let (status, body) = rig.attest_as(GATEWAY_TOKEN, unsigned_promote).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // An expiry cannot borrow a signed event either: no signed action stands
    // for an expiry.
    let other = Rig::new(Some(expiry_security(Some("gateway"))));
    let borrowed = request("expired", &event);
    let (status, body) = other.attest_as(GATEWAY_TOKEN, borrowed).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(other.rows().len(), 0);

    let verify = rig.verify_as(GATEWAY_TOKEN).await;
    assert_eq!(verify["length"], 1);
    assert!(verify.get("signed").is_none(), "{verify}");
}

#[tokio::test]
async fn without_a_roster_expiry_is_ledgered_as_before_and_decisions_may_follow_it() {
    // Signers off is unchanged: the route ledgers what it is sent.
    let rig = Rig::new(None);
    let body = json!({
        "case_id": CASE, "digest": "sha256:x", "outcome": "expired",
        "signer": "human:npub1testsigner", "at": "2026-09-22T12:00:00Z",
    });
    let (status, _) = rig.attest(body).await;
    assert_eq!(status, StatusCode::CREATED);
    let body = json!({
        "case_id": CASE, "digest": "sha256:x", "outcome": "promote",
        "signer": "human:npub1testsigner", "at": "2026-09-22T12:00:00Z",
    });
    let (status, _) = rig.attest(body).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(rig.rows().len(), 2);
}

/// `request`, a content proposal, as a demotion when `action` is `demote`: the
/// relay refuses a verb opposite to the proposal.
fn fitting(action: &str, request: &Value) -> Value {
    if action != "demote" {
        return request.clone();
    }
    let mut tags: Vec<Vec<String>> = serde_json::from_value(request["tags"].clone()).expect("tags");
    for tag in &mut tags {
        if tag[0] == "level" {
            "demotion".clone_into(&mut tag[1]);
        }
    }
    sign_at(
        &agent(),
        31402,
        &tags,
        request["content"].as_str().expect("content"),
        request["created_at"].as_u64().expect("created_at"),
    )
}

// --- 7. a signed decision is never pre-empted by an unsigned expiry ----------

/// The case's proposal, its deadline passed, and a first-order decision on it.
fn expired_and_decided(action: &str, signed_after: i64) -> (Value, Value) {
    let deadline = base() + 1_000;
    let past = fitting(action, &proposal_event(CASE, &json!(deadline)));
    let mut tags = tags_for(CASE);
    past["id"].as_str().expect("id").clone_into(&mut tags[1][1]);
    let decision = sign_at(
        &human(),
        31403,
        &tags,
        &json!({ "action": action, "iri": IRI }).to_string(),
        deadline
            .checked_add_signed(signed_after)
            .expect("a time after 1970"),
    );
    (past, decision)
}

const DECISIONS: [(&str, &str); 4] = [
    ("promote", "promote"),
    ("approve", "promote"),
    ("reject", "reject"),
    ("demote", "demote"),
];

#[tokio::test]
async fn a_decision_signed_before_the_deadline_replaces_an_expiry_recorded_first() {
    for (action, outcome) in DECISIONS {
        let rig = Rig::new(Some(expiry_security(Some("gateway"))));
        // Signed in the expiry second, which is in time, and delivered late.
        let (past, event) = expired_and_decided(action, 0);
        let (status, _) = rig.attest_as(GATEWAY_TOKEN, expiry_with(&past)).await;
        assert_eq!(status, StatusCode::CREATED);

        // Delivered by any attest caller, the human's decision is ledgered.
        let mut body = request(outcome, &event);
        body["request_event"] = past.clone();
        let (status, reply) = rig.attest_as(OTHER_TOKEN, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{action}: {reply}");
        let rows = rig.rows();
        assert_eq!(rows.len(), 2, "{action}");
        assert_eq!(
            rows[1].0["predicate"],
            format!("governance-decision:{outcome}")
        );
        assert_eq!(rows[1].1["event_id"], event["id"]);
        assert_eq!(rows[1].1["replaces_expiry"], rows[0].0["entry_sha256"]);
        let verify = rig.verify_as(GATEWAY_TOKEN).await;
        assert_eq!(verify["ok"], true);
        assert_eq!(row_of(&verify, &event)["in_force"], true, "{verify}");

        // The case is decided now: a second expiry is refused, and the same
        // decision again is the row it already has.
        let (status, reply) = rig.attest_as(GATEWAY_TOKEN, expiry_with(&past)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{reply}");
        let (status, _) = rig.attest_as(OTHER_TOKEN, body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rig.rows().len(), 2);
    }
}

#[tokio::test]
async fn a_decision_signed_after_the_deadline_is_recorded_and_never_in_force() {
    // The relay: `blocked: proposal_expired`, whatever the decision says.
    for (action, outcome) in DECISIONS {
        for expiry_first in [true, false] {
            let rig = Rig::new(Some(expiry_security(Some("gateway"))));
            let (past, event) = expired_and_decided(action, 1);
            let mut body = request(outcome, &event);
            body["request_event"] = past.clone();
            let mut deliveries = vec![expiry_with(&past), body];
            if !expiry_first {
                // A late decision does not close the case to its expiry.
                deliveries.reverse();
            }
            for delivery in deliveries {
                let (status, reply) = rig.attest_as(GATEWAY_TOKEN, delivery).await;
                assert_eq!(status, StatusCode::CREATED, "{action}: {reply}");
            }
            let (row, detail) = &rig.rows()[usize::from(expiry_first)];
            assert_eq!(detail["event_id"], event["id"]);
            assert_eq!(row["passed"], false, "{action}: nothing was admitted");
            assert!(detail.get("replaces_expiry").is_none(), "{detail}");
            let verify = rig.verify_as(GATEWAY_TOKEN).await;
            let row = row_of(&verify, &event);
            assert_eq!(row["in_force"], false, "{action}: {row}");
            assert_eq!(row["relay_would_refuse"], "proposal_expired");
            let case = case_of(&verify, CASE);
            assert!(case["outcome"].is_null(), "{action}: {case}");
            assert_eq!(case["authority"], "relay");
        }
    }
}

// --- 8. LOOM_ATTEST_REQUESTERS: who may have signed the case request ---------

/// Caller tokens, the roster, `gateway` as expiry caller, and `requesters` as
/// the keys that may have signed the case request.
fn requester_security(requesters: &[&SigningKey]) -> Security {
    let list = requesters
        .iter()
        .map(|key| pubkey_hex(key))
        .collect::<Vec<_>>()
        .join(",");
    Security {
        attest_requesters: Some(SignerRoster::parse(&list).expect("requesters")),
        ..expiry_security(Some("gateway"))
    }
}

fn proposer() -> SigningKey {
    SigningKey::from_slice(&[0x33; 32]).expect("a valid secret key")
}

#[tokio::test]
async fn an_expiry_whose_request_was_signed_outside_the_requester_set_is_refused() {
    let rig = Rig::new(Some(requester_security(&[&proposer()])));
    let before = files_beside(&rig);
    // `stranger` signed the request; only `proposer` is configured.
    let (status, reply) = rig
        .attest_as(
            GATEWAY_TOKEN,
            expiry_with(&proposal_event(CASE, &json!(PAST))),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["error"], "expiry_requester_not_allowed");
    assert_eq!(rig.rows().len(), 0, "a refusal writes nothing");
    assert_eq!(files_beside(&rig), before);
}

#[tokio::test]
async fn an_expiry_whose_request_was_signed_inside_the_requester_set_is_accepted() {
    let rig = Rig::new(Some(requester_security(&[&proposer(), &human()])));
    let request = proposal_event_by(&proposer(), CASE, &json!(PAST));
    let (status, reply) = rig.attest_as(GATEWAY_TOKEN, expiry_with(&request)).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    let rows = rig.rows();
    assert_eq!(rows.len(), 1);
    let detail = &rows[0].1;
    assert_eq!(detail["request_event_id"], request["id"]);
    // The row says whose key signed what was presented, and that it was checked.
    assert_eq!(detail["request_signed_by"], pubkey_hex(&proposer()));
    assert_eq!(detail["request_signer_checked"], true);
}

#[tokio::test]
async fn without_a_requester_set_a_stranger_signed_request_is_still_accepted() {
    // Control: unset, behaviour is as before, and the row says the signer of
    // the request was not checked.
    let rig = Rig::new(Some(Security {
        attest_requesters: None,
        ..expiry_security(Some("gateway"))
    }));
    let request = proposal_event(CASE, &json!(PAST));
    let (status, reply) = rig.attest_as(GATEWAY_TOKEN, expiry_with(&request)).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    let detail = &rig.rows()[0].1;
    assert_eq!(detail["request_signed_by"], pubkey_hex(&stranger()));
    assert_eq!(detail["request_signer_checked"], false);
}

#[tokio::test]
async fn a_configured_but_unloaded_requester_set_refuses_an_expiry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ledger = dir.path().join("ledger.jsonl");
    let env = TestEnvBuilder::new()
        .with_ledger_path(&ledger)
        .with_unloaded_attest_requesters(&pubkey_hex(&proposer()))
        .with_security(Security {
            attest_requesters: None,
            ..expiry_security(Some("gateway"))
        })
        .build();
    let credential = format!("Bearer {GATEWAY_TOKEN}");
    let (status, _, reply) = send(
        env.router(),
        "POST",
        "/loom/attest",
        &[("authorization", credential.as_str())],
        Some(expiry_with(&proposal_event_by(
            &proposer(),
            CASE,
            &json!(PAST),
        ))),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{reply}");
    assert_eq!(reply["error"], "attest_requesters_not_loaded");
    assert!(!ledger.exists(), "nothing was written");
}

// --- 9. two contradictory signed decisions for one case ----------------------

#[tokio::test]
async fn two_contradictory_signed_decisions_for_one_case_are_both_ledgered_and_readers_see_both() {
    // Pins today's behaviour. A 31403 is a parameterised-replaceable event under
    // `d`, so the forum lets the same human change their mind, and the Loom does
    // not pick a winner: both rows are signed rows for the case, in chain order.
    let rig = Rig::new(Some(roster()));
    let promote = decision_event(&human(), "promote");
    let reject = decision_event(&human(), "reject");
    let (status, _) = rig.attest(request("promote", &promote)).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, body) = rig.attest(request("reject", &reject)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let rows = rig.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0["predicate"], "governance-decision:promote");
    assert_eq!(rows[0].0["passed"], true);
    assert_eq!(rows[1].0["predicate"], "governance-decision:reject");
    assert_eq!(rows[1].0["passed"], false);

    let verify = rig.verify().await;
    assert_eq!(verify["ok"], true);
    let signed = verify["signed"].as_array().expect("signed rows");
    assert_eq!(signed.len(), 2, "{verify}");
    assert_eq!(signed[0]["case_id"], CASE);
    assert_eq!(signed[1]["case_id"], CASE);
    assert_eq!(signed[0]["event_id"], promote["id"]);
    assert_eq!(signed[1]["event_id"], reject["id"]);
}

// ---- which decision stands -----------------------------------------------
//
// The Loom reports the decision in force by the forum relay's rules, read in
// nostr-rust-forum's relay on 21 December 2026: a first-order
// 31403 on a decided case is refused (`case_already_decided`); the outcome
// changes only through a 31403 whose `e` tag is marked `supersedes`, at most
// once per decision, by the same signer or a strictly higher role; and an
// event more than seven days from the relay's clock is refused. The Loom sees
// its own arrival order, not the relay's, and has no roles.

/// Deliver `events` (outcome, event) in the order given and return `verify`.
/// Every delivery is recorded (201): the ledger is a record.
async fn deliver(rig: &Rig, events: &[(&str, &Value)]) -> Value {
    for (outcome, event) in events {
        let (status, body) = rig.attest(request(outcome, event)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    rig.verify().await
}

fn second_human() -> SigningKey {
    SigningKey::from_slice(&[0x33; 32]).expect("a valid secret key")
}

fn two_signers() -> Security {
    let both = format!("{},{}", pubkey_hex(&human()), pubkey_hex(&second_human()));
    Security {
        attest_signers: Some(SignerRoster::parse(&both).expect("roster")),
        ..Security::default()
    }
}

/// A 31403 for `case` that carries the relay's supersession marker:
/// `["e", <target>, "", "supersedes"]`.
fn supersession(
    key: &SigningKey,
    case: &str,
    action: &str,
    target: &str,
    created_at: u64,
) -> Value {
    let tags = vec![
        vec!["d".to_owned(), case.to_owned()],
        vec!["e".to_owned(), request_id(case)],
        vec![
            "e".to_owned(),
            target.to_owned(),
            String::new(),
            "supersedes".to_owned(),
        ],
    ];
    let content =
        json!({ "action": action, "iri": IRI, "reasoning": "a changed decision" }).to_string();
    sign_at(key, 31403, &tags, &content, created_at)
}

/// A first-order 31403 for `case`.
fn first_order(key: &SigningKey, case: &str, action: &str, created_at: u64) -> Value {
    let content =
        json!({ "action": action, "iri": IRI, "reasoning": "the first decision" }).to_string();
    sign_at(key, 31403, &tags_for(case), &content, created_at)
}

fn request_for(case: &str, outcome: &str, event: &Value) -> Value {
    json!({
        "case_id": case,
        "digest": case,
        "outcome": outcome,
        "signer": "human:whoever",
        "at": "2026-12-21T09:00:00Z",
        "decision_event": event,
        "request_event": case_request(case),
    })
}

async fn deliver_for(rig: &Rig, events: &[(&str, &str, &Value)]) -> Value {
    for (case, outcome, event) in events {
        let (status, body) = rig.attest(request_for(case, outcome, event)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    rig.verify().await
}

fn case_of<'a>(verify: &'a Value, case: &str) -> &'a Value {
    verify["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|c| c["case_id"] == case)
        .unwrap_or_else(|| panic!("no case {case}: {verify}"))
}

fn row_of<'a>(verify: &'a Value, event: &Value) -> &'a Value {
    verify["signed"]
        .as_array()
        .expect("signed")
        .iter()
        .find(|r| r["event_id"] == event["id"])
        .unwrap_or_else(|| panic!("no row for {}: {verify}", event["id"]))
}

const CASE_A: &str = "case-chain-a";
const CASE_B: &str = "case-chain-b";

// Row 1: the same signer sends a second first-order decision, no supersedes.
#[tokio::test]
async fn a_second_first_order_decision_by_the_same_signer_is_recorded_but_never_in_force() {
    let rig = Rig::new(Some(roster()));
    let promote = decision_event_at(&human(), "promote", base());
    let reject = decision_event_at(&human(), "reject", base() + 100);
    let verify = deliver(&rig, &[("promote", &promote), ("reject", &reject)]).await;

    assert_eq!(rig.rows().len(), 2, "the ledger records both");
    let case = case_of(&verify, CASE);
    assert_eq!(case["outcome"], "promote", "{verify}");
    assert_eq!(case["conflicting"], false);
    assert_eq!(case["authority"], "relay", "{verify}");
    let reason = case["reason"].as_str().expect("a reason");
    assert!(
        reason.contains("later first-order decision")
            && reason.contains("unless an appeal reopened the case")
            && reason.contains("cannot see appeals"),
        "{reason}"
    );
    let kept = row_of(&verify, &promote);
    assert_eq!(kept["in_force"], true);
    assert!(kept.get("relay_would_refuse").is_none(), "{kept}");
    let refused = row_of(&verify, &reject);
    assert_eq!(refused["in_force"], false);
    assert_eq!(refused["relay_would_refuse"], "case_already_decided");
    assert_eq!(case["refused"][0]["event_id"], reject["id"]);
}

// Arrival order, not created_at, says which first-order decision came first.
#[tokio::test]
async fn the_loom_reads_its_own_arrival_order_for_two_first_order_decisions() {
    let rig = Rig::new(Some(roster()));
    let older = decision_event_at(&human(), "reject", base());
    let newer = decision_event_at(&human(), "promote", base() + 100);
    let verify = deliver(&rig, &[("promote", &newer), ("reject", &older)]).await;
    assert_eq!(case_of(&verify, CASE)["outcome"], "promote", "{verify}");
    assert_eq!(
        row_of(&verify, &older)["relay_would_refuse"],
        "case_already_decided"
    );
}

// Two different signers each send a first-order decision: the relay takes one.
#[tokio::test]
async fn a_second_signers_first_order_decision_on_a_decided_case_is_not_in_force() {
    let rig = Rig::new(Some(two_signers()));
    let first = decision_event_at(&human(), "promote", base());
    let second = decision_event_at(&second_human(), "reject", base() + 100);
    let verify = deliver(&rig, &[("promote", &first), ("reject", &second)]).await;
    let case = case_of(&verify, CASE);
    assert_eq!(case["outcome"], "promote", "{verify}");
    assert_eq!(case["conflicting"], false);
    assert_eq!(
        row_of(&verify, &second)["relay_would_refuse"],
        "case_already_decided"
    );
}

// Row 2: B supersedes A.
#[tokio::test]
async fn a_supersession_by_a_different_signer_is_the_head_with_the_relay_as_authority() {
    let rig = Rig::new(Some(two_signers()));
    let promote = decision_event_at(&human(), "promote", base());
    let reject = supersession(
        &second_human(),
        CASE,
        "reject",
        promote["id"].as_str().expect("id"),
        base() + 100,
    );
    let verify = deliver(&rig, &[("promote", &promote), ("reject", &reject)]).await;
    let case = case_of(&verify, CASE);
    assert_eq!(case["outcome"], "reject", "{verify}");
    assert_eq!(case["conflicting"], false, "{verify}");
    assert_eq!(case["authority"], "relay");
    let reason = case["reason"].as_str().expect("a reason");
    assert!(
        reason.contains("different signer") && reason.contains("cannot check roles"),
        "{reason}"
    );
    assert_eq!(case["standing"].as_array().expect("standing").len(), 1);
    assert_eq!(case["standing"][0]["event_id"], reject["id"]);
    let chain = case["chain"].as_array().expect("chain");
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[0]["event_id"], promote["id"]);
    assert_eq!(chain[1]["event_id"], reject["id"]);
    assert_eq!(row_of(&verify, &promote)["in_force"], false);
    assert_eq!(row_of(&verify, &reject)["in_force"], true);
    assert_eq!(row_of(&verify, &reject)["supersedes"], promote["id"]);
    assert!(row_of(&verify, &reject).get("relay_would_refuse").is_none());
}

// Row 3: far-future created_at.
#[tokio::test]
async fn an_event_dated_far_in_the_future_is_refused_and_nothing_is_recorded() {
    let rig = Rig::new(Some(roster()));
    let future = decision_event_at(&human(), "promote", 4_000_000_000);
    let (status, body) = rig.attest(request("promote", &future)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "decision_event_created_at_out_of_window");
    assert_eq!(rig.rows().len(), 0, "nothing is ledgered");
    assert_eq!(rig.verify().await["length"], 0);

    // A real-time reject afterwards is the first decision, and stands.
    let reject = decision_event_at(&human(), "reject", base());
    let verify = deliver(&rig, &[("reject", &reject)]).await;
    assert_eq!(case_of(&verify, CASE)["outcome"], "reject", "{verify}");
    // A rejection adopts nothing the Loom could check: the relay's to say.
    assert_eq!(case_of(&verify, CASE)["authority"], "relay");
}

#[tokio::test]
async fn only_a_date_more_than_seven_days_ahead_is_refused() {
    // The relay checks |created_at - receipt time| <= 7 days at ITS receipt
    // time, which is no later than now. So only created_at > now + 7 days is
    // something it can never have accepted.
    let now = base() + 3_600;
    let day = 86_400;
    for (at, accepted) in [
        (now + 6 * day, true),
        (now + 8 * day, false),
        (now - 6 * day, true),
        (now - 8 * day, true),
    ] {
        let rig = Rig::new(Some(roster()));
        let event = decision_event_at(&human(), "promote", at);
        let (status, body) = rig.attest(request("promote", &event)).await;
        let want = if accepted {
            StatusCode::CREATED
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        };
        assert_eq!(status, want, "created_at {at}: {body}");
        assert_eq!(rig.rows().len(), usize::from(accepted));
    }
}

#[tokio::test]
async fn an_event_dated_thirty_days_ago_is_recorded_and_stays_in_force() {
    // A backfill, a rebuilt ledger or a replay delivers late what the relay
    // accepted on time.
    let rig = Rig::new(Some(roster()));
    let old = decision_event_at(&human(), "promote", base() - 30 * 86_400);
    let later = supersession(
        &human(),
        CASE,
        "reject",
        old["id"].as_str().expect("id"),
        base() - 29 * 86_400,
    );
    let verify = deliver(&rig, &[("promote", &old)]).await;
    assert_eq!(case_of(&verify, CASE)["outcome"], "promote", "{verify}");
    assert_eq!(row_of(&verify, &old)["in_force"], true);
    assert_eq!(case_of(&verify, CASE)["authority"], "ledger");
    // And the chain rule still moves it on.
    let verify = deliver(&rig, &[("reject", &later)]).await;
    assert_eq!(case_of(&verify, CASE)["outcome"], "reject", "{verify}");
}

#[tokio::test]
async fn a_repeat_of_an_event_already_ledgered_is_answered_with_its_row_whatever_its_age() {
    // The window is for events being admitted. An event the ledger already
    // holds is answered with its row, as every repeat always was.
    let rig = Rig::new(Some(roster()));
    let event = decision_event_at(&human(), "promote", base());
    let (first, _) = rig.attest(request("promote", &event)).await;
    assert_eq!(first, StatusCode::CREATED);
    let (again, _) = rig.attest(request("promote", &event)).await;
    assert_eq!(again, StatusCode::OK);
    assert_eq!(rig.rows().len(), 1);
}

// Row 4: the same signer supersedes with an earlier created_at.
#[tokio::test]
async fn a_same_signer_supersession_dated_before_its_predecessor_is_one_the_relay_does_not_store() {
    let rig = Rig::new(Some(roster()));
    let promote = decision_event_at(&human(), "promote", base() + 100);
    let reject = supersession(
        &human(),
        CASE,
        "reject",
        promote["id"].as_str().expect("id"),
        base(),
    );
    let verify = deliver(&rig, &[("promote", &promote), ("reject", &reject)]).await;
    let case = case_of(&verify, CASE);
    assert_eq!(case["outcome"], "promote", "{verify}");
    assert_eq!(
        row_of(&verify, &reject)["relay_would_refuse"],
        "supersession_not_stored"
    );
    assert_eq!(row_of(&verify, &reject)["in_force"], false);
    assert_eq!(row_of(&verify, &promote)["in_force"], true);
    assert_eq!(case["authority"], "relay");
}

#[tokio::test]
async fn at_equal_created_at_a_same_signer_supersession_is_stored_only_with_the_lower_event_id() {
    // ADDRESSABLE_INSERT_SQL keeps the stored row unless the newcomer is newer
    // or, at equal created_at, has the lower id.
    let rig = Rig::new(Some(roster()));
    let promote = decision_event_at(&human(), "promote", base());
    let reject = supersession(
        &human(),
        CASE,
        "reject",
        promote["id"].as_str().expect("id"),
        base(),
    );
    let verify = deliver(&rig, &[("promote", &promote), ("reject", &reject)]).await;
    let newcomer_wins = reject["id"].as_str() < promote["id"].as_str();
    let want = if newcomer_wins { "reject" } else { "promote" };
    assert_eq!(case_of(&verify, CASE)["outcome"], want, "{verify}");
}

#[tokio::test]
async fn a_two_hop_chain_by_one_signer_is_followed_to_its_head() {
    let rig = Rig::new(Some(roster()));
    let promote = first_order(&human(), CASE_A, "promote", base());
    let reject = supersession(
        &human(),
        CASE_A,
        "reject",
        promote["id"].as_str().expect("id"),
        base() + 100,
    );
    let promote_again = supersession(
        &human(),
        CASE_A,
        "promote",
        reject["id"].as_str().expect("id"),
        base() + 200,
    );
    let verify = deliver_for(
        &rig,
        &[
            (CASE_A, "promote", &promote),
            (CASE_A, "reject", &reject),
            (CASE_A, "promote", &promote_again),
        ],
    )
    .await;
    let case = case_of(&verify, CASE_A);
    assert_eq!(case["outcome"], "promote", "{verify}");
    assert_eq!(case["authority"], "ledger", "{verify}");
    assert!(case.get("reason").is_none(), "{case}");
    assert_eq!(case["conflicting"], false);
    assert_eq!(case["chain"].as_array().expect("chain").len(), 3);
    assert_eq!(row_of(&verify, &promote)["in_force"], false);
    assert_eq!(row_of(&verify, &reject)["in_force"], false);
    assert_eq!(row_of(&verify, &promote_again)["in_force"], true);
}

#[tokio::test]
async fn a_second_supersession_of_the_same_predecessor_is_marked_and_not_in_force() {
    let rig = Rig::new(Some(roster()));
    let promote = first_order(&human(), CASE_A, "promote", base());
    let target = promote["id"].as_str().expect("id");
    let reject = supersession(&human(), CASE_A, "reject", target, base() + 100);
    let demote = supersession(&human(), CASE_A, "demote", target, base() + 200);
    let verify = deliver_for(
        &rig,
        &[
            (CASE_A, "promote", &promote),
            (CASE_A, "reject", &reject),
            (CASE_A, "demote", &demote),
        ],
    )
    .await;
    let case = case_of(&verify, CASE_A);
    assert_eq!(case["outcome"], "reject", "{verify}");
    assert_eq!(
        row_of(&verify, &demote)["relay_would_refuse"],
        "supersession_target_already_superseded"
    );
    assert_eq!(row_of(&verify, &demote)["in_force"], false);
    assert_eq!(row_of(&verify, &reject)["in_force"], true);
}

#[tokio::test]
async fn a_supersession_of_an_event_the_ledger_does_not_hold_is_marked_and_names_no_outcome() {
    let rig = Rig::new(Some(roster()));
    let unknown = "ab".repeat(32);
    let reject = supersession(&human(), CASE_A, "reject", &unknown, base());
    let verify = deliver_for(&rig, &[(CASE_A, "reject", &reject)]).await;
    let case = case_of(&verify, CASE_A);
    assert!(case["outcome"].is_null(), "{verify}");
    assert_eq!(case["conflicting"], false);
    assert_eq!(case["authority"], "relay");
    assert!(case["reason"].as_str().is_some(), "{verify}");
    assert_eq!(
        row_of(&verify, &reject)["relay_would_refuse"],
        "supersession_target_missing"
    );
    assert_eq!(row_of(&verify, &reject)["in_force"], false);
}

#[tokio::test]
async fn a_supersession_that_arrives_before_its_target_says_the_order_may_differ_at_the_relay() {
    let rig = Rig::new(Some(roster()));
    let promote = first_order(&human(), CASE_A, "promote", base());
    let reject = supersession(
        &human(),
        CASE_A,
        "reject",
        promote["id"].as_str().expect("id"),
        base() + 100,
    );
    let verify = deliver_for(
        &rig,
        &[(CASE_A, "reject", &reject), (CASE_A, "promote", &promote)],
    )
    .await;
    let case = case_of(&verify, CASE_A);
    // By the Loom's arrival order the supersession names nothing it held.
    assert_eq!(case["outcome"], "promote", "{verify}");
    assert_eq!(case["authority"], "relay");
    let reason = case["reason"].as_str().expect("a reason");
    assert!(reason.contains("arrived"), "{reason}");
}

#[tokio::test]
async fn a_supersession_naming_a_decision_of_another_case_is_marked() {
    let rig = Rig::new(Some(roster()));
    let a = first_order(&human(), CASE_A, "promote", base());
    let b = first_order(&human(), CASE_B, "promote", base());
    let cross = supersession(
        &human(),
        CASE_B,
        "reject",
        a["id"].as_str().expect("id"),
        base() + 100,
    );
    let verify = deliver_for(
        &rig,
        &[
            (CASE_A, "promote", &a),
            (CASE_B, "promote", &b),
            (CASE_B, "reject", &cross),
        ],
    )
    .await;
    assert_eq!(case_of(&verify, CASE_A)["outcome"], "promote");
    assert_eq!(case_of(&verify, CASE_B)["outcome"], "promote");
    assert_eq!(
        row_of(&verify, &cross)["relay_would_refuse"],
        "supersession_case_mismatch"
    );
}

#[tokio::test]
async fn the_supersedes_marker_is_read_as_the_relay_reads_it() {
    // nostr-bbs-core `extract_e_tag_with_marker`: an `e` tag whose FOURTH
    // element is `supersedes`. A marker in the third place, or on a `p` tag, is
    // not a supersession: the event is first-order.
    let rig = Rig::new(Some(roster()));
    let promote = first_order(&human(), CASE_A, "promote", base());
    let target = promote["id"].as_str().expect("id");
    let tags = vec![
        vec!["d".to_owned(), CASE_A.to_owned()],
        vec!["e".to_owned(), target.to_owned(), "supersedes".to_owned()],
    ];
    let content = json!({ "action": "reject", "reasoning": "x" }).to_string();
    let misplaced = sign_at(&human(), 31403, &tags, &content, base() + 100);
    deliver_for(&rig, &[(CASE_A, "promote", &promote)]).await;
    // Its unmarked `e` tag reads as the request it cites, which is not the
    // case's, so the case's request cannot be presented with it.
    let mut body = request_for(CASE_A, "reject", &misplaced);
    let (status, _) = rig.attest(body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    body.as_object_mut()
        .expect("object")
        .remove("request_event");
    let (status, reply) = rig.attest(body).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    let verify = rig.verify().await;
    assert_eq!(case_of(&verify, CASE_A)["outcome"], "promote", "{verify}");
    let row = row_of(&verify, &misplaced);
    assert_eq!(row["relay_would_refuse"], "case_already_decided");
    assert!(row.get("supersedes").is_none(), "{row}");
}

// --- ledgers written before the Loom recorded `event_supersedes` -------------
//
// Rows in the exact shape `origin/main` (7350f79) wrote for a verified
// decision. That version recorded `digest`, `signer`, `at`, `event_id`,
// `event_sha256`, `event_action` and `event_created_at` in the row's `detail`,
// and nothing else: no `event_supersedes`, and never the event itself. The
// ledgers are generated here, through the ledger's own append, from that
// fixture shape. `kept_event` is the one addition: a row annotated with a complete
// signed event under `decision_event`, which the current version reads back.

/// One row as the old version wrote it.
struct OldRow<'a> {
    case: &'a str,
    outcome: &'a str,
    event: &'a Value,
    /// When the Loom ledgered it (the entry's `ts`, Unix seconds).
    ledgered_at: u64,
    /// The signed event kept in the row's `detail`, if any.
    kept_event: Option<&'a Value>,
}

/// Write `rows` as a ledger and return its directory.
async fn old_shape_ledger(rows: &[OldRow<'_>]) -> tempfile::TempDir {
    use loom_attest_proofgate::{ChainedLedger, FixedClock};
    use loom_domain::{AttestationLedger, GateVerdict, Iri};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ledger.jsonl");
    for row in rows {
        let ledger = ChainedLedger::with_path_and_clock(
            &path,
            std::sync::Arc::new(FixedClock(i64::try_from(row.ledgered_at).expect("a time"))),
        );
        let mut detail = json!({
            "digest": row.case,
            "signer": format!("human:{}", row.event["pubkey"].as_str().expect("pubkey")),
            "at": "2026-12-01T09:00:00Z",
            "event_id": row.event["id"],
            "event_sha256": event_sha256(row.event),
            "event_action": row.outcome,
            "event_created_at": row.event["created_at"],
        });
        if let Some(kept) = row.kept_event {
            detail["decision_event"] = kept.clone();
        }
        let verdict = GateVerdict {
            // It recorded an `approve` as a promotion.
            predicate: match row.outcome {
                "approve" => "governance-decision:promote".to_owned(),
                other => format!("governance-decision:{other}"),
            },
            passed: ["promote", "approve"].contains(&row.outcome),
            detail: Some(detail.to_string()),
            subject: Some(Iri::new(row.case.to_owned())),
        };
        ledger.attest(&verdict).await.expect("append an old row");
    }
    dir
}

const OLD_CASE: &str = "case-old-ledger-a";

/// A same-signer supersession of an earlier promote, as two old rows.
async fn old_supersession(keep: bool) -> (Rig, Value, Value) {
    let promote = first_order(&human(), OLD_CASE, "promote", base());
    let reject = supersession(
        &human(),
        OLD_CASE,
        "reject",
        promote["id"].as_str().expect("id"),
        base() + 100,
    );
    let dir = old_shape_ledger(&[
        OldRow {
            case: OLD_CASE,
            outcome: "promote",
            event: &promote,
            ledgered_at: base() + 10,
            kept_event: keep.then_some(&promote),
        },
        OldRow {
            case: OLD_CASE,
            outcome: "reject",
            event: &reject,
            ledgered_at: base() + 110,
            kept_event: keep.then_some(&reject),
        },
    ])
    .await;
    (Rig::over(dir, Some(roster())), promote, reject)
}

#[tokio::test]
async fn an_old_supersession_whose_signed_event_is_kept_is_recovered_and_honoured() {
    let (rig, promote, reject) = old_supersession(true).await;
    let verify = rig.verify().await;
    assert_eq!(verify["ok"], true, "{verify}");
    let case = case_of(&verify, OLD_CASE);
    assert_eq!(case["outcome"], "reject", "{verify}");
    assert_eq!(case["authority"], "relay", "{verify}");
    assert!(
        case["reason"]
            .as_str()
            .is_some_and(|r| r.contains("never presented")),
        "an old row did not record what it answers: {case}"
    );
    let row = row_of(&verify, &reject);
    assert_eq!(row["supersedes"], promote["id"], "{row}");
    assert_eq!(row["in_force"], true);
    assert!(row.get("relay_would_refuse").is_none(), "{row}");
    assert_eq!(row_of(&verify, &promote)["in_force"], false);
}

#[tokio::test]
async fn a_kept_event_that_is_not_the_one_the_row_names_is_not_trusted() {
    // The kept event must be the event the row records: same id and same
    // `event_sha256`. Otherwise the row is read as an old row with nothing kept.
    let promote = first_order(&human(), OLD_CASE, "promote", base());
    let reject = supersession(
        &human(),
        OLD_CASE,
        "reject",
        promote["id"].as_str().expect("id"),
        base() + 100,
    );
    let unrelated = first_order(&human(), OLD_CASE, "demote", base() + 5);
    let dir = old_shape_ledger(&[
        OldRow {
            case: OLD_CASE,
            outcome: "promote",
            event: &promote,
            ledgered_at: base() + 10,
            kept_event: Some(&promote),
        },
        OldRow {
            case: OLD_CASE,
            outcome: "reject",
            event: &reject,
            ledgered_at: base() + 110,
            kept_event: Some(&unrelated),
        },
    ])
    .await;
    let verify = Rig::over(dir, Some(roster())).verify().await;
    let case = case_of(&verify, OLD_CASE);
    assert!(case["outcome"].is_null(), "{verify}");
    assert_eq!(case["authority"], "relay", "{verify}");
}

#[tokio::test]
async fn an_old_supersession_with_no_stored_event_names_no_outcome_and_leaves_it_to_the_relay() {
    let (rig, promote, reject) = old_supersession(false).await;
    let verify = rig.verify().await;
    assert_eq!(verify["ok"], true, "{verify}");
    let case = case_of(&verify, OLD_CASE);
    assert!(case["outcome"].is_null(), "{verify}");
    assert_eq!(case["authority"], "relay", "{verify}");
    assert_eq!(case["conflicting"], false);
    assert_eq!(case["standing"], json!([]), "{verify}");
    let reason = case["reason"].as_str().expect("a reason");
    assert!(
        reason.contains("recorded before this version")
            && reason.contains("the relay is the authority"),
        "{reason}"
    );
    for event in [&promote, &reject] {
        let row = row_of(&verify, event);
        assert_eq!(row["in_force"], false, "{row}");
        assert!(
            row.get("relay_would_refuse").is_none(),
            "the Loom does not guess a refusal for a row it cannot read: {row}"
        );
    }
}

#[tokio::test]
async fn a_lone_old_row_is_still_read_as_the_decision_in_force() {
    // Nothing contradicts it, so there is nothing to misread.
    let promote = first_order(&human(), OLD_CASE, "promote", base());
    let dir = old_shape_ledger(&[OldRow {
        case: OLD_CASE,
        outcome: "promote",
        event: &promote,
        ledgered_at: base() + 10,
        kept_event: None,
    }])
    .await;
    let verify = Rig::over(dir, Some(roster())).verify().await;
    let case = case_of(&verify, OLD_CASE);
    assert_eq!(case["outcome"], "promote", "{verify}");
    assert_eq!(row_of(&verify, &promote)["in_force"], true);
    // But what it answered was never recorded, so the Loom does not vouch for it.
    assert_eq!(case["authority"], "relay", "{case}");
}

#[tokio::test]
async fn an_old_approve_recorded_as_a_promotion_reads_as_an_approve() {
    // It may have approved a demotion: the row does not say.
    let approve = first_order(&human(), OLD_CASE, "approve", base());
    let dir = old_shape_ledger(&[OldRow {
        case: OLD_CASE,
        outcome: "approve",
        event: &approve,
        ledgered_at: base() + 10,
        kept_event: None,
    }])
    .await;
    let verify = Rig::over(dir, Some(roster())).verify().await;
    assert_eq!(case_of(&verify, OLD_CASE)["outcome"], "approve", "{verify}");
    assert_eq!(case_of(&verify, OLD_CASE)["authority"], "relay");
}

#[tokio::test]
async fn a_promote_dated_decades_ahead_is_never_in_force_and_the_later_reject_is() {
    const DECADES: u64 = 70 * 365 * 24 * 3_600;
    let future = first_order(&human(), OLD_CASE, "promote", base() + DECADES);
    let real = first_order(&human(), OLD_CASE, "reject", base() + 100);
    let dir = old_shape_ledger(&[
        OldRow {
            case: OLD_CASE,
            outcome: "promote",
            event: &future,
            ledgered_at: base() + 10,
            kept_event: None,
        },
        OldRow {
            case: OLD_CASE,
            outcome: "reject",
            event: &real,
            ledgered_at: base() + 110,
            kept_event: None,
        },
    ])
    .await;
    let verify = Rig::over(dir, Some(roster())).verify().await;
    let case = case_of(&verify, OLD_CASE);
    assert_eq!(case["outcome"], "reject", "{verify}");
    let row = row_of(&verify, &future);
    assert_eq!(row["in_force"], false, "{row}");
    assert_eq!(
        row["relay_would_refuse"], "decision_event_created_at_out_of_window",
        "{row}"
    );
    assert_eq!(row_of(&verify, &real)["in_force"], true);
    assert_eq!(case["refused"][0]["event_id"], future["id"]);
    assert!(
        !case["reason"]
            .as_str()
            .expect("an old row's reason")
            .contains("arrival order"),
        "a date the clock refuses does not depend on arrival order: {case}"
    );
}

#[tokio::test]
async fn a_decision_dated_inside_the_bound_at_the_time_it_was_ledgered_stays_in_force() {
    // Six days ahead of the moment the row was ledgered: inside the bound, even
    // though it is ahead of that moment.
    let ahead = first_order(&human(), OLD_CASE, "promote", base() + 6 * 24 * 3_600);
    let dir = old_shape_ledger(&[OldRow {
        case: OLD_CASE,
        outcome: "promote",
        event: &ahead,
        ledgered_at: base(),
        kept_event: None,
    }])
    .await;
    let verify = Rig::over(dir, Some(roster())).verify().await;
    assert_eq!(case_of(&verify, OLD_CASE)["outcome"], "promote", "{verify}");
}

#[tokio::test]
async fn a_row_written_now_records_event_supersedes_so_it_is_never_read_as_an_old_row() {
    let rig = Rig::new(Some(roster()));
    let promote = first_order(&human(), CASE_A, "promote", base());
    let reject = supersession(
        &human(),
        CASE_A,
        "reject",
        promote["id"].as_str().expect("id"),
        base() + 100,
    );
    deliver_for(
        &rig,
        &[(CASE_A, "promote", &promote), (CASE_A, "reject", &reject)],
    )
    .await;
    let rows = rig.rows();
    assert!(
        rows[0]
            .1
            .get("event_supersedes")
            .is_some_and(Value::is_null),
        "a first-order row records null: {}",
        rows[0].1
    );
    assert_eq!(rows[1].1["event_supersedes"], promote["id"]);
}
