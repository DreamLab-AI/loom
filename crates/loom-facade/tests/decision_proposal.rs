//! What a signed decision adopts, and when `GET /loom/attest/verify` may answer
//! `authority: "ledger"` (docs/auth-and-signed-attest.md).
//!
//! 1. The forum's own shared vectors, posted through the real router: the Loom
//!    must agree with `nostr-bbs-core` on which verb adopts which proposal and
//!    on when a decision is late.
//! 2. `ledger` only when the Loom itself checked the decision against the
//!    request it cites; otherwise `relay`, with a reason that names what was
//!    not checked. An approved demotion is a demotion.
//! 3. A decision signed after its proposal expired is recorded and never in
//!    force.
//! 4. One spelling of a case id, bounded request fields, a bounded `verify`.
//! 5. An expiry counts only for the request it was recorded for.
//! 6. A later delivery of the same decision that brings its request can raise
//!    what the Loom says of it, and never lower it.
//! 7. `ledger` needs a list of requesters.
#![cfg(feature = "attest")]

mod common;

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use k256::schnorr::SigningKey;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use common::{call, send, sha256_hex, TestEnv, TestEnvBuilder};
use loom_facade::access::{CallerTokens, ExpiryCallers};
use loom_facade::routes::decision_event::SignerRoster;
use loom_facade::Security;

/// The forum commit the vector files were copied from.
const VECTORS_COMMIT: &str = "138f63a8dc64356ed19ce0b0d0875ee2e7b8fab6";
/// Each vector file and its SHA-256 at [`VECTORS_COMMIT`].
const VECTORS: [(&str, &str); 3] = [
    (
        "proposal-decision-vectors.json",
        "b579e53b0965b114f53ef558c27f0bd9788a95185c44bd8f0da9d4309bf3a5fb",
    ),
    (
        "expired-proposal-vectors.json",
        "4e20cc7058b616d27e613b4c34ea11a252f6ab0b802ab0dad73d6a6c3ccfb9fc",
    ),
    (
        "manifest.json",
        "dfd142e2f5098a580257466384dc13f19c42654bc3f8d46d16e56945945cf0bd",
    ),
];

const CASE: &str = "4f1c2d3e5a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f";
const IRI: &str = "urn:ngm:class:test-page";
const TOKEN: &str = "recorder-attest-token-for-tests";
const OTHER_TOKEN: &str = "other-tool-attest-token-for-tests";

fn vectors_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/governance-contract")
}

fn vectors(name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(vectors_dir().join(name)).expect("vector file"))
        .expect("vector JSON")
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs()
}

fn key(byte: u8) -> SigningKey {
    SigningKey::from_slice(&[byte; 32]).expect("a valid secret key")
}
fn human() -> SigningKey {
    key(0x11)
}
fn agent() -> SigningKey {
    key(0x33)
}
fn pubkey(key: &SigningKey) -> String {
    hex::encode(key.verifying_key().to_bytes())
}

fn tag(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

fn sign(key: &SigningKey, kind: u64, at: u64, tags: &[Vec<String>], content: &str) -> Value {
    let pubkey = pubkey(key);
    let canonical = serde_json::to_vec(&(0_u8, &pubkey, at, kind, tags, content)).expect("array");
    let id: [u8; 32] = Sha256::digest(&canonical).into();
    let sig = key.sign_raw(&id, &[0_u8; 32]).expect("sign");
    json!({
        "id": hex::encode(id), "pubkey": pubkey, "created_at": at, "kind": kind,
        "tags": tags, "content": content, "sig": hex::encode(sig.to_bytes()),
    })
}

/// A 31402 proposal for `case` at `level` about `iri`.
fn proposal(case: &str, level: &str, iri: &str, stale_after: Option<&Value>) -> Value {
    let mut content = json!({ "iri": iri, "level": level });
    if let Some(at) = stale_after {
        content["stale_after"] = at.clone();
    }
    sign(
        &agent(),
        31402,
        now() - 7_200,
        &[
            tag(&["d", case]),
            tag(&["context_url", iri]),
            tag(&["level", level]),
            tag(&["panel", "ontology-governance"]),
        ],
        &content.to_string(),
    )
}

fn id(event: &Value) -> &str {
    event["id"].as_str().expect("id")
}

/// A first-order 31403 citing `request`.
fn decide(case: &str, request: &str, content: &Value, at: u64) -> Value {
    sign(
        &human(),
        31403,
        at,
        &[tag(&["d", case]), tag(&["e", request])],
        &content.to_string(),
    )
}

/// A 31403 superseding `target`, as the forum signs one: no request cited.
fn supersede(case: &str, target: &Value, content: &Value, at: u64) -> Value {
    sign(
        &human(),
        31403,
        at,
        &[tag(&["d", case]), tag(&["e", id(target), "", "supersedes"])],
        &content.to_string(),
    )
}

fn body(case: &str, outcome: &str, event: &Value, request: Option<&Value>) -> Value {
    let mut body = json!({
        "case_id": case, "digest": case, "outcome": outcome,
        "signer": "human:whoever", "at": "2026-12-21T09:00:00Z",
        "decision_event": event,
    });
    if let Some(request) = request {
        body["request_event"] = request.clone();
    }
    body
}

struct Rig {
    env: TestEnv,
    ledger: PathBuf,
    dir: tempfile::TempDir,
}

/// The keys that sign the requests in this file and in the shared vectors.
fn requesters() -> String {
    format!("{},{}", pubkey(&agent()), pubkey(&human()))
}

impl Rig {
    /// Signers on for `keys`, caller tokens on, `recorder` may record expiries,
    /// and the keys that sign requests here are listed as requesters.
    fn new(keys: &str) -> Self {
        Self::with(keys, Some(&requesters()))
    }

    fn with(keys: &str, requesters: Option<&str>) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        Self::over(dir, keys, requesters, "recorder")
    }

    /// The same node started again over its ledger, with other settings.
    fn restarted(self, requesters: Option<&str>, expiry_caller: &str) -> Self {
        Self::over(self.dir, &pubkey(&human()), requesters, expiry_caller)
    }

    fn over(
        dir: tempfile::TempDir,
        keys: &str,
        requesters: Option<&str>,
        expiry_caller: &str,
    ) -> Self {
        let ledger = dir.path().join("ledger.jsonl");
        let security = Security {
            callers: Some(
                CallerTokens::parse(&format!(
                    "recorder attest {}\nother-tool attest {}\n",
                    hex::encode(Sha256::digest(TOKEN.as_bytes())),
                    hex::encode(Sha256::digest(OTHER_TOKEN.as_bytes()))
                ))
                .expect("token file"),
            ),
            expiry_callers: Some(ExpiryCallers::parse(expiry_caller).expect("names")),
            attest_signers: Some(SignerRoster::parse(keys).expect("roster")),
            attest_requesters: requesters.map(|r| SignerRoster::parse(r).expect("requesters")),
            ..Security::default()
        };
        let env = TestEnvBuilder::new()
            .with_ledger_path(&ledger)
            .with_security(security)
            .build();
        Self { env, ledger, dir }
    }

    fn human() -> Self {
        Self::new(&pubkey(&human()))
    }

    async fn post(&self, body: Value) -> (StatusCode, Value) {
        self.post_as(TOKEN, body).await
    }

    async fn post_as(&self, token: &str, body: Value) -> (StatusCode, Value) {
        let bearer = format!("Bearer {token}");
        let (status, _, reply) = send(
            self.env.router(),
            "POST",
            "/loom/attest",
            &[("authorization", bearer.as_str())],
            Some(body),
        )
        .await;
        (status, reply)
    }

    async fn created(&self, body: Value) {
        let (status, reply) = self.post(body).await;
        assert_eq!(status, StatusCode::CREATED, "{reply}");
    }

    async fn get(&self, query: &str) -> (StatusCode, Value) {
        let bearer = format!("Bearer {TOKEN}");
        let (status, _, reply) = send(
            self.env.router(),
            "GET",
            &format!("/loom/attest/verify{query}"),
            &[("authorization", bearer.as_str())],
            None,
        )
        .await;
        (status, reply)
    }

    async fn verify(&self) -> Value {
        let (status, reply) = self.get("").await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply
    }

    fn rows(&self) -> Vec<(Value, Value)> {
        std::fs::read_to_string(&self.ledger)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let row: Value = serde_json::from_str(line).expect("row");
                let detail =
                    serde_json::from_str(row["detail"].as_str().expect("detail")).expect("detail");
                (row, detail)
            })
            .collect()
    }
}

/// An `expired` request carrying the case's signed 31402.
fn expiry(case: &str, request: &Value) -> Value {
    json!({
        "case_id": case, "digest": case, "outcome": "expired",
        "signer": "nobody", "at": "2026-12-21T09:00:00Z", "request_event": request,
    })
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
        .unwrap_or_else(|| panic!("no row: {verify}"))
}

fn assert_relay(case: &Value, needle: &str) {
    assert_eq!(case["authority"], "relay", "{case}");
    let reason = case["reason"].as_str().expect("a stated reason");
    assert!(reason.contains(needle), "{reason:?} lacks {needle:?}");
}

// --- 1. the shared vectors ----------------------------------------------------

#[test]
fn the_shared_vectors_are_the_forums_byte_for_byte() {
    let dir = vectors_dir();
    for (name, digest) in VECTORS {
        let bytes = std::fs::read(dir.join(name)).expect(name);
        assert_eq!(
            sha256_hex(&bytes),
            digest,
            "{name} is not the file of {VECTORS_COMMIT}"
        );
    }
    let readme = std::fs::read_to_string(dir.join("README.md")).expect("README");
    assert!(readme.contains(VECTORS_COMMIT), "the README names the pin");
    let sums = std::fs::read_to_string(dir.join("SHA256SUMS")).expect("SHA256SUMS");
    for (name, digest) in VECTORS {
        assert!(sums.contains(&format!("{digest}  {name}")), "{name}");
    }
    assert_eq!(sums.lines().count(), VECTORS.len());
}

/// An operator can see which contract the node was checked against, and what it
/// reports is what the files here are.
#[tokio::test]
async fn the_generation_route_names_the_contract_checked_against() {
    let env = TestEnvBuilder::new().build();
    let (status, reply) = call(env.router(), "GET", "/loom/generation", None).await;
    assert_eq!(status, StatusCode::OK);
    let contract = &reply["attest"]["governance_contract"];
    assert_eq!(contract["revision"], vectors("manifest.json")["revision"]);
    assert_eq!(contract["commit"], VECTORS_COMMIT);
}

#[tokio::test]
async fn every_shared_proposal_decision_vector_reads_as_the_forum_says() {
    let file = vectors("proposal-decision-vectors.json");
    let mut run = 0;
    for vector in file["vectors"].as_array().expect("vectors") {
        let name = vector["name"].as_str().expect("name");
        let level = vector["level"].as_str().unwrap_or("none");
        let refusal = vector["refusal"].as_str();
        let adopts = vector["adopts"].as_bool().expect("adopts");
        let event = &vector["decision"];
        let request = &file["requests"][vector["request"].as_str().expect("request")];
        let case = event["tags"][0][1].as_str().expect("d");
        let content: Value =
            serde_json::from_str(event["content"].as_str().expect("content")).expect("JSON");
        let action = content["action"].as_str().expect("action");
        // What an `approve` does is what the proposal's level says.
        let outcome = match (action, level) {
            ("approve", "demotion") => "demote",
            ("approve", "content" | "schema") => "promote",
            (verb, _) => verb,
        };
        let rig = Rig::new(event["pubkey"].as_str().expect("pubkey"));
        let (status, reply) = rig.post(body(case, outcome, event, Some(request))).await;
        run += 1;
        if ["amend", "delegate", "precedent"].contains(&action)
            || refusal == Some("blocked: decision_outcome_malformed")
        {
            // No ledger outcome: refused, so never in force.
            assert!(!adopts);
            assert!(status.is_client_error(), "{name}: {status} {reply}");
            assert_eq!(rig.rows().len(), 0, "{name}");
            continue;
        }
        assert_eq!(status, StatusCode::CREATED, "{name}: {reply}");
        let verify = rig.verify().await;
        let standing = case_of(&verify, case);
        let row = row_of(&verify, event);
        assert_eq!(row["adopts"], adopts, "{name}: {row}");
        assert_eq!(row["action"], action, "{name}");
        assert_eq!(row["request"], request["id"], "{name}");
        assert_eq!(
            row["relay_would_refuse"].as_str(),
            refusal.map(|r| r.trim_start_matches("blocked: ")),
            "{name}: {row}"
        );
        assert_eq!(row["in_force"], refusal.is_none(), "{name}: {row}");
        assert_eq!(
            standing["authority"],
            if adopts { "ledger" } else { "relay" },
            "{name}: {standing}"
        );
        // `passed` is "this admitted content": only an adopted promotion.
        assert_eq!(
            rig.rows()[0].0["passed"],
            adopts && level != "demotion",
            "{name}"
        );
        if adopts {
            assert_eq!(standing["outcome"], outcome, "{name}: {standing}");
            assert!(standing.get("reason").is_none(), "{name}: {standing}");
        } else if action == "reject" {
            assert_eq!(standing["outcome"], "reject", "{name}");
        } else {
            assert!(standing["outcome"].is_null(), "{name}: {standing}");
        }
    }
    assert_eq!(run, 60, "every vector ran");
}

#[tokio::test]
async fn every_shared_expiry_vector_for_a_decision_reads_as_the_relay_answers() {
    let file = vectors("expired-proposal-vectors.json");
    let all = file["vectors"].as_array().expect("vectors");
    let in_time = &all
        .iter()
        .find(|v| v["name"] == "decision-before-expiry")
        .expect("the superseded decision")["event"];
    let mut run = 0;
    for vector in all {
        let name = vector["name"].as_str().expect("name");
        let event = &vector["event"];
        if event["kind"] != 31403 {
            continue; // an appeal: the Loom takes none
        }
        run += 1;
        let case = event["tags"][0][1].as_str().expect("d");
        let action = |event: &Value| {
            let content: Value =
                serde_json::from_str(event["content"].as_str().expect("content")).expect("JSON");
            content["action"].as_str().expect("action").to_owned()
        };
        // `approve` of a content proposal is a promotion; without the request
        // (the vector with no expiry) its level is unknown.
        let request = (!vector["stale_after"].is_null()).then_some(&file["request"]);
        let outcome = |event: &Value| match (action(event).as_str(), request) {
            ("approve", Some(_)) => "promote".to_owned(),
            (verb, _) => verb.to_owned(),
        };
        let rig = Rig::new(event["pubkey"].as_str().expect("pubkey"));
        if event["tags"][1][3] == "supersedes" {
            rig.created(body(case, &outcome(in_time), in_time, request))
                .await;
        }
        rig.created(body(case, &outcome(event), event, request))
            .await;
        let verify = rig.verify().await;
        let row = row_of(&verify, event);
        let admitted = vector["admitted"].as_bool().expect("admitted");
        assert_eq!(row["in_force"], admitted, "{name}: {row}");
        assert_eq!(
            row.get("relay_would_refuse").and_then(Value::as_str),
            (!admitted).then_some("proposal_expired"),
            "{name}: {row}"
        );
        if !admitted {
            let rows = rig.rows();
            assert_eq!(rows.last().expect("row").0["passed"], false, "{name}");
        }
    }
    assert_eq!(run, 7, "every decision vector ran");
}

/// Which requests a relay takes at all, by the expiry they declare.
#[tokio::test]
async fn every_shared_request_vector_is_taken_or_refused_as_the_relay_does() {
    let file = vectors("expired-proposal-vectors.json");
    let all = file["requests"].as_array().expect("requests");
    for vector in all {
        let name = vector["name"].as_str().expect("name");
        let request = &vector["event"];
        let case = request["tags"][0][1].as_str().expect("d");
        let at = request["created_at"].as_u64().expect("created_at") + 60;
        let event = decide(
            case,
            id(request),
            &promote("urn:ngm:class:golden-example"),
            at,
        );
        let requesters = request["pubkey"].as_str().expect("pubkey");
        let rig = Rig::with(&pubkey(&human()), Some(requesters));
        let (status, reply) = rig.post(body(case, "promote", &event, Some(request))).await;
        let want = if vector["admitted"] == true {
            StatusCode::CREATED
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        };
        assert_eq!(status, want, "{name}: {reply}");
    }
    assert_eq!(all.len(), 15, "every request vector ran");
}

/// Contract amendment 1.1: the relay does not store a verb opposite to the
/// proposal, so it closes nothing and the right decision still can.
#[tokio::test]
async fn a_verb_opposite_to_the_proposal_decides_nothing() {
    let request = proposal(CASE, "demotion", IRI, Some(&json!(now() - 30)));
    let wrong = decide(CASE, id(&request), &promote(IRI), now() - 120);
    let demote = json!({ "action": "demote", "iri": IRI });
    let right = decide(CASE, id(&request), &demote, now() - 60);
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &wrong, Some(&request)))
        .await;
    let verify = rig.verify().await;
    let case = case_of(&verify, CASE);
    assert!(case["outcome"].is_null(), "{case}");
    assert_eq!(case["refused_count"], 1, "{case}");
    rig.created(body(CASE, "demote", &right, Some(&request)))
        .await;
    let verify = rig.verify().await;
    let case = case_of(&verify, CASE);
    assert_eq!(case["outcome"], "demote", "{case}");
    assert_eq!(row_of(&verify, &right)["in_force"], true, "{verify}");
    // An older relay stored the first one and closed the case with it.
    assert_relay(case, "decision_level_mismatch");

    // Nor does it close the case to an expiry.
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &wrong, Some(&request)))
        .await;
    rig.created(expiry(CASE, &request)).await;

    // Nor does it supersede.
    let over = supersede(CASE, &right, &promote(IRI), now() - 40);
    let rig = Rig::human();
    rig.created(body(CASE, "demote", &right, Some(&request)))
        .await;
    rig.created(body(CASE, "promote", &over, None)).await;
    let verify = rig.verify().await;
    assert_eq!(
        row_of(&verify, &over)["relay_would_refuse"],
        "decision_level_mismatch"
    );
    assert_eq!(case_of(&verify, CASE)["outcome"], "demote");
}

// --- 2. `ledger` is what the Loom checked --------------------------------------

fn promote(iri: &str) -> Value {
    json!({ "action": "promote", "iri": iri })
}

#[tokio::test]
async fn a_decision_whose_request_the_loom_never_saw_leaves_it_to_the_relay() {
    let rig = Rig::human();
    let foreign = "ab".repeat(32);
    let event = decide(CASE, &foreign, &promote(IRI), now() - 60);
    rig.created(body(CASE, "promote", &event, None)).await;
    let verify = rig.verify().await;
    let case = case_of(&verify, CASE);
    assert_relay(case, "never presented");
    let row = row_of(&verify, &event);
    assert_eq!(row["request"], foreign.as_str(), "{row}");
    assert_eq!(row["subject"], IRI, "{row}");
    assert_eq!(row["action"], "promote", "{row}");
    assert!(row.get("adopts").is_none(), "unknown is not false: {row}");
    // The row itself claims no admission either.
    let (row, detail) = &rig.rows()[0];
    assert_eq!(row["passed"], false);
    assert_eq!(detail["event_request"], foreign.as_str());
    assert_eq!(detail["event_iri"], IRI);
}

#[tokio::test]
async fn a_decision_that_cites_no_request_is_never_in_force() {
    // The relay: `blocked: decision_cites_no_request`.
    let rig = Rig::human();
    let event = sign(
        &human(),
        31403,
        now() - 60,
        &[tag(&["d", CASE])],
        &promote(IRI).to_string(),
    );
    rig.created(body(CASE, "promote", &event, None)).await;
    let verify = rig.verify().await;
    let row = row_of(&verify, &event);
    assert_eq!(row["in_force"], false, "{row}");
    assert_eq!(row["relay_would_refuse"], "decision_cites_no_request");
    let case = case_of(&verify, CASE);
    assert!(case["outcome"].is_null(), "{case}");
    assert_eq!(case["authority"], "relay");
}

#[tokio::test]
async fn a_presented_request_must_be_the_one_the_decision_cites() {
    let request = proposal(CASE, "content", IRI, None);
    let elsewhere = proposal("another-case", "content", IRI, None);
    let cites_other = decide(CASE, &"ab".repeat(32), &promote(IRI), now() - 60);
    let cites_none = sign(
        &human(),
        31403,
        now() - 60,
        &[tag(&["d", CASE])],
        &promote(IRI).to_string(),
    );
    let good = decide(CASE, id(&request), &promote(IRI), now() - 60);
    let mut forged = request.clone();
    forged["content"] = json!(json!({ "iri": "urn:ngm:class:other" }).to_string());
    for (what, event, request, want) in [
        (
            "cites another",
            &cites_other,
            &request,
            StatusCode::FORBIDDEN,
        ),
        ("cites none", &cites_none, &request, StatusCode::FORBIDDEN),
        ("of another case", &good, &elsewhere, StatusCode::FORBIDDEN),
        (
            "a decision, not a request",
            &good,
            &good,
            StatusCode::FORBIDDEN,
        ),
        ("edited", &good, &forged, StatusCode::UNAUTHORIZED),
        (
            "not an event",
            &good,
            &json!({}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let rig = Rig::human();
        let (status, reply) = rig.post(body(CASE, "promote", event, Some(request))).await;
        assert_eq!(status, want, "{what}: {reply}");
        assert_eq!(rig.rows().len(), 0, "{what}: nothing is written");
    }
}

#[tokio::test]
async fn a_request_that_declares_an_expiry_the_relay_would_refuse_is_no_proposal() {
    for unreadable in [
        json!(null),
        json!("2020-01-01"),
        json!(1.5),
        json!("1790082000"),
    ] {
        let request = proposal(CASE, "content", IRI, Some(&unreadable));
        let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
        let rig = Rig::human();
        let (status, reply) = rig
            .post(body(CASE, "promote", &event, Some(&request)))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    }
}

#[tokio::test]
async fn an_approved_demotion_is_a_demotion_and_never_a_promotion() {
    let request = proposal(CASE, "demotion", IRI, None);
    let event = decide(
        CASE,
        id(&request),
        &json!({"action": "approve"}),
        now() - 60,
    );

    let rig = Rig::human();
    let (status, reply) = rig
        .post(body(CASE, "promote", &event, Some(&request)))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    rig.created(body(CASE, "demote", &event, Some(&request)))
        .await;
    let (row, detail) = &rig.rows()[0];
    assert_eq!(row["predicate"], "governance-decision:demote");
    assert_eq!(row["passed"], false);
    assert_eq!(detail["event_action"], "approve");
    let verify = rig.verify().await;
    assert_eq!(case_of(&verify, CASE)["outcome"], "demote");
    assert_eq!(case_of(&verify, CASE)["authority"], "ledger");
}

#[tokio::test]
async fn an_approve_of_an_unseen_proposal_is_recorded_as_an_approve() {
    // The level is unknown, so neither `promote` nor `demote` is claimed.
    let event = decide(
        CASE,
        &"ab".repeat(32),
        &json!({"action": "approve"}),
        now() - 60,
    );
    let rig = Rig::human();
    for claimed in ["promote", "demote"] {
        let (status, reply) = rig.post(body(CASE, claimed, &event, None)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{claimed}: {reply}");
    }
    rig.created(body(CASE, "approve", &event, None)).await;
    assert_eq!(rig.rows()[0].0["passed"], false);
    let verify = rig.verify().await;
    assert_eq!(case_of(&verify, CASE)["outcome"], "approve", "{verify}");
    assert_relay(case_of(&verify, CASE), "never presented");
}

#[tokio::test]
async fn a_request_the_ledger_already_holds_need_not_be_sent_again() {
    // The expiry row recorded the proposal; a decision signed in time that
    // cites the same request is judged against it.
    let deadline = now() - 600;
    let request = proposal(CASE, "content", IRI, Some(&json!(deadline)));
    let rig = Rig::human();
    rig.created(expiry(CASE, &request)).await;
    let event = decide(CASE, id(&request), &promote(IRI), deadline);
    rig.created(body(CASE, "promote", &event, None)).await;
    let rows = rig.rows();
    assert_eq!(rows[1].1["replaces_expiry"], rows[0].0["entry_sha256"]);
    let verify = rig.verify().await;
    assert_eq!(row_of(&verify, &event)["adopts"], true, "{verify}");
    assert_eq!(case_of(&verify, CASE)["authority"], "ledger", "{verify}");
}

#[tokio::test]
async fn a_supersession_is_judged_against_the_request_its_chain_began_with() {
    let request = proposal(CASE, "content", IRI, None);
    let rig = Rig::human();
    let first = decide(CASE, id(&request), &promote(IRI), now() - 90);
    rig.created(body(CASE, "promote", &first, Some(&request)))
        .await;
    // The forum's supersession cites no request of its own.
    let reject = supersede(CASE, &first, &json!({"action": "reject"}), now() - 80);
    rig.created(body(CASE, "reject", &reject, None)).await;
    let verify = rig.verify().await;
    assert_eq!(case_of(&verify, CASE)["outcome"], "reject", "{verify}");
    assert_relay(case_of(&verify, CASE), "adopts nothing");
    let again = supersede(CASE, &reject, &json!({"action": "approve"}), now() - 70);
    rig.created(body(CASE, "promote", &again, None)).await;
    let verify = rig.verify().await;
    assert_eq!(case_of(&verify, CASE)["outcome"], "promote", "{verify}");
    assert_eq!(case_of(&verify, CASE)["authority"], "ledger", "{verify}");
    // A supersession about another subject adopts nothing.
    let other = supersede(CASE, &again, &promote("urn:ngm:class:other"), now() - 60);
    rig.created(body(CASE, "promote", &other, None)).await;
    let verify = rig.verify().await;
    assert_relay(case_of(&verify, CASE), "does not adopt");
    assert!(case_of(&verify, CASE)["outcome"].is_null(), "{verify}");
}

#[tokio::test]
async fn a_supersession_citing_a_different_request_leaves_it_to_the_relay() {
    let request = proposal(CASE, "content", IRI, None);
    let second = proposal(CASE, "schema", IRI, None);
    let rig = Rig::human();
    let first = decide(CASE, id(&request), &promote(IRI), now() - 90);
    rig.created(body(CASE, "promote", &first, Some(&request)))
        .await;
    let moved = sign(
        &human(),
        31403,
        now() - 80,
        &[
            tag(&["d", CASE]),
            tag(&["e", id(&second)]),
            tag(&["e", id(&first), "", "supersedes"]),
        ],
        &promote(IRI).to_string(),
    );
    rig.created(body(CASE, "promote", &moved, Some(&second)))
        .await;
    let verify = rig.verify().await;
    assert_relay(case_of(&verify, CASE), "different request");
}

#[tokio::test]
async fn a_decision_on_the_signers_own_request_is_not_vouched_for() {
    // The relay: `blocked: self_review`.
    let own = sign(
        &human(),
        31402,
        now() - 7_200,
        &[tag(&["d", CASE]), tag(&["level", "content"])],
        &json!({ "iri": IRI }).to_string(),
    );
    let event = decide(CASE, id(&own), &promote(IRI), now() - 60);
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &event, Some(&own))).await;
    assert_relay(case_of(&rig.verify().await, CASE), "signed the request");
}

#[tokio::test]
async fn the_subject_of_a_request_is_read_as_the_forum_reads_it() {
    let request = |tags: &[Vec<String>], content: Value| {
        let mut all = vec![tag(&["d", CASE]), tag(&["level", "content"])];
        all.extend_from_slice(tags);
        sign(&agent(), 31402, now() - 7_200, &all, &content.to_string())
    };
    let address = format!("31400:{}:ontology-governance", pubkey(&agent()));
    for (what, event, ledger) in [
        (
            "another panel",
            request(&[tag(&["panel", "dream"])], json!({ "iri": IRI })),
            false,
        ),
        (
            // The forum reads the content's own `iri` first.
            "the content's iri before the tag",
            request(
                &[
                    tag(&["panel", "ontology-governance"]),
                    tag(&["context_url", "urn:ngm:class:other"]),
                ],
                json!({ "iri": IRI }),
            ),
            true,
        ),
        ("no panel named", request(&[], json!({ "iri": IRI })), false),
        (
            "a page link is no subject",
            request(
                &[
                    tag(&["panel", "ontology-governance"]),
                    tag(&["context_url", "https://example.org/page"]),
                ],
                json!({}),
            ),
            false,
        ),
        (
            "no subject",
            request(&[tag(&["panel", "ontology-governance"])], json!({})),
            false,
        ),
        (
            "the panel's address, subject in fields",
            request(
                &[tag(&["a", &address])],
                json!({ "fields": { "iri": IRI } }),
            ),
            true,
        ),
        (
            "subject in the tag alone",
            request(
                &[
                    tag(&["panel", "ontology-governance"]),
                    tag(&["context_url", IRI]),
                ],
                json!({}),
            ),
            true,
        ),
    ] {
        let rig = Rig::human();
        let decision = decide(CASE, id(&event), &promote(IRI), now() - 60);
        rig.created(body(CASE, "promote", &decision, Some(&event)))
            .await;
        let verify = rig.verify().await;
        let want = if ledger { "ledger" } else { "relay" };
        assert_eq!(
            case_of(&verify, CASE)["authority"],
            want,
            "{what}: {verify}"
        );
    }
}

#[tokio::test]
async fn a_configured_requester_set_applies_to_the_request_a_decision_cites() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    let other = Rig::with(&pubkey(&human()), Some(&pubkey(&key(0x44))));
    let (status, reply) = other
        .post(body(CASE, "promote", &event, Some(&request)))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["error"], "requester_not_allowed");
    let listed = Rig::with(&pubkey(&human()), Some(&pubkey(&agent())));
    listed
        .created(body(CASE, "promote", &event, Some(&request)))
        .await;
    let verify = listed.verify().await;
    let proposal = &row_of(&verify, &event)["proposal"];
    assert_eq!(proposal["signer_checked"], true, "{verify}");
    assert_eq!(proposal["signed_by"], pubkey(&agent()));
    assert_eq!(proposal["level"], "content");
    assert_eq!(proposal["subject"], IRI);
}

#[tokio::test]
async fn a_ledger_whose_chain_does_not_verify_vouches_for_nothing() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &event, Some(&request)))
        .await;
    assert_eq!(case_of(&rig.verify().await, CASE)["authority"], "ledger");
    let text = std::fs::read_to_string(&rig.ledger).expect("ledger");
    std::fs::write(
        &rig.ledger,
        text.replace("\"passed\":true", "\"passed\":false"),
    )
    .expect("edit");
    let verify = rig.verify().await;
    assert_eq!(verify["ok"], false);
    assert_relay(case_of(&verify, CASE), "chain does not verify");
}

// --- the signed action, read as the forum reads it ------------------------------

#[tokio::test]
async fn an_action_the_forum_cannot_read_is_refused() {
    let request = proposal(CASE, "content", IRI, None);
    for (what, content) in [
        ("outcome, no action", r#"{"outcome":"promote"}"#.to_owned()),
        (
            "action is a number",
            r#"{"action":7,"outcome":"promote"}"#.to_owned(),
        ),
        (
            "two actions",
            format!(r#"{{"action":"reject","action":"promote","iri":"{IRI}"}}"#),
        ),
        (
            "promote names no subject",
            r#"{"action":"promote"}"#.to_owned(),
        ),
        (
            "upper case",
            format!(r#"{{"action":"Promote","iri":"{IRI}"}}"#),
        ),
    ] {
        let event = sign(
            &human(),
            31403,
            now() - 60,
            &[tag(&["d", CASE]), tag(&["e", id(&request)])],
            &content,
        );
        let rig = Rig::human();
        let (status, reply) = rig.post(body(CASE, "promote", &event, None)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{what}: {reply}");
        assert_eq!(rig.rows().len(), 0, "{what}");
    }
}

// --- 3. late decisions ----------------------------------------------------------

#[tokio::test]
async fn a_late_decision_is_recorded_and_the_expiry_stands() {
    let deadline = now() - 600;
    let request = proposal(CASE, "content", IRI, Some(&json!(deadline)));
    for (at, late) in [(deadline, false), (deadline + 1, true)] {
        let rig = Rig::human();
        rig.created(expiry(CASE, &request)).await;
        let expired = &rig.rows()[0].1;
        assert_eq!(expired["proposal"]["stale_after"], deadline, "{expired}");
        let event = decide(CASE, id(&request), &promote(IRI), at);
        rig.created(body(CASE, "promote", &event, None)).await;
        let rows = rig.rows();
        assert_eq!(rows[1].1.get("replaces_expiry").is_some(), !late);
        assert_eq!(rows[1].0["passed"], !late);
        let verify = rig.verify().await;
        let row = row_of(&verify, &event);
        assert_eq!(row["in_force"], !late, "{row}");
        let case = case_of(&verify, CASE);
        if late {
            assert_eq!(row["relay_would_refuse"], "proposal_expired");
            assert!(case["outcome"].is_null(), "{case}");
            assert_eq!(case["authority"], "relay");
        } else {
            assert_eq!(case["outcome"], "promote", "{case}");
            assert_eq!(case["authority"], "ledger", "{case}");
        }
    }
}

// --- 4. bounds and spellings ------------------------------------------------------

#[tokio::test]
async fn a_case_id_has_one_spelling() {
    let rig = Rig::human();
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    rig.created(body(CASE, "promote", &event, Some(&request)))
        .await;
    for spelling in [
        CASE.to_uppercase(),
        format!("sha256:{CASE}"),
        format!("SHA256:{CASE}"),
        format!(" {CASE}"),
        format!("{CASE}\n"),
    ] {
        let past = proposal(&spelling, "content", IRI, Some(&json!(1_600_000_000)));
        let (status, reply) = rig.post(expiry(&spelling, &past)).await;
        assert!(status.is_client_error(), "{spelling:?}: {status} {reply}");
        assert_eq!(rig.rows().len(), 1, "{spelling:?}: no stray row");
    }
}

#[tokio::test]
async fn an_expiry_recorded_under_another_spelling_still_binds_the_case() {
    // A ledger from before spellings were refused.
    use loom_attest_proofgate::ChainedLedger;
    use loom_domain::{AttestationLedger, GateVerdict, Iri};
    let deadline = now() - 600;
    let request = proposal(CASE, "content", IRI, Some(&json!(deadline)));
    let rig = Rig::human();
    ChainedLedger::with_path(&rig.ledger)
        .attest(&GateVerdict {
            predicate: "governance-decision:expired".to_owned(),
            passed: false,
            detail: Some(
                json!({
                    "digest": CASE, "at": "2026-12-21T09:00:00Z", "signed": false,
                    "expired_by": "recorder", "request_event_id": id(&request),
                    "request_signed_by": pubkey(&agent()), "request_signer_checked": false,
                    "stale_after": deadline.to_string(),
                })
                .to_string(),
            ),
            subject: Some(Iri::new(format!("sha256:{}", CASE.to_uppercase()))),
        })
        .await
        .expect("an old expiry row");
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    rig.created(body(CASE, "promote", &event, None)).await;
    let verify = rig.verify().await;
    assert_eq!(
        row_of(&verify, &event)["relay_would_refuse"],
        "proposal_expired",
        "{verify}"
    );
    // The same expiry again, in the one spelling, is the row it already has: the
    // late decision did not close the case to it.
    let (status, reply) = rig.post(expiry(CASE, &request)).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["entry_id"], rig.rows()[0].0["entry_sha256"]);
}

#[tokio::test]
async fn the_case_id_is_compared_with_the_d_tag_and_not_only_the_digest() {
    // `d` is `sha256:<hex>`; the digest names the same value, the case does not.
    let d = format!("sha256:{CASE}");
    let request = proposal(&d, "content", IRI, Some(&json!(1_600_000_000)));
    let event = decide(&d, id(&request), &promote(IRI), now() - 60);
    let rig = Rig::human();
    let (status, reply) = rig.post(body(CASE, "promote", &event, None)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert!(reply["detail"]
        .as_str()
        .expect("detail")
        .contains("case_id"));
    let (status, reply) = rig.post(expiry(CASE, &request)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert!(reply["detail"]
        .as_str()
        .expect("detail")
        .contains("case_id"));
    assert_eq!(rig.rows().len(), 0);
}

/// With no request presented, the decision's own `d` tag is all that ties the
/// digest to what was signed.
#[tokio::test]
async fn a_decision_alone_is_refused_for_another_digest() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    let rig = Rig::human();
    let mut other = body(CASE, "promote", &event, None);
    other["digest"] = json!("0".repeat(64));
    let (status, reply) = rig.post(other).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert!(reply["detail"]
        .as_str()
        .expect("detail")
        .contains("digest is not the decision event's"));
    assert_eq!(rig.rows().len(), 0);
}

#[tokio::test]
async fn an_expiry_checks_the_requests_d_tag_against_the_digest_and_takes_only_one() {
    let past = json!(1_600_000_000);
    let request = proposal(CASE, "content", IRI, Some(&past));
    let rig = Rig::human();
    let mut other_digest = expiry(CASE, &request);
    other_digest["digest"] = json!("0".repeat(64));
    let (status, reply) = rig.post(other_digest).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert!(reply["detail"].as_str().expect("detail").contains("digest"));

    let two = sign(
        &agent(),
        31402,
        now() - 7_200,
        &[
            tag(&["d", CASE]),
            tag(&["level", "content"]),
            tag(&["d", "another-case"]),
        ],
        &json!({ "iri": IRI, "stale_after": past }).to_string(),
    );
    let (status, reply) = rig.post(expiry(CASE, &two)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert!(reply["detail"]
        .as_str()
        .expect("detail")
        .contains("one `d` tag"));
    assert_eq!(rig.rows().len(), 0);
}

#[tokio::test]
async fn the_callers_fields_are_bounded_and_at_is_a_date() {
    // Signers off: the route ledgers what it is sent, so this is the only check.
    let dir = tempfile::tempdir().expect("tempdir");
    let ledger = dir.path().join("ledger.jsonl");
    let env = TestEnvBuilder::new().with_ledger_path(&ledger).build();
    let good = json!({
        "case_id": "case-1", "digest": "sha256:deadbeef", "outcome": "promote",
        "signer": "human:x", "at": "2026-09-22T12:00:00.5+01:00",
    });
    for (field, value) in [
        ("at", "yesterday".to_owned()),
        ("at", "2026-09-22".to_owned()),
        ("at", String::new()),
        (
            "at",
            format!("2026-09-22T12:00:00.{}Z", "0".repeat(100_000)),
        ),
        ("case_id", "c".repeat(100_000)),
        ("digest", format!("{}deadbeef", " ".repeat(100_000))),
        ("signer", "s".repeat(100_000)),
    ] {
        let mut bad = good.clone();
        bad[field] = json!(value);
        let (status, reply) = call(env.router(), "POST", "/loom/attest", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {reply}");
        assert!(
            reply.to_string().len() < 1_000,
            "{field}: the refusal does not repeat the value"
        );
    }
    assert!(!ledger.exists(), "nothing was written");
    let (status, _) = call(env.router(), "POST", "/loom/attest", Some(good)).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn verify_answers_in_bounded_pages() {
    let rig = Rig::human();
    let mut events = Vec::new();
    for n in 0..105 {
        let case = format!("case-{n:03}");
        let event = decide(&case, &"ab".repeat(32), &promote(IRI), now() - 60);
        rig.created(body(&case, "promote", &event, None)).await;
        events.push(event);
    }
    let first = rig.verify().await;
    assert_eq!(first["length"], 105);
    assert_eq!(first["signed"].as_array().expect("signed").len(), 100);
    assert_eq!(first["cases"].as_array().expect("cases").len(), 100);
    assert_eq!(
        first["page"],
        json!({ "offset": 0, "limit": 100, "signed_total": 105, "cases_total": 105,
                "next_offset": 100 })
    );
    let (_, last) = rig.get("?offset=100").await;
    assert_eq!(last["signed"].as_array().expect("signed").len(), 5);
    assert_eq!(last["signed"][4]["event_id"], events[104]["id"]);
    assert_eq!(last["cases"][4]["case_id"], "case-104");
    assert!(last["page"]["next_offset"].is_null(), "{last}");
    let (_, one) = rig.get("?case_id=case-104").await;
    assert_eq!(one["signed"].as_array().expect("signed").len(), 1);
    assert_eq!(one["cases"][0]["case_id"], "case-104");
    assert_eq!(one["length"], 105, "the chain is whole whatever is asked");
    for bad in ["?limit=0", "?limit=201", "?limit=x"] {
        assert_eq!(rig.get(bad).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn one_case_with_many_refused_decisions_is_listed_in_part_and_counted_in_full() {
    let rig = Rig::human();
    for n in 0..60 {
        let event = decide(CASE, &"ab".repeat(32), &promote(IRI), now() - 100 + n);
        rig.created(body(CASE, "promote", &event, None)).await;
    }
    let verify = rig.verify().await;
    let case = case_of(&verify, CASE);
    assert_eq!(case["refused"].as_array().expect("refused").len(), 50);
    assert_eq!(case["refused_count"], 59, "{case}");
    assert_eq!(case["chain_length"], 1);
}

// --- 5. an expiry counts only for the request it was recorded for ------------------

/// The case's entry for the expiry that relied on `request`.
fn expiry_of<'a>(case: &'a Value, request: &Value) -> &'a Value {
    case["expiries"]
        .as_array()
        .expect("the case lists its expiries")
        .iter()
        .find(|e| e["request"] == request["id"])
        .unwrap_or_else(|| panic!("no expiry on that request: {case}"))
}

/// A request for the case that a caller made up: its own key, a past deadline.
fn made_up(case: &str) -> Value {
    sign(
        &key(0x55),
        31402,
        now() - 7_200,
        &[tag(&["d", case]), tag(&["level", "content"])],
        &json!({ "iri": IRI, "stale_after": now() - 600 }).to_string(),
    )
}

#[tokio::test]
async fn a_made_up_expiry_never_keeps_a_genuine_decision_out_of_force() {
    // No requester list, so nothing stops the caller signing its own request.
    let rig = Rig::with(&pubkey(&human()), None);
    let invented = made_up(CASE);
    rig.created(expiry(CASE, &invented)).await;
    let genuine = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&genuine), &promote(IRI), now() - 60);
    // The genuine decision arrives without the request it answers.
    rig.created(body(CASE, "promote", &event, None)).await;
    let detail = &rig.rows()[1].1;
    assert!(detail.get("replaces_expiry").is_none(), "{detail}");
    let verify = rig.verify().await;
    let row = row_of(&verify, &event);
    assert_eq!(row["in_force"], true, "{row}");
    assert!(row.get("relay_would_refuse").is_none(), "{row}");
    let case = case_of(&verify, CASE);
    assert_eq!(case["outcome"], "promote", "{case}");
    assert_relay(case, "recorded for another request");
    let noted = expiry_of(case, &invented);
    assert_eq!(noted["applies"], false, "{noted}");
    assert!(noted["reason"]
        .as_str()
        .expect("why it is left out")
        .contains("another request"));
}

#[tokio::test]
async fn an_expiry_on_the_cited_request_still_applies_to_it() {
    let expired = proposal(CASE, "content", IRI, Some(&json!(now() - 600)));
    let rig = Rig::human();
    rig.created(expiry(CASE, &expired)).await;
    let event = decide(CASE, id(&expired), &promote(IRI), now() - 60);
    rig.created(body(CASE, "promote", &event, None)).await;
    let verify = rig.verify().await;
    let row = row_of(&verify, &event);
    assert_eq!(row["relay_would_refuse"], "proposal_expired", "{row}");
    let noted = expiry_of(case_of(&verify, CASE), &expired);
    assert_eq!(noted["applies"], true, "{noted}");
    assert!(noted.get("reason").is_none(), "{noted}");
}

#[tokio::test]
async fn a_listed_requesters_other_request_expired_leaves_the_case_to_the_relay() {
    // Both requests are genuine: the older one expired and was posted again. The
    // older deadline is not applied, but only the relay knows which it holds.
    let expired = proposal(CASE, "content", IRI, Some(&json!(now() - 600)));
    let reposted = proposal(CASE, "content", IRI, Some(&json!(now() + 6_000)));
    let rig = Rig::human();
    rig.created(expiry(CASE, &expired)).await;
    let event = decide(CASE, id(&reposted), &promote(IRI), now() - 60);
    rig.created(body(CASE, "promote", &event, Some(&reposted)))
        .await;
    let verify = rig.verify().await;
    assert_eq!(row_of(&verify, &event)["in_force"], true, "{verify}");
    assert_relay(case_of(&verify, CASE), "another request");
}

#[tokio::test]
async fn an_expiry_by_a_caller_or_requester_no_longer_entitled_changes_nothing() {
    let genuine = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&genuine), &promote(IRI), now() - 60);
    let agent_only = pubkey(&agent());
    let recorded = proposal(CASE, "content", IRI, Some(&json!(now() - 600)));

    // Recorded while no list was set, over a request its caller signed itself.
    let rig = Rig::with(&pubkey(&human()), None);
    let invented = made_up(CASE);
    rig.created(expiry(CASE, &invented)).await;
    let rig = rig.restarted(Some(&agent_only), "recorder");
    rig.created(body(CASE, "promote", &event, Some(&genuine)))
        .await;
    let verify = rig.verify().await;
    let case = case_of(&verify, CASE);
    assert_eq!(case["authority"], "ledger", "{case}");
    let noted = expiry_of(case, &invented);
    assert_eq!(noted["applies"], false, "{noted}");
    assert!(noted["reason"]
        .as_str()
        .expect("why")
        .contains("not entitled"));

    // Recorded by a caller that has since been taken off the list.
    let rig = Rig::human();
    rig.created(expiry(CASE, &recorded)).await;
    let rig = rig.restarted(Some(&agent_only), "other-tool");
    rig.created(body(CASE, "promote", &event, Some(&genuine)))
        .await;
    let verify = rig.verify().await;
    let case = case_of(&verify, CASE);
    assert_eq!(case["authority"], "ledger", "{case}");
    assert!(expiry_of(case, &recorded)["reason"]
        .as_str()
        .expect("why")
        .contains("not entitled"));
    // Nor does its row stand in for one an entitled caller records.
    let late = decide(CASE, id(&recorded), &promote(IRI), now() - 50);
    rig.created(body(CASE, "promote", &late, None)).await;
    let verify = rig.verify().await;
    assert!(row_of(&verify, &late).get("proposal").is_none(), "{verify}");
}

/// After the caller is renamed its old expiry does not count, so the new name
/// can record the same one again.
#[tokio::test]
async fn a_renamed_caller_records_its_expiry_again() {
    let request = proposal(CASE, "content", IRI, Some(&json!(now() - 600)));
    let rig = Rig::human();
    rig.created(expiry(CASE, &request)).await;
    let rig = rig.restarted(Some(&requesters()), "other-tool");
    let (status, reply) = rig.post_as(OTHER_TOKEN, expiry(CASE, &request)).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    let (status, _) = rig.post_as(OTHER_TOKEN, expiry(CASE, &request)).await;
    assert_eq!(status, StatusCode::OK, "and only once");
    assert_eq!(rig.rows().len(), 2);
}

#[tokio::test]
async fn an_expiry_that_names_no_request_changes_nothing() {
    // Recorded while signers were off.
    use loom_attest_proofgate::ChainedLedger;
    use loom_domain::{AttestationLedger, GateVerdict, Iri};
    let rig = Rig::human();
    ChainedLedger::with_path(&rig.ledger)
        .attest(&GateVerdict {
            predicate: "governance-decision:expired".to_owned(),
            passed: false,
            detail: Some(json!({ "digest": CASE, "signer": "x", "at": "x" }).to_string()),
            subject: Some(Iri::new(CASE)),
        })
        .await
        .expect("an old expiry row");
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    rig.created(body(CASE, "promote", &event, Some(&request)))
        .await;
    assert!(rig.rows()[1].1.get("replaces_expiry").is_none());
    let verify = rig.verify().await;
    let case = case_of(&verify, CASE);
    assert_eq!(case["authority"], "ledger", "{case}");
    assert_eq!(case["expiries"][0]["applies"], false, "{case}");
    assert!(case["expiries"][0]["reason"]
        .as_str()
        .expect("why")
        .contains("names no request"));
}

#[tokio::test]
async fn a_made_up_expiry_does_not_stand_in_for_the_genuine_one() {
    let rig = Rig::with(&pubkey(&human()), None);
    let invented = made_up(CASE);
    rig.created(expiry(CASE, &invented)).await;
    let genuine = proposal(CASE, "content", IRI, Some(&json!(now() - 600)));
    rig.created(expiry(CASE, &genuine)).await;
    // Each of them again is the row it already has.
    for (n, request) in [&invented, &genuine].into_iter().enumerate() {
        let (status, reply) = rig.post(expiry(CASE, request)).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["entry_id"], rig.rows()[n].0["entry_sha256"]);
    }
    assert_eq!(rig.rows().len(), 2);
    let late = decide(CASE, id(&genuine), &promote(IRI), now() - 60);
    rig.created(body(CASE, "promote", &late, None)).await;
    let verify = rig.verify().await;
    assert_eq!(
        row_of(&verify, &late)["relay_would_refuse"],
        "proposal_expired",
        "{verify}"
    );
}

#[tokio::test]
async fn an_expiry_may_follow_a_decision_that_cites_nothing() {
    // The relay never held that decision, so the case is still open.
    let rig = Rig::human();
    let event = sign(
        &human(),
        31403,
        now() - 60,
        &[tag(&["d", CASE])],
        &promote(IRI).to_string(),
    );
    rig.created(body(CASE, "promote", &event, None)).await;
    let past = proposal(CASE, "content", IRI, Some(&json!(now() - 600)));
    rig.created(expiry(CASE, &past)).await;
}

// --- 6. a later delivery that brings the request ------------------------------------

#[tokio::test]
async fn a_later_delivery_with_the_cited_request_upgrades_the_decision() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(
        CASE,
        id(&request),
        &json!({"action": "approve"}),
        now() - 60,
    );
    let rig = Rig::human();
    let bare = body(CASE, "approve", &event, None);
    let (_, first) = rig.post(bare.clone()).await;
    assert_relay(case_of(&rig.verify().await, CASE), "never presented");
    let before = rig.rows();

    let full = body(CASE, "promote", &event, Some(&request));
    let (status, reply) = rig.post_as(OTHER_TOKEN, full.clone()).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["entry_id"], first["entry_id"], "the decision's row");
    assert_eq!(reply["upgrade"]["recorded"], true, "{reply}");
    assert_eq!(reply["upgrade"]["entry_id"], reply["chain_head"], "{reply}");

    // The decision's row is as it was; the upgrade is a row of its own that says
    // which decision, by which caller, and when.
    let rows = rig.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], before[0], "history is not rewritten");
    let (row, detail) = &rows[1];
    assert_eq!(row["predicate"], "governance-decision-upgrade:promote");
    assert_eq!(row["passed"], true);
    assert_eq!(row["subject"], CASE);
    assert_eq!(detail["upgrades_event"], event["id"]);
    assert_eq!(detail["upgrades_entry"], first["entry_id"]);
    assert_eq!(detail["upgraded_by"], "other-tool");
    assert_eq!(detail["proposal"]["event_id"], request["id"]);
    assert!(
        detail.get("event_id").is_none(),
        "it is not a second decision"
    );

    let verify = rig.verify().await;
    assert_eq!(verify["ok"], true);
    assert_eq!(verify["signed"].as_array().expect("signed").len(), 1);
    let signed = row_of(&verify, &event);
    assert_eq!(signed["outcome"], "promote", "{signed}");
    assert_eq!(signed["action"], "approve");
    assert_eq!(signed["adopts"], true);
    assert_eq!(signed["upgraded"]["entry_id"], reply["chain_head"]);
    assert_eq!(signed["upgraded"]["by"], "other-tool");
    assert_eq!(signed["upgraded"]["at"], row["ts"]);
    assert_eq!(case_of(&verify, CASE)["authority"], "ledger", "{verify}");

    // Either delivery again, in any order, is a plain repeat.
    for again in [&full, &bare, &full] {
        let (status, reply) = rig.post(again.clone()).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["entry_id"], first["entry_id"]);
        assert!(reply.get("upgrade").is_none(), "{reply}");
    }
    assert_eq!(rig.rows().len(), 2);
}

#[tokio::test]
async fn an_upgrade_needs_the_very_request_the_decision_cites() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    let mut forged = request.clone();
    forged["content"] = json!(json!({ "iri": "urn:ngm:class:other" }).to_string());
    let stranger = sign(
        &key(0x55),
        31402,
        now() - 7_200,
        &[tag(&["d", CASE]), tag(&["level", "content"])],
        &json!({ "iri": IRI }).to_string(),
    );
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &event, None)).await;
    for (what, other, want) in [
        (
            "another request of the case",
            &proposal(CASE, "schema", IRI, None),
            StatusCode::FORBIDDEN,
        ),
        ("edited", &forged, StatusCode::UNAUTHORIZED),
        ("another signer's", &stranger, StatusCode::FORBIDDEN),
    ] {
        let (status, reply) = rig.post(body(CASE, "promote", &event, Some(other))).await;
        assert_eq!(status, want, "{what}: {reply}");
        assert_eq!(rig.rows().len(), 1, "{what}: nothing is written");
    }
    assert_relay(case_of(&rig.verify().await, CASE), "never presented");

    // The cited request, but signed by a key that is not a listed requester.
    let event = decide(CASE, id(&stranger), &promote(IRI), now() - 60);
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &event, None)).await;
    let (status, reply) = rig
        .post(body(CASE, "promote", &event, Some(&stranger)))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["error"], "requester_not_allowed");
    assert_eq!(rig.rows().len(), 1);
}

#[tokio::test]
async fn a_later_delivery_never_lowers_what_is_recorded() {
    let late = proposal(CASE, "content", IRI, Some(&json!(now() - 600)));
    let demotion = proposal(CASE, "demotion", IRI, None);
    let plain = proposal(CASE, "content", IRI, None);
    let other = proposal(CASE, "content", "urn:ngm:class:other", None);
    for (what, request, action, finding) in [
        (
            "signed after the deadline",
            &late,
            "promote",
            Some("proposal_expired"),
        ),
        (
            "a rejection after the deadline",
            &late,
            "reject",
            Some("proposal_expired"),
        ),
        (
            "an opposite verb",
            &demotion,
            "promote",
            Some("decision_level_mismatch"),
        ),
        ("another subject", &other, "promote", Some("adopts_nothing")),
        ("a rejection adopts nothing", &plain, "reject", None),
    ] {
        let event = decide(
            CASE,
            id(request),
            &json!({ "action": action, "iri": IRI }),
            now() - 60,
        );
        let rig = Rig::human();
        rig.created(body(CASE, action, &event, None)).await;
        let before = rig.verify().await;
        let (status, reply) = rig.post(body(CASE, action, &event, Some(request))).await;
        assert_eq!(status, StatusCode::OK, "{what}: {reply}");
        assert_eq!(reply["upgrade"]["recorded"], false, "{what}: {reply}");
        assert!(reply["upgrade"]["reason"].is_string(), "{what}: {reply}");
        let after = rig.verify().await;
        // Nothing the case said is taken back ...
        for unchanged in ["outcome", "standing", "chain", "refused", "authority"] {
            assert_eq!(
                case_of(&after, CASE)[unchanged],
                case_of(&before, CASE)[unchanged],
                "{what}: {unchanged}"
            );
        }
        let Some(finding) = finding else {
            assert_eq!(rig.rows().len(), 1, "{what}");
            assert_eq!(after, before, "{what}");
            continue;
        };
        // ... and what the request showed is recorded and said, once.
        let row = row_of(&after, &event);
        assert_eq!(row["finding"]["finding"], finding, "{what}: {row}");
        assert_eq!(row["finding"]["by"], "recorder", "{what}: {row}");
        assert_eq!(row["finding"]["request"], request["id"], "{what}: {row}");
        assert_relay(case_of(&after, CASE), finding);
        let reason = case_of(&after, CASE)["reason"].as_str().expect("reason");
        assert!(!reason.contains("never presented"), "{what}: {reason}");
        let (_, again) = rig.post(body(CASE, action, &event, Some(request))).await;
        assert_eq!(again["upgrade"], reply["upgrade"], "{what}");
        let rows = rig.rows();
        assert_eq!(rows.len(), 2, "{what}");
        assert_eq!(
            reply["upgrade"]["finding_entry_id"],
            rows[1].0["entry_sha256"]
        );
        assert_eq!(rows[1].0["passed"], false, "{what}");
        assert!(rows[1].1.get("event_id").is_none(), "{what}");
    }
}

/// By the same request, the decision that supersedes this one adopts nothing.
#[tokio::test]
async fn an_upgrade_is_refused_when_another_decision_would_adopt_nothing() {
    let request = proposal(CASE, "content", IRI, None);
    let first = decide(CASE, id(&request), &promote(IRI), now() - 90);
    let second = supersede(CASE, &first, &promote("urn:ngm:class:other"), now() - 60);
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &first, None)).await;
    rig.created(body(CASE, "promote", &second, None)).await;
    let before = rig.verify().await;
    let (_, reply) = rig
        .post(body(CASE, "promote", &first, Some(&request)))
        .await;
    assert_eq!(reply["upgrade"]["recorded"], false, "{reply}");
    assert_eq!(rig.verify().await, before);
}

#[tokio::test]
async fn a_bare_repeat_may_claim_only_the_outcome_it_was_recorded_with() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &event, None)).await;
    let (status, reply) = rig.post(body(CASE, "demote", &event, None)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(rig.rows().len(), 1);
}

#[tokio::test]
async fn an_upgrade_of_one_decision_never_takes_another_out_of_force() {
    // Signed in time, then superseded by the same signer after the deadline. The
    // Loom has seen no request, so it does not know there was one.
    let deadline = now() - 600;
    let request = proposal(CASE, "content", IRI, Some(&json!(deadline)));
    let first = decide(CASE, id(&request), &promote(IRI), deadline - 10);
    let second = supersede(CASE, &first, &promote(IRI), deadline + 10);
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &first, None)).await;
    rig.created(body(CASE, "promote", &second, None)).await;
    let before = rig.verify().await;
    assert_eq!(row_of(&before, &second)["in_force"], true);
    let (status, reply) = rig
        .post(body(CASE, "promote", &first, Some(&request)))
        .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["upgrade"]["recorded"], false, "{reply}");
    assert_eq!(rig.verify().await, before);
}

#[tokio::test]
async fn a_row_that_does_not_say_what_it_cites_is_not_upgraded() {
    use loom_attest_proofgate::ChainedLedger;
    use loom_domain::{AttestationLedger, GateVerdict, Iri};
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    let rig = Rig::human();
    ChainedLedger::with_path(&rig.ledger)
        .attest(&GateVerdict {
            predicate: "governance-decision:promote".to_owned(),
            passed: true,
            detail: Some(
                json!({
                    "digest": CASE, "signer": format!("human:{}", pubkey(&human())),
                    "at": "2026-12-01T09:00:00Z", "event_id": event["id"],
                    "event_sha256": "ab".repeat(32), "event_action": "promote",
                    "event_created_at": event["created_at"],
                })
                .to_string(),
            ),
            subject: Some(Iri::new(CASE)),
        })
        .await
        .expect("an old row");
    let (status, reply) = rig
        .post(body(CASE, "promote", &event, Some(&request)))
        .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["upgrade"]["recorded"], false, "{reply}");
    assert_eq!(rig.rows().len(), 1);
}

/// Deliver every body at the same moment, each on its own task, over a ledger
/// large enough that reading it takes far longer than starting a task.
async fn deliver_together(rig: &Rig, bodies: Vec<Value>) -> Vec<(StatusCode, Value)> {
    let start = std::sync::Arc::new(tokio::sync::Barrier::new(bodies.len()));
    let mut deliveries = Vec::new();
    for body in bodies {
        let (router, start) = (rig.env.router(), std::sync::Arc::clone(&start));
        deliveries.push(tokio::spawn(async move {
            start.wait().await;
            let bearer = format!("Bearer {TOKEN}");
            let headers = [("authorization", bearer.as_str())];
            let (status, _, reply) =
                send(router, "POST", "/loom/attest", &headers, Some(body)).await;
            (status, reply)
        }));
    }
    let mut replies = Vec::new();
    for delivery in deliveries {
        replies.push(delivery.await.expect("task"));
    }
    replies
}

async fn padded(rig: &Rig) {
    use loom_attest_proofgate::ChainedLedger;
    use loom_domain::{AttestationLedger, GateVerdict};
    ChainedLedger::with_path(&rig.ledger)
        .attest(&GateVerdict {
            predicate: "padding".to_owned(),
            passed: true,
            detail: Some(json!({ "padding": "x".repeat(1_000_000) }).to_string()),
            subject: None,
        })
        .await
        .expect("a large row");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn simultaneous_deliveries_of_one_decision_leave_one_row() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    for round in 0..2 {
        let rig = Rig::human();
        padded(&rig).await;
        let bodies = vec![body(CASE, "promote", &event, Some(&request)); 6];
        let replies = deliver_together(&rig, bodies).await;
        let created = replies
            .iter()
            .filter(|(status, _)| *status == StatusCode::CREATED)
            .count();
        assert_eq!(created, 1, "round {round}: {replies:?}");
        assert_eq!(rig.rows().len(), 2, "round {round}");
        assert_eq!(rig.verify().await["ok"], true);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn simultaneous_deliveries_with_and_without_the_request_upgrade_at_most_once() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    for round in 0..2 {
        let rig = Rig::human();
        padded(&rig).await;
        // On even rounds the decision is there already, so every full delivery is
        // a candidate for the upgrade.
        if round % 2 == 0 {
            rig.created(body(CASE, "promote", &event, None)).await;
        }
        let mut bodies = vec![body(CASE, "promote", &event, Some(&request)); 4];
        bodies.extend(vec![body(CASE, "promote", &event, None); 2]);
        let replies = deliver_together(&rig, bodies).await;
        for (status, reply) in &replies {
            assert!(status.is_success(), "round {round}: {status} {reply}");
        }
        let rows = rig.rows();
        let of = |prefix: &str| {
            rows.iter()
                .filter(|(row, _)| row["predicate"].as_str().expect("text").starts_with(prefix))
                .count()
        };
        assert_eq!(of("governance-decision:"), 1, "round {round}");
        let upgrades = of("governance-decision-upgrade:");
        assert!(upgrades <= 1, "round {round}: {upgrades} upgrades");
        if round % 2 == 0 {
            assert_eq!(upgrades, 1, "round {round}");
        }
        let verify = rig.verify().await;
        assert_eq!(verify["ok"], true);
        assert_eq!(case_of(&verify, CASE)["authority"], "ledger", "{verify}");
    }
}

#[tokio::test]
async fn a_case_lists_a_bounded_number_of_expiries() {
    let rig = Rig::human();
    for n in 0..51 {
        let request = proposal(CASE, "content", IRI, Some(&json!(now() - 1_000 - n)));
        rig.created(expiry(CASE, &request)).await;
    }
    let cited = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&cited), &promote(IRI), now() - 60);
    rig.created(body(CASE, "promote", &event, None)).await;
    let verify = rig.verify().await;
    let listed = case_of(&verify, CASE)["expiries"].as_array().expect("list");
    assert_eq!(listed.len(), 50);
}

// --- 7. `ledger` needs a list of requesters -----------------------------------------

#[tokio::test]
async fn without_a_requester_list_nothing_is_vouched_for() {
    // The approver signs a request with a second key and approves it.
    let own = made_up_request_without_deadline();
    let event = decide(CASE, id(&own), &promote(IRI), now() - 60);
    let rig = Rig::with(&pubkey(&human()), None);
    rig.created(body(CASE, "promote", &event, Some(&own))).await;
    let verify = rig.verify().await;
    let case = case_of(&verify, CASE);
    assert_relay(case, "no requester list configured");
    assert_eq!(case["outcome"], "promote", "still recorded and in force");
    assert_eq!(row_of(&verify, &event)["adopts"], true);
}

#[tokio::test]
async fn the_development_switch_vouches_whoever_signed_and_a_list_overrides_it() {
    let own = made_up_request_without_deadline();
    let event = decide(CASE, id(&own), &promote(IRI), now() - 60);
    for (list, want) in [(None, "ledger"), (Some(requesters()), "relay")] {
        let dir = tempfile::tempdir().expect("tempdir");
        let ledger = dir.path().join("ledger.jsonl");
        // Recorded by a node without a list, read by one with the switch on.
        let unlisted = Security {
            attest_signers: Some(SignerRoster::parse(&pubkey(&human())).expect("roster")),
            ..Security::default()
        };
        let env = TestEnvBuilder::new()
            .with_ledger_path(&ledger)
            .with_security(unlisted)
            .build();
        let post = body(CASE, "promote", &event, Some(&own));
        let (status, _) = call(env.router(), "POST", "/loom/attest", Some(post)).await;
        assert_eq!(status, StatusCode::CREATED);
        let switched = Security {
            insecure_dev_trust_any_requester: true,
            attest_requesters: list
                .as_deref()
                .map(|l| SignerRoster::parse(l).expect("requesters")),
            ..Security::default()
        };
        let env = TestEnvBuilder::new()
            .with_ledger_path(&ledger)
            .with_security(switched)
            .build();
        let (_, verify) = call(env.router(), "GET", "/loom/attest/verify", None).await;
        let case = case_of(&verify, CASE);
        assert_eq!(case["authority"], want, "{verify}");
        if want == "ledger" {
            // Development sign-off is visible in the answer itself.
            let reason = case["reason"].as_str().expect("a stated reason");
            assert!(
                reason.contains("LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER")
                    && reason.contains("development only"),
                "{reason}"
            );
        }
    }
}

/// `verify` and `/loom/generation` name the rule, whatever the cases say.
#[tokio::test]
async fn the_requester_rule_in_force_is_stated() {
    let list = || SignerRoster::parse(&requesters()).expect("requesters");
    let signers = || Some(SignerRoster::parse(&pubkey(&human())).expect("roster"));
    let dir = tempfile::tempdir().expect("tempdir");
    let builder = || TestEnvBuilder::new().with_ledger_path(&dir.path().join("ledger.jsonl"));
    let secured = |switch: bool, listed: bool| {
        builder()
            .with_security(Security {
                attest_signers: signers(),
                insecure_dev_trust_any_requester: switch,
                attest_requesters: listed.then(list),
                ..Security::default()
            })
            .build()
    };
    for (env, want) in [
        (secured(false, false), "unset"),
        (secured(false, true), "listed"),
        (secured(true, false), "development_any_key"),
        (secured(true, true), "listed"),
        (
            builder()
                .with_unloaded_attest_requesters(&requesters())
                .build(),
            "not_loaded",
        ),
    ] {
        let (_, verify) = call(env.router(), "GET", "/loom/attest/verify", None).await;
        assert_eq!(verify["requester_rule"], want, "{verify}");
        let (_, generation) = call(env.router(), "GET", "/loom/generation", None).await;
        assert_eq!(generation["attest"]["requester_rule"], want);
    }
    // A node with nothing of this configured answers as it always did.
    let env = builder().build();
    let (_, verify) = call(env.router(), "GET", "/loom/attest/verify", None).await;
    assert_eq!(verify, json!({ "ok": true, "length": 0 }));
}

fn made_up_request_without_deadline() -> Value {
    sign(
        &key(0x55),
        31402,
        now() - 7_200,
        &[
            tag(&["d", CASE]),
            tag(&["level", "content"]),
            tag(&["panel", "ontology-governance"]),
        ],
        &json!({ "iri": IRI }).to_string(),
    )
}

#[tokio::test]
async fn the_requester_list_is_applied_again_when_the_ledger_is_read() {
    let request = proposal(CASE, "content", IRI, None);
    let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &event, Some(&request)))
        .await;
    assert_eq!(case_of(&rig.verify().await, CASE)["authority"], "ledger");
    // The operator takes the key off the list.
    let rig = rig.restarted(Some(&pubkey(&key(0x44))), "recorder");
    assert_relay(
        case_of(&rig.verify().await, CASE),
        "not one this node loaded",
    );
    let rig = rig.restarted(None, "recorder");
    assert_relay(
        case_of(&rig.verify().await, CASE),
        "no requester list configured",
    );
    // The list is configured and was never loaded.
    let unloaded = TestEnvBuilder::new()
        .with_ledger_path(&rig.ledger)
        .with_unloaded_attest_requesters(&requesters())
        .build();
    let (_, verify) = call(unloaded.router(), "GET", "/loom/attest/verify", None).await;
    assert_relay(case_of(&verify, CASE), "not one this node loaded");
    // Listed again, the same row is vouched for again.
    let rig = rig.restarted(Some(&requesters()), "recorder");
    assert_eq!(case_of(&rig.verify().await, CASE)["authority"], "ledger");
}

// --- the reader's edges -------------------------------------------------------------

#[tokio::test]
async fn a_cited_request_is_named_by_a_full_lower_case_id() {
    for bad in ["AB".repeat(32), "ab".repeat(31), String::new()] {
        let event = decide(CASE, &bad, &promote(IRI), now() - 60);
        let rig = Rig::human();
        let (status, reply) = rig.post(body(CASE, "promote", &event, None)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}: {reply}");
        assert_eq!(rig.rows().len(), 0, "{bad:?}");
    }
}

#[tokio::test]
async fn an_expiry_the_relay_would_not_enforce_is_refused_with_the_request() {
    let level = tag(&["level", "content"]);
    let past = now() - 600;
    for (what, tags, content) in [
        (
            "only inside fields",
            vec![tag(&["d", CASE]), level],
            json!({ "fields": { "iri": IRI, "stale_after": past } }),
        ),
        (
            "without a level",
            vec![tag(&["d", CASE])],
            json!({ "iri": IRI, "stale_after": past }),
        ),
        (
            "as staleAfter, inside fields",
            vec![tag(&["d", CASE]), tag(&["level", "content"])],
            json!({ "fields": { "iri": IRI, "staleAfter": past } }),
        ),
        (
            "as staleAfter, without a level",
            vec![tag(&["d", CASE])],
            json!({ "iri": IRI, "staleAfter": past }),
        ),
    ] {
        let request = sign(&agent(), 31402, now() - 7_200, &tags, &content.to_string());
        let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
        let rig = Rig::human();
        let (status, reply) = rig
            .post(body(CASE, "promote", &event, Some(&request)))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{what}: {reply}");
        assert_eq!(rig.rows().len(), 0, "{what}");
    }
}

#[tokio::test]
async fn an_appeal_marker_cites_a_request() {
    let request = proposal(CASE, "content", IRI, None);
    let event = sign(
        &human(),
        31403,
        now() - 60,
        &[tag(&["d", CASE]), tag(&["e", id(&request), "", "appeal"])],
        &promote(IRI).to_string(),
    );
    let rig = Rig::human();
    rig.created(body(CASE, "promote", &event, Some(&request)))
        .await;
    let verify = rig.verify().await;
    assert_eq!(row_of(&verify, &event)["request"], request["id"]);
}

#[tokio::test]
async fn an_approve_is_refused_while_signers_are_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ledger = dir.path().join("ledger.jsonl");
    let env = TestEnvBuilder::new().with_ledger_path(&ledger).build();
    let (status, reply) = call(
        env.router(),
        "POST",
        "/loom/attest",
        Some(json!({
            "case_id": "case-1", "digest": "x", "outcome": "approve",
            "signer": "human:x", "at": "2026-09-22T12:00:00Z",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert!(!ledger.exists());
}

/// Dates the forum's parser reads (nostr-rust-forum `parse_rfc3339_utc`), and
/// ones it does not, posted through the route.
#[tokio::test]
async fn a_requests_deadline_may_be_spelt_as_the_forum_accepts() {
    const DEADLINE: i64 = 1_790_078_400;
    for (text, want) in [
        ("2026-09-22T12:00:00Z", Some(DEADLINE)),
        ("2026-09-22T12:00:00", None),
        ("2026-09-22 12:00:00z", Some(DEADLINE)),
        ("2026-09-22T11:59:60Z", Some(DEADLINE)),
        ("2026-09-22T12:00:00.75", None),
        ("2026-09-22T12:00:00.75Z", Some(DEADLINE)),
        ("2026-09-22T13:00:00+01:00", Some(DEADLINE)),
        ("2026-09-22T12:00:00.Z", None),
        ("2026-09-22T12:00:61Z", None),
        ("2026-09-22T12:00Z", None),
        ("2026-09-22", None),
    ] {
        let request = proposal(CASE, "content", IRI, Some(&json!(text)));
        let event = decide(CASE, id(&request), &promote(IRI), now() - 60);
        let rig = Rig::human();
        let (status, reply) = rig
            .post(body(CASE, "promote", &event, Some(&request)))
            .await;
        if let Some(want) = want {
            assert_eq!(status, StatusCode::CREATED, "{text}: {reply}");
            assert_eq!(rig.rows()[0].1["proposal"]["stale_after"], want, "{text}");
            // The expiry row keeps the text and is read back the same way.
            let rig = Rig::human();
            rig.created(expiry(CASE, &request)).await;
        } else {
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}: {reply}");
        }
    }
}
