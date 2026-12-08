//! `POST /loom/attest` and `GET /loom/attest/verify` — the governance ledger
//! route (ADR-141, sovereign-corpus contract C5).
//!
//! # What this route is for
//!
//! The corpus is promoted by a human, not by the node: a forum `31403`
//! ActionResponse is applied by agentbox as a `vault edit`, and the decision
//! itself is recorded here. The ledger is the **audit trail of who admitted
//! what**, chain-hashed so a decision cannot be quietly removed or rewritten
//! after the fact. It is not an approval mechanism — by the time a decision
//! reaches this route it has already been made and applied.
//!
//! # Why it is behind a feature
//!
//! `AttestationLedger` was a build/CI-time port: nothing on the serving path
//! wrote to it. This route puts one writer on the serving path, so it compiles
//! only with the `attest` feature (on by default) and a deployment that wants a
//! strictly read-only node can build it out entirely. The chain persists to
//! `LOOM_LEDGER_PATH` (default `data/ledger.jsonl`) beside the corpus, so it
//! survives the restart that every reload is.
//!
//! # Honesty
//!
//! `passed` on a ledger entry means *this decision admitted content into the
//! served corpus* — true for `promote` and false for `demote`, `reject` and
//! `expired`. A demotion is a change, but it is not an admission, and
//! collapsing the two would make the ledger unable to answer the only question
//! it exists to answer: what is in the corpus because someone said so.
//!
//! # Signed decisions
//!
//! By default the route ledgers what it is sent and takes the caller's word
//! for `signer`. With `LOOM_ATTEST_SIGNERS` set it instead demands the human's
//! signed kind-31403 in `decision_event`, verifies it
//! ([`super::decision_event`]), writes the signer from the verified key, and
//! records the event's id and hash in the row so the ledger can be checked
//! against the relay. The same event sent twice is answered with the row it
//! already has. See `docs/auth-and-signed-attest.md`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use loom_domain::{AttestationLedger, GateVerdict, Iri, LoomError};

use super::decision_event::{self, AttestPolicy, Claim, Refusal, VerifiedDecision};
use crate::error::ApiError;
use crate::state::AppState;

/// The outcome a human signed on the forum (contract C5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecisionOutcome {
    /// `Promote{iri}` — the page becomes `status: stable` and gains a human
    /// `verified` attestation. The only outcome that admits content.
    Promote,
    /// `Demote{iri}` — the page becomes `status: deprecated`.
    Demote,
    /// The proposal was rejected; nothing was written to the corpus.
    Reject,
    /// The proposal's `stale_after` passed unsigned and it was discarded.
    Expired,
}

impl DecisionOutcome {
    /// The wire spelling, reused as the ledger predicate's suffix.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Promote => "promote",
            Self::Demote => "demote",
            Self::Reject => "reject",
            Self::Expired => "expired",
        }
    }

    /// Whether this decision admitted content into the served corpus.
    #[must_use]
    pub fn admits(self) -> bool {
        matches!(self, Self::Promote)
    }
}

/// `POST /loom/attest` body.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AttestRequest {
    /// The governance case — the forum `31402` request this answers.
    pub case_id: String,
    /// The `PatchProposal` digest the decision was made against, so the ledger
    /// records WHAT was signed and not merely that something was.
    pub digest: String,
    /// What was decided.
    pub outcome: DecisionOutcome,
    /// The signer's actor URI (`human:<npub>`). Recorded as sent unless
    /// `LOOM_ATTEST_SIGNERS` is set, in which case it is ignored and the row's
    /// signer is `human:<hex public key>` of the verified event.
    pub signer: String,
    /// When they signed it, RFC 3339.
    pub at: String,
    /// The human's complete signed Nostr event (kind 31403). Required when
    /// `LOOM_ATTEST_SIGNERS` is set; ignored, whatever it holds, when not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_event: Option<serde_json::Value>,
}

/// `POST /loom/attest` 201 body.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AttestResponse {
    /// The appended entry's hash — its identity in the chain.
    pub entry_id: String,
    /// The chain head after the append. Equal to `entry_id` for the entry just
    /// written; quoted separately because a caller reconciling several
    /// decisions compares heads, not entries.
    pub chain_head: String,
}

/// `GET /loom/attest/verify` body.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct VerifyResponse {
    /// Whether the chain re-hashes end-to-end AND its tail matches the
    /// checkpoint (so truncation is caught, not just tampering).
    pub ok: bool,
    /// How many entries the chain holds.
    pub length: usize,
    /// The rows written from a verified decision event, in chain order, with
    /// what is needed to find that event on the relay. Absent from the JSON
    /// when the ledger holds none, so a ledger with no signed row reads
    /// exactly as it always did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signed: Vec<SignedRow>,
}

/// One signed row in [`VerifyResponse::signed`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SignedRow {
    /// The row's position in the chain.
    pub seq: u64,
    /// The row's hash, as `POST /loom/attest` returned it.
    pub entry_id: String,
    /// The governance case: the event's `d` tag.
    pub case_id: Option<String>,
    /// The decision event's id.
    pub event_id: String,
    /// SHA-256 of the event's canonical JSON (id and signature included).
    pub event_sha256: String,
    /// `human:<hex public key>` of the key that signed it.
    pub signer: String,
}

/// Record one human-signed governance decision.
pub(super) async fn attest(State(st): State<AppState>, Json(req): Json<AttestRequest>) -> Response {
    if req.case_id.trim().is_empty() || req.digest.trim().is_empty() {
        return ApiError(LoomError::BadQuery(
            "case_id and digest are required".to_owned(),
        ))
        .into_response();
    }

    let verified = match &st.attest_policy {
        AttestPolicy::Unsigned => None,
        AttestPolicy::Unloaded => return roster_not_loaded(),
        AttestPolicy::Signed(roster) => {
            let claim = Claim {
                case_id: &req.case_id,
                digest: &req.digest,
                outcome: req.outcome,
            };
            let checked = match &req.decision_event {
                Some(event) => decision_event::verify(event, roster, &claim),
                None => Err(Refusal::Malformed(
                    "decision_event is required: the complete signed kind-31403 event".to_owned(),
                )),
            };
            match checked {
                Ok(decision) => Some(decision),
                Err(refusal) => {
                    tracing::warn!(case_id = %req.case_id, %refusal, "attestation refused");
                    return refusal_response(&refusal);
                }
            }
        }
    };

    // From here to the append is one step: without the gate, two deliveries
    // of the same event would both look, both find nothing, and both append.
    let _gate = st.attest_gate.lock().await;
    if let Some(decision) = &verified {
        match existing_row(&st, &decision.event_id) {
            Ok(Some(entry_id)) => return respond(&st, StatusCode::OK, entry_id),
            Ok(None) => {}
            Err(e) => return ApiError::from(e).into_response(),
        }
    }

    let verdict = GateVerdict {
        predicate: format!("governance-decision:{}", req.outcome.as_str()),
        passed: req.outcome.admits(),
        detail: Some(match &verified {
            None => json!({ "digest": req.digest, "signer": req.signer, "at": req.at }).to_string(),
            Some(decision) => signed_detail(&req, decision),
        }),
        // The case is the subject: the ledger answers "what happened to case X",
        // and the IRI the case is about is inside the proposal the digest pins.
        subject: Some(Iri::new(req.case_id)),
    };

    match st.ledger.attest(&verdict).await {
        Ok(id) => respond(&st, StatusCode::CREATED, id.0),
        Err(e) => ApiError::from(e).into_response(),
    }
}

/// The `detail` of a row written from a verified decision: the three fields a
/// row always had, the signer now taken from the verified key, then what ties
/// the row to the event.
fn signed_detail(req: &AttestRequest, decision: &VerifiedDecision) -> String {
    json!({
        "digest": req.digest,
        "signer": format!("human:{}", decision.pubkey),
        "at": req.at,
        "event_id": decision.event_id,
        "event_sha256": decision.event_sha256,
        "event_action": decision.action,
        "event_created_at": decision.created_at,
    })
    .to_string()
}

/// The row already written for this decision event, if there is one.
fn existing_row(st: &AppState, event_id: &str) -> Result<Option<String>, LoomError> {
    Ok(st.ledger.entries()?.into_iter().find_map(|entry| {
        let detail: serde_json::Value = serde_json::from_str(entry.detail.as_deref()?).ok()?;
        (detail.get("event_id")?.as_str()? == event_id).then_some(entry.entry_sha256)
    }))
}

/// Answer with the row's id and the chain head as it stands now.
fn respond(st: &AppState, status: StatusCode, entry_id: String) -> Response {
    let chain_head = match st.ledger.head() {
        Ok(Some(head)) => head.entry_sha256,
        // An append that left no checkpoint is a broken ledger, not a partial
        // success: say so rather than answering 201 with a hole in it.
        Ok(None) => {
            return ApiError(LoomError::Attest(
                "ledger appended but wrote no chain head".to_owned(),
            ))
            .into_response()
        }
        Err(e) => return ApiError::from(e).into_response(),
    };
    (
        status,
        Json(AttestResponse {
            entry_id,
            chain_head,
        }),
    )
        .into_response()
}

/// 422 for an event that is absent or not an event, 401 for one whose id or
/// signature does not hold, 403 for a genuine one that does not authorise
/// this request.
fn refusal_response(refusal: &Refusal) -> Response {
    let (status, error) = match refusal {
        Refusal::Malformed(_) => (StatusCode::UNPROCESSABLE_ENTITY, "decision_event_malformed"),
        Refusal::Unverified(_) => (StatusCode::UNAUTHORIZED, "decision_event_unverified"),
        Refusal::NotAuthorised(_) => (StatusCode::FORBIDDEN, "decision_event_not_authorised"),
    };
    (
        status,
        Json(json!({ "error": error, "detail": refusal.to_string() })),
    )
        .into_response()
}

fn roster_not_loaded() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "error": "attest_signers_not_loaded",
            "detail": "LOOM_ATTEST_SIGNERS is set but the roster was never loaded into \
                       this node; refusing rather than ledgering an unverified decision",
        })),
    )
        .into_response()
}

/// Re-hash the whole chain, report its length and list its signed rows.
pub(super) async fn verify(State(st): State<AppState>) -> Response {
    let ok = match st.ledger.verify_chain().await {
        Ok(ok) => ok,
        Err(e) => return ApiError::from(e).into_response(),
    };
    let entries = match st.ledger.entries() {
        Ok(entries) => entries,
        Err(e) => return ApiError::from(e).into_response(),
    };
    let signed = entries
        .iter()
        .filter_map(|entry| {
            let detail: serde_json::Value = serde_json::from_str(entry.detail.as_deref()?).ok()?;
            let field = |name: &str| Some(detail.get(name)?.as_str()?.to_owned());
            Some(SignedRow {
                seq: entry.seq,
                entry_id: entry.entry_sha256.clone(),
                case_id: entry.subject.clone(),
                event_id: field("event_id")?,
                event_sha256: field("event_sha256")?,
                signer: field("signer")?,
            })
        })
        .collect();
    Json(VerifyResponse {
        ok,
        length: entries.len(),
        signed,
    })
    .into_response()
}
