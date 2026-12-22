//! `POST /loom/attest` and `GET /loom/attest/verify` — the governance ledger
//! route (ADR-141, sovereign-corpus contract C5).
//!
//! # What this route is for
//!
//! The corpus is promoted by a human, not by the node: a forum `31403`
//! ActionResponse is applied outside this node as a corpus edit, and the decision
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
//!
//! # Expiry with signers on
//!
//! Nobody signs an expiry. With signers on, an `expired` outcome without a
//! `decision_event` is **refused** (422), as it was before 2026-12-20, unless
//! every one of these holds:
//!
//! - `LOOM_ATTEST_EXPIRY_CALLERS` is set (unset: refused as before);
//! - caller tokens are on, and the authenticated caller is named in it
//!   (tokens off: 403 `expiry_needs_caller_authentication`; another caller:
//!   403 `expiry_caller_not_allowed`);
//! - the request carries the case's complete signed kind-31402 request in
//!   `request_event`, whose `d` tag is the case and whose content's
//!   `stale_after` the service can read (the Loom keeps no record of cases;
//!   this is how it knows the case exists and when it expires);
//! - that `stale_after` has passed by this service's own clock (409
//!   `expiry_not_due`).
//!
//! - with `LOOM_ATTEST_REQUESTERS` set, the key that signed that request is
//!   one of its keys (else 403 `expiry_requester_not_allowed`; set but never
//!   loaded: 503 `attest_requesters_not_loaded`). Unset, the signer is not
//!   checked at all.
//!
//! # What an expiry row attests
//!
//! That a named, authenticated caller presented a syntactically valid signed
//! kind-31402 request, for this case id, whose stated `stale_after` had passed
//! by this service's clock. **Nothing about who signed the request**: the Loom
//! has no proposer roster and cannot see the relay, so without
//! `LOOM_ATTEST_REQUESTERS` any key can sign a request for any case and any
//! deadline, and the expiry is the caller's word. The row's `request_event_id`
//! identifies the event that was presented, not its author's standing;
//! `request_signed_by` is the key that signed it, and `request_signer_checked`
//! says whether that key was matched against `LOOM_ATTEST_REQUESTERS`. No read
//! path in this service (`GET /loom/attest/verify`, `/health`, the MCP tools)
//! presents an expiry row as a requester's identity or as provenance: `verify`
//! lists only signed rows, and the rest never read the ledger.
//!
//! An admitted expiry is ledgered as an *unsigned* row that admits nothing: `passed` is
//! false, it carries no `event_id` (so it is not in `GET /loom/attest/verify`'s
//! `signed` list and satisfies no check that needs a signed decision), it names
//! the caller that recorded it and the request it relied on, and it writes
//! nothing but itself. An expiry for a case that already has a signed row is
//! refused (409 `expiry_refused_signed_case`).
//!
//! A human's signed decision is never pre-empted by an unsigned event: a valid
//! signed decision for a case with an expiry row is ledgered, and its row names
//! the expiry it replaces (`replaces_expiry`). The case's outcome is the signed
//! decision; the expiry row stays in the append-only chain as history.
//!
//! # Two signed decisions for one case
//!
//! Each valid signed decision is ledgered, including a second one that
//! contradicts the first (promote, then reject: both 201). The ledger is an
//! append-only history and its row order is **arrival** order, which is not
//! decision order: an older decision can be ledgered late. The only
//! de-duplication is the same event id twice (200, the row it already has).
//!
//! Which decision stands is not "the last row". `GET /loom/attest/verify`
//! applies the forum relay's admission rules to the signed rows, as far as the
//! Loom can (nostr-rust-forum 6cb84b88): a case's first first-order decision is
//! the root, only a `supersedes`-marked successor changes it, and the decision
//! in force is the head of that chain, flagged `in_force` and summarised under
//! `cases` with who is the authority for the answer (`ledger` or `relay`). A
//! decision the relay would refuse is ledgered but never in force. Nothing else
//! in the service reads the ledger. See `docs/auth-and-signed-attest.md`.
//!
//! An `expired` request that does carry an event is still judged as before: no
//! signed action stands for an expiry, so it is refused (403).

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use serde_json::json;

use loom_domain::{AttestationLedger, GateVerdict, Iri, LoomError};

use super::decision_event::{self, AttestPolicy, CaseRequest, Claim, Refusal, VerifiedDecision};
use crate::access::{Caller, CallerPolicy, ExpiryCallers};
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
    /// The case's complete signed kind-31402 request, whose `PatchProposal`
    /// content carries `stale_after`. Read only for an unsigned `expired`
    /// outcome while `LOOM_ATTEST_SIGNERS` is set: it is how the Loom, which
    /// keeps no record of cases, knows the case exists and when it expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_event: Option<serde_json::Value>,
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
    /// what is needed to find that event on the relay. Chain order is arrival
    /// order, **not** decision order: read [`cases`](Self::cases) or each row's
    /// `in_force` for which decision stands. Absent from the JSON when the
    /// ledger holds none, so a ledger with no signed row reads exactly as it
    /// always did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signed: Vec<SignedRow>,
    /// Per governance case, the decision in force (the head of the case's
    /// supersession chain), the decisions the relay would refuse, and who is
    /// the authority for the answer. Absent when the ledger holds no signed
    /// row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<CaseStanding>,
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
    /// What the row records: `promote`, `demote` or `reject`.
    pub outcome: String,
    /// The event's own `created_at` (Unix seconds), the clock the relay orders
    /// decisions by. `None` only for a row that did not record it.
    pub event_created_at: Option<u64>,
    /// The decision event this one supersedes: the id in its `supersedes`-marked
    /// `e` tag. Absent for a first-order decision. A row written before the Loom
    /// recorded the marker has it recovered from the signed event when the row
    /// kept one; otherwise it is absent here and the case is reported as
    /// `authority: "relay"` (see [`CaseStanding`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    /// Why the forum relay would have refused this event, judged by the Loom's
    /// own arrival order, or absent. The row is still ledgered (the ledger is a
    /// record) but it is never in force. One of `case_already_decided`,
    /// `supersession_target_missing`, `supersession_case_mismatch`,
    /// `supersession_target_already_superseded` (the relay's `blocked:`
    /// tokens) or `supersession_not_stored` (the relay answers `error: failed
    /// to save event`: a newer kind-31403 by the same signer on this case is
    /// already stored), or `decision_event_created_at_out_of_window` (the
    /// event is dated more than seven days after the moment the row was
    /// ledgered: `POST` refuses it, and `verify` applies the same bound to
    /// rows ledgered before it did). See `docs/auth-and-signed-attest.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_would_refuse: Option<String>,
    /// Whether this row is the head of its case's supersession chain: the
    /// decision the Loom reports in force. Never true for a row the relay would
    /// refuse. It used to mean "the signer's newest event".
    pub in_force: bool,
}

/// One decision of a case, in [`CaseStanding::standing`], [`CaseStanding::chain`]
/// or [`CaseStanding::refused`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StandingDecision {
    /// `human:<hex public key>`.
    pub signer: String,
    /// What the decision records.
    pub outcome: String,
    /// The decision event's id.
    pub event_id: String,
    /// The decision event's `created_at`.
    pub event_created_at: Option<u64>,
    /// The ledger row's hash.
    pub entry_id: String,
    /// The ledger row's position in the chain.
    pub seq: u64,
    /// The decision this one supersedes, if it is a supersession.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    /// Why the relay would have refused it, for an entry of
    /// [`CaseStanding::refused`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_would_refuse: Option<String>,
}

/// What `GET /loom/attest/verify` says is in force for one governance case.
///
/// The rule is the forum relay's, as far as the Loom can apply it (nostr-rust-
/// forum 6cb84b88; `docs/auth-and-signed-attest.md`): the case's first
/// first-order decision, in the Loom's arrival order, is the root; only a
/// `supersedes`-marked successor changes it, at most once per decision; the
/// outcome in force is the head of that chain. A later first-order decision, a
/// second successor, or a supersession of an event the ledger does not hold is
/// ledgered but marked ([`SignedRow::relay_would_refuse`]) and never in force.
/// The Loom has no roles and sees only its own arrival order, so
/// [`authority`](Self::authority) says whether the answer is its own or the
/// relay's to give. A case holding a row written before the Loom recorded
/// `event_supersedes`, whose signed event the row did not keep, names no
/// outcome: the relay is the authority.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CaseStanding {
    /// The governance case.
    pub case_id: String,
    /// The decision in force: the head of the chain, as a one-element list
    /// (it used to hold one entry per signer). Empty when no
    /// first-order decision for the case is in the ledger.
    pub standing: Vec<StandingDecision>,
    /// Always `false`. It used to mean that signers' newest
    /// events disagreed, which is how a higher-rank supersession read. Kept so
    /// that consumers keep parsing; read [`authority`](Self::authority).
    pub conflicting: bool,
    /// The outcome of the head of the chain; `null` when the ledger holds no
    /// first-order decision the relay would accept for the case.
    pub outcome: Option<String>,
    /// The case's decisions the relay would accept, root first, head last.
    #[serde(default)]
    pub chain: Vec<StandingDecision>,
    /// The case's ledgered decisions the relay would refuse, in arrival order.
    #[serde(default)]
    pub refused: Vec<StandingDecision>,
    /// Who can say this outcome is the one in force: `ledger` when everything
    /// it rests on is something the Loom checked (a chain of one signer's own
    /// decisions, and nothing refused), `relay` otherwise.
    #[serde(default)]
    pub authority: String,
    /// Why [`authority`](Self::authority) is `relay`; absent when it is
    /// `ledger`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The relay's `blocked: case_already_decided` (`governance.rs:1566`).
const CASE_ALREADY_DECIDED: &str = "case_already_decided";
/// `blocked: supersession_target_missing` (`governance.rs:1466`).
const SUPERSESSION_TARGET_MISSING: &str = "supersession_target_missing";
/// `blocked: supersession_case_mismatch` (`governance.rs:1470`).
const SUPERSESSION_CASE_MISMATCH: &str = "supersession_case_mismatch";
/// `blocked: supersession_target_already_superseded` (`governance.rs:1477`).
const SUPERSESSION_TARGET_ALREADY_SUPERSEDED: &str = "supersession_target_already_superseded";
/// The relay's `error: failed to save event` for a supersession whose signer
/// already has a newer kind-31403 stored on the case (`storage.rs:38-47`,
/// `supersession_gate.rs:259-271`).
const SUPERSESSION_NOT_STORED: &str = "supersession_not_stored";
/// The refusal `POST` answers with (422) for an event dated more than seven
/// days ahead, applied at read time to a row ledgered before `POST` checked it
/// ([`decision_event::check_created_at`]).
const OUT_OF_WINDOW: &str = "decision_event_created_at_out_of_window";

/// What `verify` knows about a signed row beyond what the response shows.
#[derive(Clone, Copy, Debug)]
struct RowFacts {
    /// When the Loom ledgered the row: the entry's `ts`, Unix seconds.
    ledgered_at: u64,
    /// The row was written before the Loom recorded `event_supersedes` and the
    /// ledger kept nothing from which to recover it, so whether it is a
    /// first-order decision or a supersession is unknown.
    unreadable: bool,
}

impl RowFacts {
    /// The event is dated beyond the seven-day bound counted from the moment
    /// the row was ledgered, so the relay can never have accepted it.
    fn out_of_window(self, row: &SignedRow) -> bool {
        row.event_created_at
            .is_some_and(|at| !decision_event::created_at_in_window(at, self.ledgered_at))
    }
}

/// Whether `candidate` would replace `held` under the relay's rule for one
/// `(kind, signer key, d)`: greater `created_at`, then the lowest event id
/// (`ADDRESSABLE_INSERT_SQL`, `storage.rs:38-47`).
fn replaces(candidate: &SignedRow, held: &SignedRow) -> bool {
    match candidate.event_created_at.cmp(&held.event_created_at) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => candidate.event_id < held.event_id,
    }
}

fn decision_of(row: &SignedRow) -> StandingDecision {
    StandingDecision {
        signer: row.signer.clone(),
        outcome: row.outcome.clone(),
        event_id: row.event_id.clone(),
        event_created_at: row.event_created_at,
        entry_id: row.entry_id.clone(),
        seq: row.seq,
        supersedes: row.supersedes.clone(),
        relay_would_refuse: row.relay_would_refuse.clone(),
    }
}

/// Apply the relay's admission rules to the signed rows in the Loom's arrival
/// order, mark each row the relay would refuse, mark the head of each case's
/// chain `in_force`, and summarise each case.
///
/// The order of the checks is the relay's: for a supersession, the target must
/// be held, belong to the case, have no other successor
/// (`governance.rs:1524-1555`), and then be stored (a newer kind-31403 by the
/// same signer on the case blocks it); for a first-order decision, the case
/// must not be decided (`governance.rs:1656-1700`). What it cannot check is
/// in the case's `reason`.
fn standing_by_case(rows: &mut [SignedRow], facts: &[RowFacts]) -> Vec<CaseStanding> {
    let (successor, arrived_late) = mark_refusals(rows, facts);
    summarise_cases(rows, facts, &successor, &arrived_late)
}

/// Each accepted decision's successor (event id -> row index) and, per case,
/// the supersessions that arrived before their target.
type Successors = std::collections::HashMap<String, usize>;
type ArrivedLate = std::collections::BTreeMap<String, Vec<String>>;

/// Set [`SignedRow::relay_would_refuse`] on every row the relay would refuse.
fn mark_refusals(rows: &mut [SignedRow], facts: &[RowFacts]) -> (Successors, ArrivedLate) {
    use std::collections::{BTreeMap, HashMap, HashSet};

    // Event id -> index, for every row, to tell a missing target from one that
    // arrived later.
    let arrival: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.event_id.clone(), i))
        .collect();
    // What the relay would hold after the rows so far.
    let mut held: HashMap<String, usize> = HashMap::new();
    let mut successor: HashMap<String, usize> = HashMap::new();
    let mut decided: HashSet<String> = HashSet::new();
    let mut stored: HashMap<(String, String), usize> = HashMap::new();
    // Rows whose refusal depends on the order of arrival at the Loom.
    let mut arrived_late: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for i in 0..rows.len() {
        let Some(case) = rows[i].case_id.clone() else {
            continue;
        };
        // The date bound comes first and needs no other row: an event dated
        // beyond it was refused by every relay clock, so it is never held, never
        // decides the case and is never a supersession target.
        if facts[i].out_of_window(&rows[i]) {
            rows[i].relay_would_refuse = Some(OUT_OF_WINDOW.to_owned());
            continue;
        }
        let refusal = match rows[i].supersedes.clone() {
            None => decided.contains(&case).then_some(CASE_ALREADY_DECIDED),
            Some(target) => match held.get(&target) {
                None => {
                    if arrival.get(&target).is_some_and(|&later| later > i) {
                        arrived_late
                            .entry(case.clone())
                            .or_default()
                            .push(rows[i].event_id.clone());
                    }
                    Some(SUPERSESSION_TARGET_MISSING)
                }
                Some(&t) if rows[t].case_id.as_deref() != Some(case.as_str()) => {
                    Some(SUPERSESSION_CASE_MISMATCH)
                }
                Some(_) if successor.contains_key(&target) => {
                    Some(SUPERSESSION_TARGET_ALREADY_SUPERSEDED)
                }
                Some(_) => stored
                    .get(&(case.clone(), rows[i].signer.clone()))
                    .filter(|&&h| !replaces(&rows[i], &rows[h]))
                    .map(|_| SUPERSESSION_NOT_STORED),
            },
        };
        if let Some(reason) = refusal {
            rows[i].relay_would_refuse = Some(reason.to_owned());
            continue;
        }
        held.insert(rows[i].event_id.clone(), i);
        match rows[i].supersedes.clone() {
            None => {
                decided.insert(case.clone());
            }
            Some(target) => {
                successor.insert(target, i);
            }
        }
        stored.insert((case, rows[i].signer.clone()), i);
    }
    (successor, arrived_late)
}

/// Why the relay, not the ledger, is the authority for a case: empty when the
/// ledger can vouch for the answer. `by_order` counts the refusals that rest on
/// the Loom's arrival order; `late_arrivals` the supersessions that arrived
/// before their target.
fn authority_reasons(
    rows: &[SignedRow],
    chain: &[usize],
    refused: &[usize],
    by_order: usize,
    late_arrivals: usize,
) -> Vec<String> {
    let mut reasons: Vec<String> = Vec::new();
    if chain.is_empty() {
        reasons.push(
            "the ledger holds no first-order decision for this case that the relay would \
             accept, so the Loom names no outcome"
                .to_owned(),
        );
    }
    if chain
        .windows(2)
        .any(|pair| rows[pair[0]].signer != rows[pair[1]].signer)
    {
        reasons.push(
            "superseded by a different signer; the Loom cannot check roles (the relay \
             accepts a supersession by another signer only from a strictly higher governance \
             role)"
                .to_owned(),
        );
    }
    if by_order > 0 {
        reasons.push(format!(
            "the ledger holds {by_order} event(s) the relay would refuse, judged in the \
             Loom's own arrival order, which need not be the relay's"
        ));
    }
    if refused
        .iter()
        .any(|&i| rows[i].relay_would_refuse.as_deref() == Some(CASE_ALREADY_DECIDED))
    {
        reasons.push(
            "a later first-order decision is recorded for this case, which the relay refuses \
             unless an appeal reopened the case; the Loom cannot see appeals, so the case may \
             not be settled"
                .to_owned(),
        );
    }
    if late_arrivals > 0 {
        reasons.push(format!(
            "{late_arrivals} supersession(s) arrived at the Loom before the event they \
             supersede; the relay may have received them in the other order"
        ));
    }
    reasons
}

/// A case whose old rows cannot be read: no outcome, nothing in force, and the
/// relay is the authority. Only a refusal for the row's date, which does not
/// depend on the rows around it, survives.
fn unreadable_case(
    rows: &mut [SignedRow],
    case_id: String,
    indexes: &[usize],
    decisions: usize,
    unreadable: usize,
) -> CaseStanding {
    for &i in indexes {
        if rows[i].relay_would_refuse.as_deref() != Some(OUT_OF_WINDOW) {
            rows[i].relay_would_refuse = None;
        }
        rows[i].in_force = false;
    }
    CaseStanding {
        case_id,
        standing: Vec::new(),
        conflicting: false,
        outcome: None,
        chain: Vec::new(),
        refused: indexes
            .iter()
            .filter(|&&i| rows[i].relay_would_refuse.is_some())
            .map(|&i| decision_of(&rows[i]))
            .collect(),
        authority: "relay".to_owned(),
        reason: Some(format!(
            "recorded before this version: the relay is the authority. {unreadable} of this \
             case's {decisions} decisions were ledgered before the Loom recorded whether a \
             decision supersedes another, and the ledger kept no signed event to recover it \
             from, so it cannot tell a supersession from a second first-order decision and \
             names no outcome"
        )),
    }
}

/// Follow each case's chain from its root to its head, mark the head
/// `in_force` and say who can vouch for the result.
fn summarise_cases(
    rows: &mut [SignedRow],
    facts: &[RowFacts],
    successor: &Successors,
    arrived_late: &ArrivedLate,
) -> Vec<CaseStanding> {
    use std::collections::BTreeMap;
    let mut by_case: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        if let Some(case) = &row.case_id {
            by_case.entry(case.clone()).or_default().push(i);
        }
    }

    let mut standings = Vec::new();
    for (case_id, indexes) in by_case {
        let refused: Vec<usize> = indexes
            .iter()
            .copied()
            .filter(|&i| rows[i].relay_would_refuse.is_some())
            .collect();
        // Refused for its date: a fact about the clock, not about arrival order.
        let by_order = refused
            .iter()
            .filter(|&&i| rows[i].relay_would_refuse.as_deref() != Some(OUT_OF_WINDOW))
            .count();
        let root = indexes
            .iter()
            .copied()
            .find(|&i| rows[i].relay_would_refuse.is_none() && rows[i].supersedes.is_none());
        // A row the ledger cannot read is a problem only where something else
        // in the case depends on it: a lone one is read as the decision it
        // says it is.
        let live: Vec<usize> = indexes
            .iter()
            .copied()
            .filter(|&i| rows[i].relay_would_refuse.as_deref() != Some(OUT_OF_WINDOW))
            .collect();
        let unreadable = live.iter().filter(|&&i| facts[i].unreadable).count();
        if unreadable > 0 && live.len() > 1 {
            standings.push(unreadable_case(
                rows,
                case_id,
                &indexes,
                live.len(),
                unreadable,
            ));
            continue;
        }
        let mut chain: Vec<usize> = root.into_iter().collect();
        while let Some(&tail) = chain.last() {
            match successor.get(&rows[tail].event_id) {
                Some(&next) => chain.push(next),
                None => break,
            }
        }

        let reasons = authority_reasons(
            rows,
            &chain,
            &refused,
            by_order,
            arrived_late.get(&case_id).map_or(0, Vec::len),
        );

        if let Some(&head) = chain.last() {
            rows[head].in_force = true;
        }
        let standing = chain
            .last()
            .map(|&h| decision_of(&rows[h]))
            .into_iter()
            .collect();
        standings.push(CaseStanding {
            case_id,
            standing,
            conflicting: false,
            outcome: chain.last().map(|&h| rows[h].outcome.clone()),
            chain: chain.iter().map(|&i| decision_of(&rows[i])).collect(),
            refused: refused.iter().map(|&i| decision_of(&rows[i])).collect(),
            authority: if reasons.is_empty() {
                "ledger"
            } else {
                "relay"
            }
            .to_owned(),
            reason: (!reasons.is_empty()).then(|| reasons.join("; ")),
        });
    }
    standings
}

/// Record one human-signed governance decision.
pub(super) async fn attest(
    State(st): State<AppState>,
    caller: Option<Extension<Caller>>,
    Json(req): Json<AttestRequest>,
) -> Response {
    if req.case_id.trim().is_empty() || req.digest.trim().is_empty() {
        return ApiError(LoomError::BadQuery(
            "case_id and digest are required".to_owned(),
        ))
        .into_response();
    }

    // With signers on, an expiry that carries no decision event is the one
    // unsigned row the route can accept, and only when
    // LOOM_ATTEST_EXPIRY_CALLERS is set. Unset, it takes the signed path below
    // and is refused there for want of an event, as before expiries were accepted.
    let unsigned_expiry = match (&st.attest_policy, &st.expiry_callers) {
        (AttestPolicy::Signed(_), Some(allowed))
            if req.outcome == DecisionOutcome::Expired && req.decision_event.is_none() =>
        {
            match admit_expiry(&st, allowed, caller.as_ref().map(|c| &c.0), &req) {
                Ok(admitted) => Some(admitted),
                Err(response) => return *response,
            }
        }
        _ => None,
    };

    let verified = match &st.attest_policy {
        AttestPolicy::Unsigned => None,
        AttestPolicy::Unloaded => return roster_not_loaded(),
        AttestPolicy::Signed(_) if unsigned_expiry.is_some() => None,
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
    if let Some(response) = repeat_or_stale(&st, &req.case_id, verified.as_ref()) {
        return response;
    }

    // A signed decision for a case with an expiry row REPLACES the expiry: it
    // is ledgered, and names the row it replaces. An unsigned event never
    // pre-empts a human's signed decision.
    let mut replaces_expiry: Option<String> = None;
    if matches!(st.attest_policy, AttestPolicy::Signed(_)) {
        match case_history(&st, &req.case_id) {
            Ok(history) => {
                if unsigned_expiry.is_some() {
                    if history.signed {
                        return conflict(
                            "expiry_refused_signed_case",
                            "this case already has a signed decision; an expiry cannot follow it",
                        );
                    }
                    if let Some(entry_id) = history.expired {
                        // The same expiry twice is one row.
                        return respond(&st, StatusCode::OK, entry_id);
                    }
                } else if verified.is_some() {
                    replaces_expiry = history.expired;
                }
            }
            Err(e) => return ApiError::from(e).into_response(),
        }
    }

    let verdict = GateVerdict {
        predicate: format!("governance-decision:{}", req.outcome.as_str()),
        passed: req.outcome.admits(),
        detail: Some(match (&verified, &unsigned_expiry) {
            // An unsigned expiry names no signer: nobody signed it, and the
            // caller's word for one must not read as an attribution. It names
            // who recorded it and the signed request whose deadline it relied on.
            (None, Some(expiry)) => json!({
                "digest": req.digest,
                "at": req.at,
                "signed": false,
                "expired_by": expiry.caller,
                "request_event_id": expiry.request.event_id,
                "request_signed_by": expiry.request.pubkey,
                "request_signer_checked": expiry.request_signer_checked,
                "stale_after": expiry.request.stale_after,
            })
            .to_string(),
            (None, None) => {
                json!({ "digest": req.digest, "signer": req.signer, "at": req.at }).to_string()
            }
            (Some(decision), _) => signed_detail(&req, decision, replaces_expiry.as_deref()),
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

/// An unsigned expiry that passed every check in [`admit_expiry`].
struct AdmittedExpiry {
    /// The authenticated caller that recorded it.
    caller: String,
    /// The case's signed request, whose deadline has passed.
    request: CaseRequest,
    /// Whether the request's signer was matched against
    /// `LOOM_ATTEST_REQUESTERS`.
    request_signer_checked: bool,
}

/// Decide whether an unsigned expiry may be recorded, or the response that
/// refuses it. In order: caller tokens are on; the authenticated caller is
/// named in `LOOM_ATTEST_EXPIRY_CALLERS`; the request carries the case's
/// signed kind-31402 request (the Loom keeps no record of cases, so this is
/// how it knows the case exists and when it expires); that request was signed
/// by a key in `LOOM_ATTEST_REQUESTERS`, when that is set; and its
/// `stale_after` has passed by this service's clock.
fn admit_expiry(
    st: &AppState,
    allowed: &ExpiryCallers,
    caller: Option<&Caller>,
    req: &AttestRequest,
) -> Result<AdmittedExpiry, Box<Response>> {
    let refuse = |status: StatusCode, error: &str, detail: &str| {
        tracing::warn!(case_id = %req.case_id, error, "unsigned expiry refused");
        Err(Box::new(
            (status, Json(json!({ "error": error, "detail": detail }))).into_response(),
        ))
    };
    let (CallerPolicy::Required(_), Some(caller)) = (&st.callers, caller) else {
        return refuse(
            StatusCode::FORBIDDEN,
            "expiry_needs_caller_authentication",
            "an unsigned expiry is recorded only for an authenticated caller; caller \
             tokens (LOOM_AUTH_TOKENS_FILE) are off on this node",
        );
    };
    if !allowed.allows(&caller.name) {
        return refuse(
            StatusCode::FORBIDDEN,
            "expiry_caller_not_allowed",
            "this caller is not named in LOOM_ATTEST_EXPIRY_CALLERS",
        );
    }
    let request = match decision_event::verify_case_request(
        req.request_event.as_ref(),
        &req.case_id,
        &req.digest,
    ) {
        Ok(request) => request,
        Err(refusal) => {
            tracing::warn!(case_id = %req.case_id, %refusal, "unsigned expiry refused");
            return Err(Box::new(refusal_response(&refusal)));
        }
    };
    // The one thing about the request's signer the Loom can bind: when the
    // operator configured the keys that may sign case requests, any other key
    // is refused. Without the set the signer is unchecked and the row says so.
    let requesters_configured = st.config.attest_requesters.is_some();
    match (&st.attest_requesters, requesters_configured) {
        (Some(set), _) => {
            let listed = hex::decode(&request.pubkey)
                .ok()
                .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
                .is_some_and(|key| set.contains(&key));
            if !listed {
                return refuse(
                    StatusCode::FORBIDDEN,
                    "expiry_requester_not_allowed",
                    "the case request was not signed by a key listed in LOOM_ATTEST_REQUESTERS",
                );
            }
        }
        (None, true) => {
            return refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                "attest_requesters_not_loaded",
                "LOOM_ATTEST_REQUESTERS is set but the keys were never loaded into this node; \
                 refusing rather than ledgering an expiry whose request signer is unchecked",
            );
        }
        (None, false) => {}
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    if now <= request.stale_after_unix {
        return refuse(
            StatusCode::CONFLICT,
            "expiry_not_due",
            "the case's stale_after has not passed by this service's clock",
        );
    }
    Ok(AdmittedExpiry {
        caller: caller.name.clone(),
        request_signer_checked: st.attest_requesters.is_some(),
        request,
    })
}

/// The `detail` of a row written from a verified decision: the three fields a
/// row always had, the signer now taken from the verified key, then what ties
/// the row to the event, and, when it replaces one, the case's expiry row.
fn signed_detail(
    req: &AttestRequest,
    decision: &VerifiedDecision,
    replaces_expiry: Option<&str>,
) -> String {
    let mut detail = json!({
        "digest": req.digest,
        "signer": format!("human:{}", decision.pubkey),
        "at": req.at,
        "event_id": decision.event_id,
        "event_sha256": decision.event_sha256,
        "event_action": decision.action,
        "event_created_at": decision.created_at,
    });
    // The target on a supersession, null on a first-order decision. Either
    // way the key is present: a row without it was written before the Loom
    // recorded this, and `verify` cannot tell which kind it is.
    detail["event_supersedes"] = json!(decision.supersedes);
    // Only when there is one, so every other signed row keeps its bytes.
    if let Some(entry_id) = replaces_expiry {
        detail["replaces_expiry"] = json!(entry_id);
    }
    detail.to_string()
}

/// What the ledger already holds for one governance case.
struct CaseHistory {
    /// Some row for the case was written from a verified decision event.
    signed: bool,
    /// The entry id of the case's expiry row, if it has one.
    expired: Option<String>,
}

fn case_history(st: &AppState, case_id: &str) -> Result<CaseHistory, LoomError> {
    let mut history = CaseHistory {
        signed: false,
        expired: None,
    };
    for entry in st.ledger.entries()? {
        if entry.subject.as_deref() != Some(case_id) {
            continue;
        }
        let detail: Option<serde_json::Value> = entry
            .detail
            .as_deref()
            .and_then(|d| serde_json::from_str(d).ok());
        if detail.as_ref().is_some_and(|d| d.get("event_id").is_some()) {
            history.signed = true;
        }
        if entry.predicate == "governance-decision:expired" && history.expired.is_none() {
            history.expired = Some(entry.entry_sha256);
        }
    }
    Ok(history)
}

/// 409 for a request that contradicts what the case's ledger already holds.
fn conflict(error: &str, detail: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": error, "detail": detail })),
    )
        .into_response()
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

/// The answer for a decision event the ledger already holds (its row, 200), or
/// the 422 for a new one dated more than seven days ahead.
fn repeat_or_stale(
    st: &AppState,
    case_id: &str,
    decision: Option<&VerifiedDecision>,
) -> Option<Response> {
    let decision = decision?;
    match existing_row(st, &decision.event_id) {
        Ok(Some(entry_id)) => return Some(respond(st, StatusCode::OK, entry_id)),
        Ok(None) => {}
        Err(e) => return Some(ApiError::from(e).into_response()),
    }
    out_of_window(case_id, decision)
}

/// The 422 for a decision event dated more than seven days ahead of the clock.
fn out_of_window(case_id: &str, decision: &VerifiedDecision) -> Option<Response> {
    let refusal = decision_event::check_created_at(decision.created_at, unix_now()).err()?;
    tracing::warn!(%case_id, %refusal, "attestation refused");
    Some(refusal_response(&refusal))
}

/// This service's clock, Unix seconds.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 422 for an event that is absent, not an event or dated more than
/// seven days ahead of the clock, 401 for one whose id or
/// signature does not hold, 403 for a genuine one that does not authorise
/// this request.
fn refusal_response(refusal: &Refusal) -> Response {
    let (status, error) = match refusal {
        Refusal::Malformed(_) => (StatusCode::UNPROCESSABLE_ENTITY, "decision_event_malformed"),
        Refusal::Unverified(_) => (StatusCode::UNAUTHORIZED, "decision_event_unverified"),
        Refusal::NotAuthorised(_) => (StatusCode::FORBIDDEN, "decision_event_not_authorised"),
        Refusal::OutOfWindow(_) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "decision_event_created_at_out_of_window",
        ),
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
    let mut facts: Vec<RowFacts> = Vec::new();
    let mut signed: Vec<SignedRow> = entries
        .iter()
        .filter_map(|entry| {
            let detail: serde_json::Value = serde_json::from_str(entry.detail.as_deref()?).ok()?;
            let field = |name: &str| Some(detail.get(name)?.as_str()?.to_owned());
            let event_id = field("event_id")?;
            let event_sha256 = field("event_sha256")?;
            // `event_supersedes` is a string for a supersession and null for a
            // first-order decision. A row without the key was written before the
            // Loom recorded it: recover it from the signed event if the row kept
            // that, otherwise it is unreadable.
            let (supersedes, unreadable) = if detail.get("event_supersedes").is_some() {
                (field("event_supersedes"), false)
            } else {
                match detail.get("decision_event").and_then(|kept| {
                    decision_event::supersedes_of_kept_event(kept, &event_id, &event_sha256)
                }) {
                    Some(recovered) => (recovered, false),
                    None => (None, true),
                }
            };
            facts.push(RowFacts {
                ledgered_at: u64::try_from(entry.ts).unwrap_or(0),
                unreadable,
            });
            Some(SignedRow {
                seq: entry.seq,
                entry_id: entry.entry_sha256.clone(),
                case_id: entry.subject.clone(),
                event_id,
                event_sha256,
                signer: field("signer")?,
                outcome: entry
                    .predicate
                    .strip_prefix("governance-decision:")
                    .unwrap_or(&entry.predicate)
                    .to_owned(),
                event_created_at: detail
                    .get("event_created_at")
                    .and_then(serde_json::Value::as_u64),
                supersedes,
                relay_would_refuse: None,
                in_force: false,
            })
        })
        .collect();
    let cases = standing_by_case(&mut signed, &facts);
    Json(VerifyResponse {
        ok,
        length: entries.len(),
        signed,
        cases,
    })
    .into_response()
}
