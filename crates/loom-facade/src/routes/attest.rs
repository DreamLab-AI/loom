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
//! served corpus* — true for `promote` and false for `demote`, `reject`,
//! `approve` and `expired`. A demotion is a change, but it is not an admission,
//! and collapsing the two would make the ledger unable to answer the only
//! question it exists to answer: what is in the corpus because someone said so.
//! With signers on it is true only when the Loom also checked that the promotion
//! adopts the proposal it cites and was signed before the proposal expired.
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
//! # The proposal a decision answers
//!
//! The row also records the signed action, the kind-31402 request the event
//! cites and the subject it names. The caller may send that request, signed, in
//! `request_event`: the Loom then checks that it is the very event the decision
//! cites and records its level, subject and expiry beside the decision
//! ([`super::proposal`]). Only a decision checked that way can be reported with
//! `authority: "ledger"`, and only with `LOOM_ATTEST_REQUESTERS` set, since any
//! key can sign a request. Without the request the decision is still ledgered,
//! with `authority: "relay"` and the reason. A repeat that brings the request
//! appends a row recording it ([`Upgrade`]); it never lowers what is said.
//!
//! What an `approve` does depends on the proposal: it is recorded as `promote`
//! for a content or schema proposal, as `demote` for a demotion, and as
//! `approve` when the Loom has not seen the proposal.
//!
//! A decision signed after its proposal expired is ledgered and never in force.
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
//! lists it only as an expiry ([`ExpiryNote`]), and the rest never read the
//! ledger.
//!
//! An admitted expiry is ledgered as an *unsigned* row that admits nothing: `passed` is
//! false, it carries no `event_id` (so it is not in `GET /loom/attest/verify`'s
//! `signed` list and satisfies no check that needs a signed decision), it names
//! the caller that recorded it and the request it relied on, and it writes
//! nothing but itself. An expiry for a case that already has a signed row is
//! refused (409 `expiry_refused_signed_case`), unless that decision came too late
//! for the proposal or cites none.
//!
//! A human's signed decision is never pre-empted by an unsigned event: a valid
//! signed decision for a case with an expiry row is ledgered, and, when it was
//! signed before the proposal expired, its row names the expiry it replaces
//! (`replaces_expiry`) and the case's outcome is the signed decision. The expiry
//! row stays in the append-only chain as history. A decision signed after the
//! deadline replaces nothing: the expiry stands.
//!
//! An expiry touches only a decision that cites the very request it was recorded
//! for, and only while this node's settings still allow its caller and its
//! request's signer.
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
//! Loom can: a case's first first-order decision is
//! the root, only a `supersedes`-marked successor changes it, and the decision
//! in force is the head of that chain, flagged `in_force` and summarised under
//! `cases` with who is the authority for the answer (`ledger` or `relay`). A
//! decision the relay would refuse is ledgered but never in force. Nothing else
//! in the service reads the ledger. See `docs/auth-and-signed-attest.md`.
//!
//! An `expired` request that does carry an event is still judged as before: no
//! signed action stands for an expiry, so it is refused (403).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use serde_json::{json, Value};

use loom_attest_proofgate::LedgerEntry;
use loom_domain::{AttestationLedger, GateVerdict, Iri, LoomError};

use super::decision_event::{
    self, canonical_case_id, AttestPolicy, Claim, Refusal, RequesterPolicy, VerifiedDecision,
};
use super::proposal::{self, Proposal};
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
    /// `Approve` of a proposal the Loom has not seen, or of a level the contract
    /// does not know: what it did to the corpus is not known here. Recorded only
    /// from a signed event.
    Approve,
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
            Self::Approve => "approve",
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
    /// When they signed it, RFC 3339 with an offset (400 otherwise).
    pub at: String,
    /// The human's complete signed Nostr event (kind 31403). Required when
    /// `LOOM_ATTEST_SIGNERS` is set; ignored, whatever it holds, when not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_event: Option<serde_json::Value>,
    /// The case's complete signed kind-31402 request. Read only while
    /// `LOOM_ATTEST_SIGNERS` is set. With a decision it is optional and must be
    /// the event the decision cites: it is how the Loom, which keeps no record of
    /// cases, knows what the decision was about. For an unsigned `expired`
    /// outcome it is required: its `stale_after` says when the case expires.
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
    /// On a repeat of a decision that brings the request it cites, which the
    /// ledger did not hold: whether that was recorded. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade: Option<Upgrade>,
}

/// [`AttestResponse::upgrade`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Upgrade {
    /// Whether a row holding the request was appended.
    pub recorded: bool,
    /// That row's hash. The decision's own row is
    /// [`entry_id`](AttestResponse::entry_id), and is as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    /// Why the request was not added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The row that records what the request showed instead, when it showed that
    /// the relay refuses this decision or that it changes nothing
    /// ([`SignedRow::finding`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_entry_id: Option<String>,
}

/// `GET /loom/attest/verify` body.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct VerifyResponse {
    /// Whether the chain re-hashes end-to-end AND its tail matches the
    /// checkpoint (so truncation is caught, not just tampering).
    pub ok: bool,
    /// How many entries the chain holds.
    pub length: usize,
    /// Whose requests this node relies on, now: `listed`, `unset`, `not_loaded`,
    /// or `development_any_key` ([`RequesterPolicy::rule`]). Absent when signers are
    /// off, no rule is configured and the ledger holds no signed row, so that such
    /// a node answers as it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_rule: Option<String>,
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
    /// Which part of `signed` and `cases` this answer holds. Absent when the
    /// ledger holds no signed row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<Page>,
}

/// The part of [`VerifyResponse::signed`] and [`VerifyResponse::cases`] an answer
/// holds. One offset and one limit apply to both lists. `ok` and `length` are
/// always about the whole chain, and standing is always computed from all of it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Page {
    /// How many entries of each list were skipped.
    pub offset: usize,
    /// The most entries of each list one answer holds.
    pub limit: usize,
    /// How many signed rows there are (of the case asked for, if one was).
    pub signed_total: usize,
    /// How many cases there are (one, if one was asked for and exists).
    pub cases_total: usize,
    /// The `offset` of the next page; `null` when neither list has more.
    pub next_offset: Option<usize>,
}

/// `GET /loom/attest/verify` query.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct VerifyQuery {
    /// Page size, 1 to [`MAX_PAGE`]; [`DEFAULT_PAGE`] when absent.
    limit: Option<usize>,
    /// Entries to skip.
    offset: Option<usize>,
    /// Only this case, in any spelling of its id.
    case_id: Option<String>,
}

/// Entries of `signed` and of `cases` in one answer, when the caller names none.
pub const DEFAULT_PAGE: usize = 100;
/// The largest page a caller may ask for.
pub const MAX_PAGE: usize = 200;
/// The most decisions listed in one case's `chain` or `refused`.
pub const MAX_CASE_DECISIONS: usize = 50;
/// The longest `case_id`, `digest` or `signer` a row records, in bytes.
const MAX_FIELD_LEN: usize = 256;
/// The longest `at`, in bytes.
const MAX_AT_LEN: usize = 64;

/// One signed row in [`VerifyResponse::signed`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SignedRow {
    /// The row's position in the chain.
    pub seq: u64,
    /// The row's hash, as `POST /loom/attest` returned it.
    pub entry_id: String,
    /// The governance case: the event's `d` tag, in the one spelling of a case
    /// id ([`canonical_case_id`]).
    pub case_id: Option<String>,
    /// The decision event's id.
    pub event_id: String,
    /// SHA-256 of the event's canonical JSON (id and signature included).
    pub event_sha256: String,
    /// `human:<hex public key>` of the key that signed it.
    pub signer: String,
    /// What the decision means: `promote`, `demote` or `reject`, or `approve`
    /// when it approves a proposal the Loom has not seen or of an unknown level.
    /// Derived from the signed action, so a row that recorded an `approve` of an
    /// unseen proposal as a promotion reads `approve`.
    pub outcome: String,
    /// The word that was signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The kind-31402 request the event cites. Absent when it cites none (a
    /// supersession does not) and for a row that did not record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The subject IRI the event itself names. Always there for `promote` and
    /// `demote`, except on a row that did not record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// The request the decision answers, when the Loom has verified it: for a
    /// supersession that cites none, the one its chain began with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<Proposal>,
    /// Whether the decision adopts that proposal, by the forum's rule
    /// ([`proposal::adopts`]). Absent when the Loom has not seen the request:
    /// unknown is not `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopts: Option<bool>,
    /// The later delivery that brought the request, when the first did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgraded: Option<Upgraded>,
    /// What a later delivery's request showed against this decision. It changes
    /// neither the outcome nor `in_force`, which stay as first recorded: read the
    /// case's `reason`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding: Option<Finding>,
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
    /// already stored), `proposal_expired` (signed after the deadline of the
    /// request it answers; a supersession that rejects is exempt),
    /// `decision_level_mismatch` (a `promote` or `demote` opposite to the request
    /// it answers),
    /// `decision_cites_no_request` (a first-order decision with no `e` tag naming
    /// a request), or `decision_event_created_at_out_of_window` (the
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

impl SignedRow {
    /// The decision is judged against a proposal the Loom verified and adopts
    /// nothing, although it is not a rejection: it changes nothing.
    fn changes_nothing(&self) -> bool {
        self.adopts == Some(false) && self.action.as_deref() != Some("reject")
    }
}

/// The row that upgraded a decision ([`SignedRow::upgraded`]).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Upgraded {
    /// That row's hash.
    pub entry_id: String,
    /// When the Loom ledgered it, Unix seconds.
    pub at: i64,
    /// The caller that delivered it; `null` when caller tokens were off.
    pub by: Option<String>,
}

/// A row that records what a request, delivered after the decision that cites
/// it, showed against the decision ([`SignedRow::finding`]).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Finding {
    /// `proposal_expired` or `decision_level_mismatch` (the relay refuses the
    /// decision), or `adopts_nothing`.
    pub finding: String,
    /// The request that showed it.
    pub request: String,
    /// The row's hash.
    pub entry_id: String,
    /// When the Loom ledgered it, Unix seconds.
    pub at: i64,
    /// The caller that delivered it; `null` when caller tokens were off.
    pub by: Option<String>,
}

/// An expiry recorded for a case ([`CaseStanding::expiries`]).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExpiryNote {
    /// The expiry row's hash.
    pub entry_id: String,
    /// The kind-31402 request it was recorded for.
    pub request: Option<String>,
    /// Whether it counts for a decision of this case: only for one that cites
    /// that very request.
    pub applies: bool,
    /// Why it does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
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
/// The rule is the forum relay's, as far as the Loom can apply it
/// (`docs/auth-and-signed-attest.md`): the case's first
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
    /// first-order decision the relay would accept for the case, or when the head
    /// does not adopt the proposal it answers and does not reject it either.
    pub outcome: Option<String>,
    /// The case's decisions the relay would accept, root first, head last. At
    /// most [`MAX_CASE_DECISIONS`], the newest ones.
    #[serde(default)]
    pub chain: Vec<StandingDecision>,
    /// How many decisions the chain has.
    #[serde(default)]
    pub chain_length: usize,
    /// The case's ledgered decisions the relay would refuse, in arrival order. At
    /// most [`MAX_CASE_DECISIONS`], the first ones.
    #[serde(default)]
    pub refused: Vec<StandingDecision>,
    /// How many decisions of the case the relay would refuse.
    #[serde(default)]
    pub refused_count: usize,
    /// Who can say this outcome is the one in force. `ledger` only when the Loom
    /// itself checked the decision against its proposal: the ledger's chain
    /// verifies; the decision in force cites a signed request the Loom verified,
    /// names its subject and adopts its level, by the forum's rule; it was signed
    /// before the proposal expired; a key in `LOOM_ATTEST_REQUESTERS` signed the
    /// request; the chain is one signer's own, about that one
    /// request, and that signer did not sign the request; and nothing in the case
    /// was refused in an order only the relay knows. `relay` otherwise, a
    /// rejection included: it adopts nothing there is for the Loom to check.
    #[serde(default)]
    pub authority: String,
    /// Why [`authority`](Self::authority) is `relay`. With `ledger` it is absent,
    /// except when that rests on the development switch
    /// ([`RequesterPolicy::AnyKeyForDevelopment`]): then it says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The case's expiries, and whether each counts for its decisions. At most
    /// [`MAX_CASE_DECISIONS`], the first ones; absent when it has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expiries: Vec<ExpiryNote>,
}

/// The relay's `blocked: case_already_decided`.
const CASE_ALREADY_DECIDED: &str = "case_already_decided";
/// `blocked: supersession_target_missing`.
const SUPERSESSION_TARGET_MISSING: &str = "supersession_target_missing";
/// `blocked: supersession_case_mismatch`.
const SUPERSESSION_CASE_MISMATCH: &str = "supersession_case_mismatch";
/// `blocked: supersession_target_already_superseded`.
const SUPERSESSION_TARGET_ALREADY_SUPERSEDED: &str = "supersession_target_already_superseded";
/// The relay's `error: failed to save event` for a supersession whose signer
/// already has a newer kind-31403 stored on the case.
const SUPERSESSION_NOT_STORED: &str = "supersession_not_stored";
/// The refusal `POST` answers with (422) for an event dated more than seven
/// days ahead, applied at read time to a row ledgered before `POST` checked it
/// ([`decision_event::check_created_at`]).
const OUT_OF_WINDOW: &str = "decision_event_created_at_out_of_window";

/// `blocked: proposal_expired`.
const PROPOSAL_EXPIRED: &str = "proposal_expired";
/// `blocked: decision_cites_no_request`.
const CITES_NO_REQUEST: &str = "decision_cites_no_request";
/// `blocked: decision_level_mismatch`.
const LEVEL_MISMATCH: &str = "decision_level_mismatch";
/// [`Finding::finding`] for a decision that is no rejection and adopts nothing,
/// though the relay stores it.
const ADOPTS_NOTHING: &str = "adopts_nothing";

/// [`CaseStanding::reason`] of a case that is `ledger` only by the switch.
const DEVELOPMENT_ONLY: &str = "development only: LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER is set and \
                                no requester list is, so nobody checked whose key signed the request";

/// Whether a refusal follows from the event and its request alone, not from the order in which
/// events reached the Loom.
fn refused_for_itself(reason: Option<&str>) -> bool {
    matches!(
        reason,
        Some(OUT_OF_WINDOW | PROPOSAL_EXPIRED | CITES_NO_REQUEST | LEVEL_MISMATCH)
    )
}

/// Why the relay refuses a decision signed at `at`, given the deadline and the
/// level of the request it answers, where the Loom knows them.
fn by_request(
    at: Option<u64>,
    deadline: Option<i64>,
    level: Option<&str>,
    superseding: bool,
    action: &str,
) -> Option<&'static str> {
    let late = at
        .zip(deadline)
        .is_some_and(|(at, deadline)| proposal::is_late(at, deadline, superseding, action));
    if late {
        Some(PROPOSAL_EXPIRED)
    } else {
        proposal::opposes(action, level).then_some(LEVEL_MISMATCH)
    }
}

/// Which kind-31402 request a signed row's decision answers.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Cites {
    /// This one: the event's own citation, or, for a supersession, its chain's.
    Request(String),
    /// None: a first-order decision whose event cites no request.
    Nothing,
    /// The ledger does not say: the row was written before the Loom recorded the
    /// citation, or a supersession's target is not in the ledger.
    Unknown,
}

impl Cites {
    fn request(&self) -> Option<&str> {
        match self {
            Self::Request(id) => Some(id),
            Self::Nothing | Self::Unknown => None,
        }
    }
}

/// What `verify` knows about a signed row beyond what the response shows.
#[derive(Clone, Debug)]
struct RowFacts {
    /// When the Loom ledgered the row: the entry's `ts`, Unix seconds.
    ledgered_at: u64,
    /// The row was written before the Loom recorded `event_supersedes` and the
    /// ledger kept nothing from which to recover it, so whether it is a
    /// first-order decision or a supersession is unknown.
    unreadable: bool,
    /// The request the decision answers.
    cites: Cites,
    /// Why the relay refuses it, given the request it answers ([`by_request`]).
    refusal: Option<&'static str>,
    /// The case has an expiry that counts ([`ExpiryRule`]) and was recorded for
    /// a request other than the one the decision answers.
    expiry_elsewhere: bool,
}

impl RowFacts {
    /// The event is dated beyond the seven-day bound counted from the moment
    /// the row was ledgered, so the relay can never have accepted it.
    fn out_of_window(&self, row: &SignedRow) -> bool {
        row.event_created_at
            .is_some_and(|at| !decision_event::created_at_in_window(at, self.ledgered_at))
    }

    /// The refusal that needs no other row, if there is one. It comes first: such
    /// an event is never held, never decides the case and is never a
    /// supersession's target.
    fn refused_alone(&self, row: &SignedRow) -> Option<&'static str> {
        if self.out_of_window(row) {
            Some(OUT_OF_WINDOW)
        } else {
            (self.cites == Cites::Nothing).then_some(CITES_NO_REQUEST)
        }
    }
}

/// What the answer rests on beyond the rows themselves.
#[derive(Clone, Copy, Debug)]
struct Grounds<'a> {
    /// The ledger's chain re-hashes and matches its checkpoint.
    chain_ok: bool,
    /// Whose requests this node relies on.
    requesters: &'a RequesterPolicy,
}

/// Whether `candidate` would replace `held` under the relay's rule for one
/// `(kind, signer key, d)`: greater `created_at`, then the lowest event id
/// (NIP-01's rule for an addressable event).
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
/// The order of the checks is the relay's: a first-order decision must cite a
/// request; for a supersession, the target must be held, belong to the case and
/// have no other successor; for a first-order decision, the case must not be
/// decided; then the proposal must not have expired when the event was signed;
/// then a supersession must be storable (a newer kind-31403 by the same signer on
/// the case blocks it). What it cannot check is in the case's `reason`.
fn standing_by_case(
    rows: &mut [SignedRow],
    facts: &[RowFacts],
    grounds: Grounds<'_>,
) -> Vec<CaseStanding> {
    let (successor, arrived_late) = mark_refusals(rows, facts);
    summarise_cases(rows, facts, grounds, &successor, &arrived_late)
}

/// Each accepted decision's successor (event id -> row index) and, per case,
/// the supersessions that arrived before their target.
type Successors = HashMap<String, usize>;
type ArrivedLate = BTreeMap<String, Vec<String>>;

/// Set [`SignedRow::relay_would_refuse`] on every row the relay would refuse.
fn mark_refusals(rows: &mut [SignedRow], facts: &[RowFacts]) -> (Successors, ArrivedLate) {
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
        if let Some(reason) = facts[i].refused_alone(&rows[i]) {
            rows[i].relay_would_refuse = Some(reason.to_owned());
            continue;
        }
        let by_request = facts[i].refusal;
        let refusal = match rows[i].supersedes.clone() {
            None => decided
                .contains(&case)
                .then_some(CASE_ALREADY_DECIDED)
                .or(by_request),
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
                Some(_) => by_request.or_else(|| {
                    stored
                        .get(&(case.clone(), rows[i].signer.clone()))
                        .filter(|&&h| !replaces(&rows[i], &rows[h]))
                        .map(|_| SUPERSESSION_NOT_STORED)
                }),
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
/// ledger can vouch for the order of the case's decisions. `by_order` counts the
/// refusals that rest on the Loom's arrival order; `late_arrivals` the
/// supersessions that arrived before their target. Whether the decision in force
/// was checked against its proposal is [`proposal_reasons`].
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
    if refused
        .iter()
        .any(|&i| rows[i].relay_would_refuse.as_deref() == Some(LEVEL_MISMATCH))
    {
        reasons.push(
            "a decision opposite to its proposal is recorded for this case \
             (decision_level_mismatch); a relay older than revision 1.1 of the governance \
             contract stored such a decision and closed the case with it"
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

/// Why the Loom cannot vouch for the head of `chain` as a decision on its
/// proposal: empty when it checked the signed decision against the signed request
/// it cites and the one adopts the other.
fn proposal_reasons(
    rows: &[SignedRow],
    facts: &[RowFacts],
    grounds: Grounds<'_>,
    chain: &[usize],
) -> Vec<String> {
    let mut reasons: Vec<String> = Vec::new();
    let Some(&head) = chain.last() else {
        return reasons;
    };
    if matches!(grounds.requesters, RequesterPolicy::Unset) {
        reasons.push(
            "no requester list configured (LOOM_ATTEST_REQUESTERS), so the Loom cannot tell a \
             genuine request from one anybody signed"
                .to_owned(),
        );
    }
    let Some(proposal) = &rows[head].proposal else {
        if let Some(found) = &rows[head].finding {
            reasons.push(format!(
                "the request this decision answers was presented after it and shows `{}`; that \
                 is recorded, and the outcome is left as it was: ask the relay whether the \
                 decision stands",
                found.finding
            ));
            return reasons;
        }
        reasons.push(
            "the request this decision answers was never presented to the Loom, so what it \
             decided, about which subject and until when is not checked here"
                .to_owned(),
        );
        return reasons;
    };
    if rows[head].adopts != Some(true) {
        let action = rows[head].action.as_deref().unwrap_or("decision");
        reasons.push(if action == "reject" {
            "the decision is a rejection, which adopts nothing the Loom could check".to_owned()
        } else {
            format!(
                "the signed `{action}` does not adopt the request it cites (level {}, subject {}), \
                 so it changes nothing",
                proposal.level.as_deref().unwrap_or("unknown"),
                proposal.subject.as_deref().unwrap_or("unknown"),
            )
        });
    }
    if chain
        .iter()
        .any(|&i| facts[i].cites.request() != Some(proposal.event_id.as_str()))
    {
        reasons.push(
            "a decision in the chain cites a different request, or was ledgered before the Loom \
             recorded which one it cites"
                .to_owned(),
        );
    }
    let by = format!("human:{}", proposal.signed_by);
    if chain.iter().any(|&i| rows[i].signer == by) {
        reasons.push(
            "the key that signed the decision also signed the request; the relay refuses that \
             as self-review"
                .to_owned(),
        );
    }
    if !grounds.requesters.admits(&proposal.signed_by) {
        reasons.push(
            "the key that signed the request is not one this node loaded from \
             LOOM_ATTEST_REQUESTERS"
                .to_owned(),
        );
    }
    reasons
}

/// A case whose old rows cannot be read: no outcome, nothing in force, and the
/// relay is the authority. Only a refusal that does not depend on the rows
/// around it survives.
fn unreadable_case(
    rows: &mut [SignedRow],
    case_id: String,
    indexes: &[usize],
    decisions: usize,
    unreadable: usize,
) -> CaseStanding {
    for &i in indexes {
        if !refused_for_itself(rows[i].relay_would_refuse.as_deref()) {
            rows[i].relay_would_refuse = None;
        }
        rows[i].in_force = false;
    }
    let refused: Vec<usize> = indexes
        .iter()
        .copied()
        .filter(|&i| rows[i].relay_would_refuse.is_some())
        .collect();
    CaseStanding {
        case_id,
        standing: Vec::new(),
        conflicting: false,
        outcome: None,
        chain: Vec::new(),
        chain_length: 0,
        refused: first_decisions(rows, &refused),
        refused_count: refused.len(),
        authority: "relay".to_owned(),
        reason: Some(format!(
            "recorded before this version: the relay is the authority. {unreadable} of this \
             case's {decisions} decisions were ledgered before the Loom recorded whether a \
             decision supersedes another, and the ledger kept no signed event to recover it \
             from, so it cannot tell a supersession from a second first-order decision and \
             names no outcome"
        )),
        expiries: Vec::new(),
    }
}

/// The first [`MAX_CASE_DECISIONS`] of the rows at `indexes`.
fn first_decisions(rows: &[SignedRow], indexes: &[usize]) -> Vec<StandingDecision> {
    indexes
        .iter()
        .take(MAX_CASE_DECISIONS)
        .map(|&i| decision_of(&rows[i]))
        .collect()
}

/// [`CaseStanding::reason`]: why the case is `relay`, or that it is `ledger` only
/// by the development switch.
fn stated(reasons: &[String], grounds: Grounds<'_>) -> Option<String> {
    if !reasons.is_empty() {
        return Some(reasons.join("; "));
    }
    matches!(grounds.requesters, RequesterPolicy::AnyKeyForDevelopment)
        .then(|| DEVELOPMENT_ONLY.to_owned())
}

/// Follow each case's chain from its root to its head, mark the head
/// `in_force` and say who can vouch for the result.
fn summarise_cases(
    rows: &mut [SignedRow],
    facts: &[RowFacts],
    grounds: Grounds<'_>,
    successor: &Successors,
    arrived_late: &ArrivedLate,
) -> Vec<CaseStanding> {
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
        let by_order = refused
            .iter()
            .filter(|&&i| !refused_for_itself(rows[i].relay_would_refuse.as_deref()))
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
            .filter(|&i| !refused_for_itself(rows[i].relay_would_refuse.as_deref()))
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

        let mut reasons = authority_reasons(
            rows,
            &chain,
            &refused,
            by_order,
            arrived_late.get(&case_id).map_or(0, Vec::len),
        );

        reasons.extend(proposal_reasons(rows, facts, grounds, &chain));
        if indexes.iter().any(|&i| facts[i].expiry_elsewhere) {
            reasons.push(
                "the case has an expiry that relied on another request than a decision cites; \
                 the Loom cannot tell which request the relay's case holds"
                    .to_owned(),
            );
        }
        if !grounds.chain_ok {
            reasons.push(
                "the ledger's chain does not verify, so nothing in it can be relied on".to_owned(),
            );
        }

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
            outcome: chain
                .last()
                .filter(|&&h| !rows[h].changes_nothing())
                .map(|&h| rows[h].outcome.clone()),
            chain: first_decisions(
                rows,
                &chain[chain.len().saturating_sub(MAX_CASE_DECISIONS)..],
            ),
            chain_length: chain.len(),
            refused: first_decisions(rows, &refused),
            refused_count: refused.len(),
            authority: if reasons.is_empty() {
                "ledger"
            } else {
                "relay"
            }
            .to_owned(),
            reason: stated(&reasons, grounds),
            expiries: Vec::new(),
        });
    }
    standings
}

/// The caller's own fields: present, bounded, and `at` a date. The ledger is
/// append-only, so what gets in stays in. A refusal never repeats the value.
fn check_fields(req: &AttestRequest) -> Result<(), LoomError> {
    if req.case_id.trim().is_empty() || req.digest.trim().is_empty() {
        return Err(LoomError::BadQuery(
            "case_id and digest are required".to_owned(),
        ));
    }
    for (name, value) in [
        ("case_id", &req.case_id),
        ("digest", &req.digest),
        ("signer", &req.signer),
    ] {
        if value.len() > MAX_FIELD_LEN {
            return Err(LoomError::BadQuery(format!(
                "{name} is longer than {MAX_FIELD_LEN} bytes"
            )));
        }
    }
    if req.at.len() > MAX_AT_LEN || proposal::parse_rfc3339(&req.at).is_none() {
        return Err(LoomError::BadQuery(format!(
            "at must be an RFC 3339 date and time with an offset, at most {MAX_AT_LEN} bytes"
        )));
    }
    Ok(())
}

/// What a request asks the ledger to record, once every check that needs no
/// ledger row has passed.
enum Admitted {
    /// Signers are off: the request as sent.
    AsSent,
    /// An unsigned expiry.
    Expiry(AdmittedExpiry),
    /// A verified decision, and the request presented with it.
    Decision(Box<VerifiedDecision>, Option<Proposal>),
}

/// Every check that needs no ledger row, or the response that refuses.
fn admit(
    st: &AppState,
    caller: Option<&Caller>,
    req: &AttestRequest,
) -> Result<Admitted, Box<Response>> {
    let bad =
        |detail: &str| Box::new(ApiError(LoomError::BadQuery(detail.to_owned())).into_response());
    let roster = match &st.attest_policy {
        AttestPolicy::Unsigned if req.outcome == DecisionOutcome::Approve => {
            return Err(bad(
                "outcome `approve` is recorded only from a signed event; say what was decided: \
                 promote, demote or reject",
            ));
        }
        AttestPolicy::Unsigned => return Ok(Admitted::AsSent),
        AttestPolicy::Unloaded => return Err(Box::new(roster_not_loaded())),
        AttestPolicy::Signed(roster) => roster,
    };
    if canonical_case_id(&req.case_id) != req.case_id {
        return Err(bad(
            "case_id must be in its one spelling: no surrounding whitespace, no `sha256:` \
             prefix, and lower case when it is 64 hex characters",
        ));
    }
    // With signers on, an expiry that carries no decision event is the one
    // unsigned row the route can accept, and only when
    // LOOM_ATTEST_EXPIRY_CALLERS is set. Unset, it takes the signed path below
    // and is refused there for want of an event, as before expiries were accepted.
    if let Some(allowed) = &st.expiry_callers {
        if req.outcome == DecisionOutcome::Expired && req.decision_event.is_none() {
            return admit_expiry(st, allowed, caller, req).map(Admitted::Expiry);
        }
    }
    let claim = Claim {
        case_id: &req.case_id,
        digest: &req.digest,
    };
    let refused = |refusal: &Refusal| {
        tracing::warn!(case_id = %req.case_id, %refusal, "attestation refused");
        Box::new(refusal_response(refusal))
    };
    let event = req.decision_event.as_ref().ok_or_else(|| {
        refused(&Refusal::Malformed(
            "decision_event is required: the complete signed kind-31403 event".to_owned(),
        ))
    })?;
    let decision = decision_event::verify(event, roster, &claim).map_err(|r| refused(&r))?;
    let presented = match &req.request_event {
        None => None,
        Some(event) => {
            let mut proposal =
                decision_event::verify_case_request(event, &req.case_id, &req.digest)
                    .map_err(|r| refused(&r))?;
            proposal.signer_checked = check_requester(st, &proposal, "")?;
            Some(proposal)
        }
    };
    Ok(Admitted::Decision(Box::new(decision), presented))
}

/// Record one human-signed governance decision, or an expiry.
pub(super) async fn attest(
    State(st): State<AppState>,
    caller: Option<Extension<Caller>>,
    Json(req): Json<AttestRequest>,
) -> Response {
    if let Err(e) = check_fields(&req) {
        return ApiError(e).into_response();
    }
    let admitted = match admit(&st, caller.as_ref().map(|c| &c.0), &req) {
        Ok(admitted) => admitted,
        Err(response) => return *response,
    };

    // From here to the append is one step: without the gate, two deliveries
    // of the same event would both look, both find nothing, and both append.
    let _gate = st.attest_gate.lock().await;
    let judged = match admitted {
        Admitted::AsSent => Ok(Judged {
            passed: req.outcome.admits(),
            detail: json!({ "digest": req.digest, "signer": req.signer, "at": req.at }),
            kind: RowKind::Decision,
        }),
        Admitted::Expiry(expiry) => judge_expiry(&st, &req, &expiry),
        Admitted::Decision(decision, presented) => {
            let caller = caller.as_ref().map(|c| c.0.name.as_str());
            judge_decision(&st, &req, &decision, presented, caller)
        }
    };
    let judged = match judged {
        Ok(judged) => judged,
        Err(response) => return *response,
    };
    let prefix = match &judged.kind {
        RowKind::Decision => DECISION,
        RowKind::Upgrade { .. } => UPGRADE,
        RowKind::Finding { .. } => FINDING,
    };
    let verdict = GateVerdict {
        predicate: format!("{prefix}{}", req.outcome.as_str()),
        passed: judged.passed,
        detail: Some(judged.detail.to_string()),
        // The case is the subject: the ledger answers "what happened to case X",
        // and the IRI the case is about is inside the proposal the digest pins.
        subject: Some(Iri::new(req.case_id)),
    };
    match st.ledger.attest(&verdict).await {
        Ok(id) => match judged.kind {
            RowKind::Decision => respond(&st, StatusCode::CREATED, id.0, None),
            RowKind::Upgrade { of } => {
                let upgrade = Upgrade {
                    recorded: true,
                    entry_id: Some(id.0),
                    reason: None,
                    finding_entry_id: None,
                };
                respond(&st, StatusCode::OK, of, Some(upgrade))
            }
            RowKind::Finding { of, finding } => {
                let upgrade = not_added(finding_reason(finding), Some(id.0));
                respond(&st, StatusCode::OK, of, Some(upgrade))
            }
        },
        Err(e) => ApiError::from(e).into_response(),
    }
}

/// The predicate of a decision's or an expiry's row, before its outcome.
const DECISION: &str = "governance-decision:";
/// The predicate of the row that adds its request to a decision already
/// ledgered. Not a decision: nothing that counts [`DECISION`] rows counts it.
const UPGRADE: &str = "governance-decision-upgrade:";
/// The predicate of the row that records what a request showed against a
/// decision already ledgered ([`Finding`]). Not a decision either.
const FINDING: &str = "governance-decision-finding:";

/// What a new row records beyond its case and outcome.
struct Judged {
    /// Whether the decision admitted content, as far as the Loom checked.
    passed: bool,
    /// The row's `detail`.
    detail: Value,
    /// What the row is.
    kind: RowKind,
}

/// What a new row is. `of` is the hash of the decision's row it is about.
enum RowKind {
    /// A decision or an expiry.
    Decision,
    /// The request of a decision already ledgered.
    Upgrade { of: String },
    /// What that request showed against the decision.
    Finding { of: String, finding: &'static str },
}

/// Judge an admitted expiry against what the ledger holds for its case.
fn judge_expiry(
    st: &AppState,
    req: &AttestRequest,
    expiry: &AdmittedExpiry,
) -> Result<Judged, Box<Response>> {
    let entries = st.ledger.entries().map_err(internal)?;
    let rows = ledger_rows(&entries);
    let mut ledger = CaseRecords::read(&rows, ExpiryRule::of(st));
    let recorded = ledger
        .expiry_on(&req.case_id, Some(&expiry.proposal.event_id))
        .map(|e| e.entry_id.clone());
    ledger.add_proposal(&req.case_id, expiry.proposal.clone());
    let decided = rows.iter().any(|row| {
        row.case == req.case_id
            && row.signed.as_ref().is_some_and(|signed| {
                let facts = ledger.facts(row, signed);
                facts.refusal.is_none() && facts.cites != Cites::Nothing
            })
    });
    if decided {
        return Err(Box::new(conflict(
            "expiry_refused_signed_case",
            "this case already has a signed decision; an expiry cannot follow it",
        )));
    }
    if let Some(entry_id) = recorded {
        // The same expiry twice is one row.
        return Err(Box::new(respond(st, StatusCode::OK, entry_id, None)));
    }
    Ok(Judged {
        passed: false,
        kind: RowKind::Decision,
        // An unsigned expiry names no signer: nobody signed it, and the
        // caller's word for one must not read as an attribution. It names
        // who recorded it and the signed request whose deadline it relied on.
        detail: json!({
            "digest": req.digest,
            "at": req.at,
            "signed": false,
            "expired_by": expiry.caller,
            "request_event_id": expiry.proposal.event_id,
            "request_signed_by": expiry.proposal.signed_by,
            "request_signer_checked": expiry.proposal.signer_checked,
            "stale_after": expiry.stale_after,
            "proposal": expiry.proposal,
        }),
    })
}

/// Judge a verified decision against its proposal and what the ledger holds for
/// its case, or the response that ends the request: the row the event already
/// has (200), or a refusal. `caller` is the authenticated caller, if any.
fn judge_decision(
    st: &AppState,
    req: &AttestRequest,
    decision: &VerifiedDecision,
    presented: Option<Proposal>,
    caller: Option<&str>,
) -> Result<Judged, Box<Response>> {
    let refuse = |refusal: &Refusal| {
        tracing::warn!(case_id = %req.case_id, %refusal, "attestation refused");
        Box::new(refusal_response(refusal))
    };
    let entries = st.ledger.entries().map_err(internal)?;
    let rows = ledger_rows(&entries);
    let mut ledger = CaseRecords::read(&rows, ExpiryRule::of(st));
    let existing = rows
        .iter()
        .find(|row| row.text("event_id") == Some(decision.event_id.as_str()));
    let repeats_outcome = presented.is_none()
        && existing.is_some_and(|row| {
            row.entry.predicate.strip_prefix(DECISION) == Some(req.outcome.as_str())
        });
    // What the case's decisions were worth before the request, when a repeat
    // brings one the ledger does not hold.
    let mut before = None;
    let cited = ledger.cited_by(
        &req.case_id,
        decision.request.as_deref(),
        decision.supersedes.as_deref(),
    );
    if let Some(presented) = presented {
        // The signed `e` tag is what ties the decision to a request. Without
        // this a caller could pair a decision with any request of the case.
        if cited.as_deref() != Some(presented.event_id.as_str()) {
            return Err(refuse(&Refusal::NotAuthorised(
                "request_event is not the request the decision event cites (nor, for a \
                 supersession that cites none, the one its chain began with)"
                    .to_owned(),
            )));
        }
        if existing.is_some() && ledger.proposal(&req.case_id, cited.as_deref()).is_none() {
            before = Some(ledger.without_effect(&rows, &req.case_id));
        }
        ledger.add_proposal(&req.case_id, presented);
    }
    let proposal = ledger.proposal(&req.case_id, cited.as_deref());
    let level = proposal.and_then(|p| p.level.as_deref());
    // What a delivery was accepted with stays good for its repeat, though the
    // request has since told an `approve` apart.
    if proposal::outcome_for(&decision.action, level) != Some(req.outcome) && !repeats_outcome {
        let hint = if decision.action == "approve" && proposal.is_none() {
            "; what an approve does depends on the request it answers: send it in request_event, \
             or record outcome `approve`"
        } else {
            ""
        };
        return Err(refuse(&Refusal::NotAuthorised(format!(
            "the decision event says `{}`{}, which is not outcome `{}`{hint}",
            decision.action,
            level.map_or_else(String::new, |l| format!(" to a request of level `{l}`")),
            req.outcome.as_str(),
        ))));
    }
    let adopted = proposal.is_some_and(|p| p.adopted_by(&decision.action, decision.iri.as_ref()));
    let refusal = by_request(
        Some(decision.created_at),
        ledger.deadline(&req.case_id, cited.as_deref()),
        level,
        decision.supersedes.is_some(),
        &decision.action,
    );
    if let Some(row) = existing {
        let entry_id = row.entry.entry_sha256.clone();
        let Some((before, proposal)) = before.zip(proposal) else {
            return Err(Box::new(respond(st, StatusCode::OK, entry_id, None)));
        };
        let finding =
            refusal.or_else(|| (!adopted && decision.action != "reject").then_some(ADOPTS_NOTHING));
        let refused = if row.detail.get("event_request").is_none() {
            Some(NO_CITATION)
        } else if let Some(finding) = finding {
            let known = ledger.finding(&req.case_id, &decision.event_id);
            return found(
                st, req, decision, proposal, caller, entry_id, finding, known,
            );
        } else if !adopted {
            Some(NOTHING_ADOPTED)
        } else if !ledger
            .without_effect(&rows, &req.case_id)
            .is_subset(&before)
        {
            Some(WOULD_LOWER)
        } else {
            None
        };
        return upgraded(st, req, decision, proposal, caller, entry_id, refused);
    }
    decision_event::check_created_at(decision.created_at, unix_now()).map_err(|r| refuse(&r))?;

    // A decision made in time REPLACES the expiry of the request it cites, and
    // names it. A late one does not: the proposal had closed.
    let replaces_expiry = ledger
        .expiry_on(&req.case_id, cited.as_deref())
        .filter(|_| refusal.is_none())
        .map(|e| e.entry_id.as_str());
    Ok(Judged {
        passed: req.outcome.admits() && adopted && refusal.is_none(),
        detail: signed_detail(req, decision, proposal, replaces_expiry),
        kind: RowKind::Decision,
    })
}

/// Why a later delivery that brings the request records nothing.
const NO_CITATION: &str = "the decision was ledgered before the Loom recorded which request a \
                           decision cites, so its case stays with the relay";
const NOTHING_ADOPTED: &str = "a rejection adopts nothing, so there is nothing to add to its row";
const WOULD_LOWER: &str = "by that request a decision of this case was signed too late or adopts \
                           nothing; a later delivery never lowers what is recorded";

/// A repeat of the decision ledgered as `decision_row` brought the request it
/// cites: the row that adds it, or, when `refused`, the answer that says why not.
fn upgraded(
    st: &AppState,
    req: &AttestRequest,
    decision: &VerifiedDecision,
    proposal: &Proposal,
    caller: Option<&str>,
    decision_row: String,
    refused: Option<&str>,
) -> Result<Judged, Box<Response>> {
    if let Some(reason) = refused {
        let upgrade = not_added(reason.to_owned(), None);
        let response = respond(st, StatusCode::OK, decision_row, Some(upgrade));
        return Err(Box::new(response));
    }
    Ok(Judged {
        passed: req.outcome.admits(),
        // No `event_id`: this row is not a second decision.
        detail: json!({
            "digest": req.digest,
            "at": req.at,
            "upgrades_event": decision.event_id,
            "upgrades_entry": decision_row,
            "upgraded_by": caller,
            "proposal": proposal,
        }),
        kind: RowKind::Upgrade { of: decision_row },
    })
}

/// The answer to a repeat whose request was not added to the decision.
fn not_added(reason: String, finding_entry_id: Option<String>) -> Upgrade {
    Upgrade {
        recorded: false,
        entry_id: None,
        reason: Some(reason),
        finding_entry_id,
    }
}

/// [`Upgrade::reason`] when the request showed `finding`.
fn finding_reason(finding: &str) -> String {
    format!(
        "by that request the decision is `{finding}`; that is recorded, and what the Loom said of \
         the decision is left as it was"
    )
}

/// A repeat of the decision ledgered as `decision_row` brought the request it
/// cites, and that shows `finding`: the row that records it, or the answer when
/// `known`, the row that already does.
#[allow(clippy::too_many_arguments)]
fn found(
    st: &AppState,
    req: &AttestRequest,
    decision: &VerifiedDecision,
    proposal: &Proposal,
    caller: Option<&str>,
    decision_row: String,
    finding: &'static str,
    known: Option<&Finding>,
) -> Result<Judged, Box<Response>> {
    if let Some(known) = known {
        let upgrade = not_added(finding_reason(finding), Some(known.entry_id.clone()));
        let response = respond(st, StatusCode::OK, decision_row, Some(upgrade));
        return Err(Box::new(response));
    }
    Ok(Judged {
        passed: false,
        // No `event_id`, and no `proposal`: with one, every reader of the ledger
        // would judge the case by it, and the outcome would change after all.
        detail: json!({
            "digest": req.digest,
            "at": req.at,
            "finding": finding,
            "finding_event": decision.event_id,
            "finding_entry": decision_row,
            "found_by": caller,
            "found_request": proposal.event_id,
            "found_signed_by": proposal.signed_by,
            "found_level": proposal.level,
            "found_stale_after": proposal.stale_after,
        }),
        kind: RowKind::Finding {
            of: decision_row,
            finding,
        },
    })
}

/// A ledger failure as the response that ends the request. Boxed because it is
/// the error of a `Result` whose callers box every response.
#[allow(clippy::unnecessary_box_returns)]
fn internal(e: LoomError) -> Box<Response> {
    Box::new(ApiError::from(e).into_response())
}

/// An unsigned expiry that passed every check in [`admit_expiry`].
struct AdmittedExpiry {
    /// The authenticated caller that recorded it.
    caller: String,
    /// The case's signed request, whose deadline has passed.
    proposal: Proposal,
    /// That deadline as text, Unix seconds in decimal or the request's own RFC
    /// 3339: the row has always carried it this way.
    stale_after: String,
}

/// Match the key that signed a case request against `LOOM_ATTEST_REQUESTERS`, the
/// one thing about it the Loom can bind. `Ok(true)` when it is listed,
/// `Ok(false)` when no set is configured, which leaves the signer unchecked and
/// the row saying so. `prefix` goes before the refusal's error token.
fn check_requester(
    st: &AppState,
    proposal: &Proposal,
    prefix: &str,
) -> Result<bool, Box<Response>> {
    let (status, error, detail) = match &st.attest_requesters {
        RequesterPolicy::Unset | RequesterPolicy::AnyKeyForDevelopment => return Ok(false),
        RequesterPolicy::Listed(set) if set.contains_hex(&proposal.signed_by) => return Ok(true),
        RequesterPolicy::Listed(_) => (
            StatusCode::FORBIDDEN,
            format!("{prefix}requester_not_allowed"),
            "the case request was not signed by a key listed in LOOM_ATTEST_REQUESTERS",
        ),
        RequesterPolicy::Unloaded => (
            StatusCode::SERVICE_UNAVAILABLE,
            "attest_requesters_not_loaded".to_owned(),
            "LOOM_ATTEST_REQUESTERS is set but the keys were never loaded into this node; \
             refusing rather than relying on a request whose signer is unchecked",
        ),
    };
    tracing::warn!(error, "case request refused");
    Err(Box::new(
        (status, Json(json!({ "error": error, "detail": detail }))).into_response(),
    ))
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
    let refused = |refusal: &Refusal| {
        tracing::warn!(case_id = %req.case_id, %refusal, "unsigned expiry refused");
        Box::new(refusal_response(refusal))
    };
    let event = req.request_event.as_ref().ok_or_else(|| {
        refused(&Refusal::Malformed(
            "request_event is required for an unsigned expiry: the case's complete signed \
             kind-31402 request, whose content carries stale_after"
                .to_owned(),
        ))
    })?;
    let mut proposal = decision_event::verify_case_request(event, &req.case_id, &req.digest)
        .map_err(|r| refused(&r))?;
    let Some(deadline) = proposal.stale_after else {
        return Err(refused(&Refusal::Malformed(
            "the request event's content carries no stale_after, so its proposal never expires"
                .to_owned(),
        )));
    };
    proposal.signer_checked = check_requester(st, &proposal, "expiry_")?;
    if i64::try_from(unix_now()).unwrap_or(i64::MAX) <= deadline {
        return refuse(
            StatusCode::CONFLICT,
            "expiry_not_due",
            "the case's stale_after has not passed by this service's clock",
        );
    }
    Ok(AdmittedExpiry {
        caller: caller.name.clone(),
        stale_after: stale_after_text(event).unwrap_or_else(|| deadline.to_string()),
        proposal,
    })
}

/// The `stale_after` of a verified request as its content writes it, when that is
/// a string.
fn stale_after_text(event: &Value) -> Option<String> {
    let content: Value = serde_json::from_str(event.get("content")?.as_str()?).ok()?;
    content.get("stale_after")?.as_str().map(str::to_owned)
}

/// The `detail` of a row written from a verified decision: the three fields a
/// row always had, the signer now taken from the verified key, then what ties
/// the row to the event, what the event decided and about which request, and,
/// when it replaces one, the case's expiry row.
fn signed_detail(
    req: &AttestRequest,
    decision: &VerifiedDecision,
    proposal: Option<&Proposal>,
    replaces_expiry: Option<&str>,
) -> Value {
    let mut detail = json!({
        "digest": req.digest,
        "signer": format!("human:{}", decision.pubkey),
        "at": req.at,
        "event_id": decision.event_id,
        "event_sha256": decision.event_sha256,
        "event_action": decision.action,
        "event_created_at": decision.created_at,
    });
    // The target on a supersession, null on a first-order decision; the request
    // it cites, or null. Either way the key is present: a row without it was
    // written before the Loom recorded this, and `verify` says it does not know.
    detail["event_supersedes"] = json!(decision.supersedes);
    detail["event_request"] = json!(decision.request);
    if let Some(iri) = &decision.iri {
        detail["event_iri"] = iri.clone();
    }
    if let Some(proposal) = proposal {
        detail["proposal"] = json!(proposal);
    }
    if let Some(entry_id) = replaces_expiry {
        detail["replaces_expiry"] = json!(entry_id);
    }
    detail
}

/// A governance row of the ledger, its `detail` read.
struct LedgerRow<'a> {
    entry: &'a LedgerEntry,
    detail: Value,
    /// The case it is about, in the one spelling of a case id.
    case: String,
    /// What it says of a decision event, when it was written from one.
    signed: Option<SignedFacts>,
}

/// What a signed row says of its event.
struct SignedFacts {
    event_id: String,
    event_sha256: String,
    supersedes: Option<String>,
    /// Whether the event supersedes another is unknown.
    unreadable: bool,
}

impl LedgerRow<'_> {
    fn text(&self, key: &str) -> Option<&str> {
        self.detail.get(key)?.as_str()
    }

    fn proposal(&self) -> Option<Proposal> {
        serde_json::from_value(self.detail.get("proposal")?.clone()).ok()
    }
}

/// The ledger's governance rows, in chain order.
fn ledger_rows(entries: &[LedgerEntry]) -> Vec<LedgerRow<'_>> {
    entries
        .iter()
        .filter_map(|entry| {
            let detail: Value = serde_json::from_str(entry.detail.as_deref()?).ok()?;
            let field = |name: &str| Some(detail.get(name)?.as_str()?.to_owned());
            let signed = match (field("event_id"), field("event_sha256")) {
                (Some(event_id), Some(event_sha256)) => {
                    // `event_supersedes` is a string for a supersession and null
                    // for a first-order decision. A row without the key was
                    // written before the Loom recorded it: recover it from the
                    // signed event if the row kept that, otherwise it is
                    // unreadable.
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
                    Some(SignedFacts {
                        event_id,
                        event_sha256,
                        supersedes,
                        unreadable,
                    })
                }
                _ => None,
            };
            Some(LedgerRow {
                entry,
                case: canonical_case_id(entry.subject.as_deref()?),
                signed,
                detail,
            })
        })
        .collect()
}

/// An expiry row of a case.
struct RecordedExpiry {
    entry_id: String,
    /// The request it was recorded for; `None` for one recorded with signers off.
    request: Option<String>,
    /// That request's deadline.
    stale_after: Option<i64>,
    /// Its caller and its request's signer are ones this node's present settings
    /// allow ([`ExpiryRule`]).
    entitled: bool,
}

/// Which recorded expiries count: the settings of the running node, applied to
/// rows that may have been written under others.
#[derive(Clone, Copy)]
struct ExpiryRule<'a> {
    callers: Option<&'a ExpiryCallers>,
    requesters: &'a RequesterPolicy,
}

impl<'a> ExpiryRule<'a> {
    fn of(st: &'a AppState) -> Self {
        Self {
            callers: st.expiry_callers.as_ref(),
            requesters: &st.attest_requesters,
        }
    }

    fn read(self, row: &LedgerRow<'_>) -> RecordedExpiry {
        let signer = row.text("request_signed_by").unwrap_or_default();
        let caller = row.text("expired_by").unwrap_or_default();
        RecordedExpiry {
            entry_id: row.entry.entry_sha256.clone(),
            request: row.text("request_event_id").map(str::to_owned),
            stale_after: row
                .text("stale_after")
                .and_then(|t| t.parse().ok().or_else(|| proposal::forum_instant(t))),
            entitled: self.callers.is_some_and(|names| names.allows(caller))
                && self.requesters.admits(signer),
        }
    }
}

/// What the ledger holds about one case besides its decisions.
#[derive(Default)]
struct CaseRecord {
    /// The requests of the case the Loom verified, by event id.
    proposals: HashMap<String, Proposal>,
    /// Its expiry rows, in chain order.
    expiries: Vec<RecordedExpiry>,
    /// The request each of its decisions answers, by decision event id.
    cited: HashMap<String, String>,
    /// The later delivery that brought a decision's request, by decision event id.
    upgrades: HashMap<String, Upgraded>,
    /// What a later delivery's request showed, by decision event id.
    findings: HashMap<String, Finding>,
}

/// [`CaseRecord`] for every case, by [`canonical_case_id`].
#[derive(Default)]
struct CaseRecords(HashMap<String, CaseRecord>);

impl CaseRecords {
    fn read(rows: &[LedgerRow<'_>], rule: ExpiryRule<'_>) -> Self {
        let mut records = Self::default();
        for row in rows {
            if row.signed.is_none() && row.entry.predicate == "governance-decision:expired" {
                let expiry = rule.read(row);
                let entitled = expiry.entitled;
                let record = records.0.entry(row.case.clone()).or_default();
                record.expiries.push(expiry);
                if !entitled {
                    // Nothing in the row counts, the request it kept included.
                    continue;
                }
            }
            if let Some(proposal) = row.proposal() {
                records.add_proposal(&row.case, proposal);
            }
            if let Some(signed) = &row.signed {
                let cited = records.cited_by(
                    &row.case,
                    row.text("event_request"),
                    signed.supersedes.as_deref(),
                );
                if let Some(cited) = cited {
                    let record = records.0.entry(row.case.clone()).or_default();
                    record.cited.insert(signed.event_id.clone(), cited);
                }
            } else if row.entry.predicate.starts_with(UPGRADE) {
                if let Some(event) = row.text("upgrades_event") {
                    let record = records.0.entry(row.case.clone()).or_default();
                    record
                        .upgrades
                        .entry(event.to_owned())
                        .or_insert_with(|| Upgraded {
                            entry_id: row.entry.entry_sha256.clone(),
                            at: row.entry.ts,
                            by: row.text("upgraded_by").map(str::to_owned),
                        });
                }
            } else if row.entry.predicate.starts_with(FINDING) {
                records.add_finding(row);
            }
        }
        records
    }

    fn add_finding(&mut self, row: &LedgerRow<'_>) {
        let (Some(event), Some(finding), Some(request)) = (
            row.text("finding_event"),
            row.text("finding"),
            row.text("found_request"),
        ) else {
            return;
        };
        let record = self.0.entry(row.case.clone()).or_default();
        record
            .findings
            .entry(event.to_owned())
            .or_insert_with(|| Finding {
                finding: finding.to_owned(),
                request: request.to_owned(),
                entry_id: row.entry.entry_sha256.clone(),
                at: row.entry.ts,
                by: row.text("found_by").map(str::to_owned),
            });
    }

    fn finding(&self, case: &str, event_id: &str) -> Option<&Finding> {
        self.0.get(case)?.findings.get(event_id)
    }

    fn add_proposal(&mut self, case: &str, proposal: Proposal) {
        let held = &mut self.0.entry(case.to_owned()).or_default().proposals;
        // The same signed event says the same thing; only whether its signer was
        // matched against the configured set can differ.
        if proposal.signer_checked || !held.contains_key(&proposal.event_id) {
            held.insert(proposal.event_id.clone(), proposal);
        }
    }

    /// The request a decision answers: the one it cites, else, for a
    /// supersession, the one the decision it supersedes answers. The relay binds
    /// a supersession to its target, not to a request.
    fn cited_by(
        &self,
        case: &str,
        request: Option<&str>,
        supersedes: Option<&str>,
    ) -> Option<String> {
        request.map(str::to_owned).or_else(|| {
            let record = self.0.get(case)?;
            record.cited.get(supersedes?).cloned()
        })
    }

    fn proposal(&self, case: &str, cited: Option<&str>) -> Option<&Proposal> {
        self.0.get(case)?.proposals.get(cited?)
    }

    /// The expiry recorded for the request a decision cites. One recorded for any
    /// other request, or that does not count, is none of the decision's business.
    fn expiry_on(&self, case: &str, cited: Option<&str>) -> Option<&RecordedExpiry> {
        let cited = cited?;
        self.0
            .get(case)?
            .expiries
            .iter()
            .find(|e| e.entitled && e.request.as_deref() == Some(cited))
    }

    /// The deadline that applies to a decision: that of the request it cites, from
    /// the request itself or from an expiry row that kept only its deadline.
    fn deadline(&self, case: &str, cited: Option<&str>) -> Option<i64> {
        match self.proposal(case, cited) {
            Some(proposal) => proposal.stale_after,
            None => self.expiry_on(case, cited)?.stale_after,
        }
    }

    /// The case's decisions that, by the requests held here, were signed too late
    /// or adopt nothing without being a rejection.
    fn without_effect(&self, rows: &[LedgerRow<'_>], case: &str) -> HashSet<String> {
        rows.iter()
            .filter(|row| row.case == case)
            .filter_map(|row| {
                let signed = row.signed.as_ref()?;
                let facts = self.facts(row, signed);
                let shown = self.signed_row(row, signed, &facts)?;
                (facts.refusal.is_some() || shown.changes_nothing()).then_some(shown.event_id)
            })
            .collect()
    }

    /// The case's expiries as `verify` lists them.
    fn expiry_notes(&self, case: &str) -> Vec<ExpiryNote> {
        let Some(record) = self.0.get(case) else {
            return Vec::new();
        };
        record
            .expiries
            .iter()
            .take(MAX_CASE_DECISIONS)
            .map(|expiry| {
                let reason = match &expiry.request {
                    None => Some("an expiry that names no request, so it is not applied"),
                    Some(_) if !expiry.entitled => Some(
                        "an expiry whose caller, or whose request's signer, is not entitled \
                         under this node's settings, so it is not applied",
                    ),
                    Some(request) if !record.cited.values().any(|cited| cited == request) => Some(
                        "an expiry recorded for another request than its decisions cite, so that \
                         deadline is not applied",
                    ),
                    Some(_) => None,
                };
                ExpiryNote {
                    entry_id: expiry.entry_id.clone(),
                    request: expiry.request.clone(),
                    applies: reason.is_none(),
                    reason: reason.map(str::to_owned),
                }
            })
            .collect()
    }

    fn facts(&self, row: &LedgerRow<'_>, signed: &SignedFacts) -> RowFacts {
        let cites = match self
            .0
            .get(&row.case)
            .and_then(|record| record.cited.get(&signed.event_id))
        {
            Some(id) => Cites::Request(id.clone()),
            None if signed.supersedes.is_none()
                && row.detail.get("event_request").is_some_and(Value::is_null) =>
            {
                Cites::Nothing
            }
            None => Cites::Unknown,
        };
        let refusal = by_request(
            row.detail.get("event_created_at").and_then(Value::as_u64),
            self.deadline(&row.case, cites.request()),
            self.proposal(&row.case, cites.request())
                .and_then(|p| p.level.as_deref()),
            signed.supersedes.is_some() || signed.unreadable,
            row.text("event_action").unwrap_or_default(),
        );
        RowFacts {
            ledgered_at: u64::try_from(row.entry.ts).unwrap_or(0),
            unreadable: signed.unreadable,
            refusal,
            expiry_elsewhere: self.0.get(&row.case).is_some_and(|record| {
                record.expiries.iter().any(|e| {
                    e.entitled && e.request.is_some() && e.request.as_deref() != cites.request()
                })
            }),
            cites,
        }
    }

    /// The row as `verify` reports it, before the case's standing is known.
    fn signed_row(
        &self,
        row: &LedgerRow<'_>,
        signed: &SignedFacts,
        facts: &RowFacts,
    ) -> Option<SignedRow> {
        let proposal = self.proposal(&row.case, facts.cites.request());
        let action = row.text("event_action");
        let recorded = row
            .entry
            .predicate
            .strip_prefix(DECISION)
            .unwrap_or(&row.entry.predicate);
        let level = proposal.and_then(|p| p.level.as_deref());
        Some(SignedRow {
            seq: row.entry.seq,
            entry_id: row.entry.entry_sha256.clone(),
            case_id: Some(row.case.clone()),
            event_id: signed.event_id.clone(),
            event_sha256: signed.event_sha256.clone(),
            signer: row.text("signer")?.to_owned(),
            outcome: action
                .and_then(|action| proposal::outcome_for(action, level))
                .map_or_else(
                    || recorded.to_owned(),
                    |outcome| outcome.as_str().to_owned(),
                ),
            action: action.map(str::to_owned),
            request: row.text("event_request").map(str::to_owned),
            subject: row.text("event_iri").map(str::to_owned),
            adopts: proposal
                .zip(action)
                .map(|(p, action)| p.adopted_by(action, row.detail.get("event_iri"))),
            proposal: proposal.cloned(),
            upgraded: self
                .0
                .get(&row.case)
                .and_then(|record| record.upgrades.get(&signed.event_id))
                .cloned(),
            finding: self.finding(&row.case, &signed.event_id).cloned(),
            event_created_at: row.detail.get("event_created_at").and_then(Value::as_u64),
            supersedes: signed.supersedes.clone(),
            relay_would_refuse: None,
            in_force: false,
        })
    }
}

/// 409 for a request that contradicts what the case's ledger already holds.
fn conflict(error: &str, detail: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": error, "detail": detail })),
    )
        .into_response()
}

/// Answer with the row's id and the chain head as it stands now.
fn respond(
    st: &AppState,
    status: StatusCode,
    entry_id: String,
    upgrade: Option<Upgrade>,
) -> Response {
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
            upgrade,
        }),
    )
        .into_response()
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

/// Re-hash the whole chain, report its length and list its signed rows, a page
/// at a time.
pub(super) async fn verify(
    State(st): State<AppState>,
    Query(query): Query<VerifyQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(DEFAULT_PAGE);
    let offset = query.offset.unwrap_or(0);
    if !(1..=MAX_PAGE).contains(&limit) {
        return ApiError(LoomError::BadQuery(format!(
            "limit must be between 1 and {MAX_PAGE}"
        )))
        .into_response();
    }
    let ok = match st.ledger.verify_chain().await {
        Ok(ok) => ok,
        Err(e) => return ApiError::from(e).into_response(),
    };
    let entries = match st.ledger.entries() {
        Ok(entries) => entries,
        Err(e) => return ApiError::from(e).into_response(),
    };
    let rows = ledger_rows(&entries);
    let records = CaseRecords::read(&rows, ExpiryRule::of(&st));
    let (mut signed, facts): (Vec<SignedRow>, Vec<RowFacts>) = rows
        .iter()
        .filter_map(|row| {
            let event = row.signed.as_ref()?;
            let facts = records.facts(row, event);
            Some((records.signed_row(row, event, &facts)?, facts))
        })
        .unzip();
    let any_signed = !signed.is_empty();
    let grounds = Grounds {
        chain_ok: ok,
        requesters: &st.attest_requesters,
    };
    // Standing depends on every row, so it is settled before anything is cut.
    let mut cases = standing_by_case(&mut signed, &facts, grounds);
    for case in &mut cases {
        case.expiries = records.expiry_notes(&case.case_id);
        if let Some(reason) = &mut case.reason {
            let left_out: BTreeSet<&str> = case
                .expiries
                .iter()
                .filter_map(|expiry| expiry.reason.as_deref())
                .collect();
            for why in left_out {
                reason.push_str("; the case has ");
                reason.push_str(why);
            }
        }
    }
    if let Some(case) = query.case_id.as_deref().map(canonical_case_id) {
        signed.retain(|row| row.case_id.as_ref() == Some(&case));
        cases.retain(|standing| standing.case_id == case);
    }
    let end = offset.saturating_add(limit);
    let page = any_signed.then(|| Page {
        offset,
        limit,
        signed_total: signed.len(),
        cases_total: cases.len(),
        next_offset: (end < signed.len().max(cases.len())).then_some(end),
    });
    Json(VerifyResponse {
        ok,
        length: entries.len(),
        requester_rule: (any_signed
            || !matches!(st.attest_policy, AttestPolicy::Unsigned)
            || !matches!(st.attest_requesters, RequesterPolicy::Unset))
        .then(|| st.attest_requesters.rule().to_owned()),
        signed: signed.into_iter().skip(offset).take(limit).collect(),
        cases: cases.into_iter().skip(offset).take(limit).collect(),
        page,
    })
    .into_response()
}
