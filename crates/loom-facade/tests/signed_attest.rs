//! Signed attestations (`LOOM_ATTEST_SIGNERS`) — docs/auth-and-signed-attest.md.
//!
//! 1. Unset, `POST /loom/attest` ledgers what it is sent, exactly as before.
//! 2. Set, a row is written only for a kind-31403 event that verifies, was
//!    signed by a listed key and says what the request says; the row's signer
//!    is the verified key, and the event's id and hash are recorded.
//! 3. Each refusal has its status, and none of them writes a row.
//! 4. The same event twice is one row.
//! 5. A ledger written before any of this still verifies, and still chains.
#![cfg(feature = "attest")]

mod common;

use axum::http::StatusCode;
use k256::schnorr::SigningKey;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use common::{call, send, TestEnv, TestEnvBuilder};
use loom_facade::access::CallerTokens;
use loom_facade::routes::decision_event::SignerRoster;
use loom_facade::Security;

/// A proposal digest: the 31402's `d` tag, and so the 31403's (contract C5).
const CASE: &str = "4f1c2d3e5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f";
const REQUEST_EVENT: &str = "aa11bb22cc33dd44ee55ff6600778899aabbccddeeff00112233445566778899";
const IRI: &str = "urn:ngm:class:test-page";
const SIGNED_AT: u64 = 1_790_000_060;

/// A human on the roster, and somebody who is not.
fn human() -> SigningKey {
    SigningKey::from_slice(&[0x11; 32]).expect("a valid secret key")
}
fn stranger() -> SigningKey {
    SigningKey::from_slice(&[0x22; 32]).expect("a valid secret key")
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
    let pubkey = pubkey_hex(key);
    let canonical = serde_json::to_vec(&(0_u8, &pubkey, SIGNED_AT, kind, tags, content))
        .expect("serialise the NIP-01 array");
    let id: [u8; 32] = Sha256::digest(&canonical).into();
    let signature = key.sign_raw(&id, &[0_u8; 32]).expect("schnorr sign");
    serde_json::to_value(Event {
        id: &hex::encode(id),
        pubkey: &pubkey,
        created_at: SIGNED_AT,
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

fn tags_for(d: &str) -> Vec<Vec<String>> {
    vec![
        vec!["d".to_owned(), d.to_owned()],
        vec!["e".to_owned(), REQUEST_EVENT.to_owned()],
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

/// What Agentbox sends: the old body plus the event. `signer` here is a lie on
/// purpose, to show the row does not take it from the body.
fn request(outcome: &str, event: &Value) -> Value {
    json!({
        "case_id": CASE,
        "digest": format!("sha256:{CASE}"),
        "outcome": outcome,
        "signer": "human:npub1whoeverthecallersays",
        "at": "2026-09-22T12:00:00Z",
        "decision_event": event,
    })
}

fn roster() -> Security {
    Security {
        attest_signers: Some(SignerRoster::parse(&pubkey_hex(&human())).expect("roster")),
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
    assert_eq!(detail["event_created_at"], SIGNED_AT);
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
async fn the_older_outcome_key_and_a_bare_digest_are_understood() {
    let rig = Rig::new(Some(roster()));
    let event = sign(
        &human(),
        31403,
        &tags_for(CASE),
        &json!({"outcome": "demote", "case_id": CASE}).to_string(),
    );
    let mut body = request("demote", &event);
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

    // An expiry is signed by nobody, so with a roster on it has no event to
    // carry and cannot be ledgered.
    let mut expired = request("expired", &event);
    expired
        .as_object_mut()
        .expect("object")
        .remove("decision_event");
    refused("expired", expired, StatusCode::UNPROCESSABLE_ENTITY).await;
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
        &[vec!["e".to_owned(), REQUEST_EVENT.to_owned()]],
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_event_delivered_at_once_is_still_one_row() {
    let rig = Rig::new(Some(roster()));
    let event = decision_event(&human(), "promote");

    let mut deliveries = Vec::new();
    for _ in 0..12 {
        let router = rig.env.router();
        let body = request("promote", &event);
        deliveries.push(tokio::spawn(async move {
            call(router, "POST", "/loom/attest", Some(body)).await
        }));
    }
    let mut created = 0;
    let mut entry_ids = std::collections::BTreeSet::new();
    for delivery in deliveries {
        let (status, body) = delivery.await.expect("task");
        match status {
            StatusCode::CREATED => created += 1,
            StatusCode::OK => {}
            other => panic!("unexpected {other}: {body}"),
        }
        entry_ids.insert(body["entry_id"].as_str().expect("entry_id").to_owned());
    }
    assert_eq!(created, 1, "exactly one delivery appended");
    assert_eq!(entry_ids.len(), 1, "every delivery was told the same row");
    assert_eq!(rig.rows().len(), 1);
    assert_eq!(rig.verify().await["ok"], true);
}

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
        json!({"ok": true, "length": 1}),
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
