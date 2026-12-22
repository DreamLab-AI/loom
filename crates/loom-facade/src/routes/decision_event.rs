//! The signed decision behind an attestation — verifying the human's kind-31403.
//!
//! Off unless `LOOM_ATTEST_SIGNERS` lists public keys. Then `POST /loom/attest`
//! must carry the complete signed Nostr event in `decision_event`, and a row is
//! written only if that event verifies, was signed by a listed key, and says
//! what the request says.
//!
//! # What a 31403 carries
//!
//! As the forum publishes it (nostr-bbs-core `governance.rs`, contract C5):
//!
//! - a `d` tag, which is BOTH the case id and the proposal digest. The 31402
//!   request is published under `d = <digest of the proposal>` and the 31403
//!   answers under the same `d`. There is no separate digest field;
//! - an `e` tag naming the 31402 event it answers;
//! - `content`: JSON whose `action` is the decision (`approve`, `reject`,
//!   `promote`, `demote`, …). Older publishers wrote `outcome` instead.
//!
//! So the request's `case_id` must equal the `d` tag, its `digest` must be the
//! same value (an optional `sha256:` prefix and hex case aside), and its
//! `outcome` must be the one the signed `action` means.
//!
//! The cryptography is `k256` (BIP-340 Schnorr) and `sha2`; this module only
//! arranges the bytes NIP-01 says to hash.

use std::fmt;

use k256::schnorr::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::attest::DecisionOutcome;

/// The forum's `ActionResponse` kind: a human's signed decision on a case.
pub const KIND_ACTION_RESPONSE: u64 = 31403;
/// The forum's `ActionRequest` kind: the agent's request for a decision,
/// whose content is the `PatchProposal` with its `stale_after` (contract C4).
pub const KIND_ACTION_REQUEST: u64 = 31402;

/// How far an event's `created_at` may lie from the relay's clock: seven days.
/// The forum relay's bound, `MAX_CREATED_AT_DRIFT_SECS` (nostr-rust-forum
/// 6cb84b88, `nostr-bbs-core/src/event.rs:28`), applied by its
/// `timestamp_drift_ok` (`relay_do/nip_handlers.rs:2277-2282`) as
/// `now.abs_diff(created_at) <= bound` at the relay's receipt time.
pub const MAX_CREATED_AT_DRIFT_SECS: u64 = 7 * 24 * 60 * 60;

/// Whether the relay can have accepted an event dated `created_at`, as far as
/// the Loom can tell at `now` (both Unix seconds).
///
/// The relay checked `|created_at - t|` at its own receipt time `t <= now`. An
/// event dated more than seven days AHEAD of `now` was ahead of every `t`, so
/// the relay can never have accepted it. One dated more than seven days in the
/// PAST may have been accepted on time and be reaching the Loom late (a
/// backfill, a rebuilt ledger, a replay), so it is not refused. Pure, so a
/// test supplies `now`.
#[must_use]
pub fn created_at_in_window(created_at: u64, now: u64) -> bool {
    created_at <= now.saturating_add(MAX_CREATED_AT_DRIFT_SECS)
}

/// Refuse a decision event the relay can never have accepted for its date.
///
/// # Errors
/// [`Refusal::OutOfWindow`] when `created_at` is more than
/// [`MAX_CREATED_AT_DRIFT_SECS`] after `now`.
pub fn check_created_at(created_at: u64, now: u64) -> Result<(), Refusal> {
    if created_at_in_window(created_at, now) {
        Ok(())
    } else {
        Err(Refusal::OutOfWindow(format!(
            "the decision event's created_at ({created_at}) is more than {MAX_CREATED_AT_DRIFT_SECS} \
             seconds (seven days) ahead of this service's clock ({now}); the forum relay refuses \
             such an event at any time, so the Loom does not ledger it"
        )))
    }
}

/// The decision a superseding kind-31403 names: the id in the first `e` tag
/// whose fourth element is `supersedes`, read as the relay reads it
/// (`extract_supersedes_target` over `extract_e_tag_with_marker`,
/// nostr-rust-forum 6cb84b88, `nostr-bbs-core/src/governance.rs:1378-1392`):
/// `["e", <event id>, <relay hint>, "supersedes"]`. A marker anywhere else, or
/// on another tag name, is not a supersession.
#[must_use]
pub fn supersedes_target(tags: &[Vec<String>]) -> Option<&str> {
    tags.iter()
        .find(|tag| {
            tag.first().map(String::as_str) == Some("e")
                && tag.get(3).map(String::as_str) == Some("supersedes")
        })
        .and_then(|tag| tag.get(1))
        .map(String::as_str)
}

/// The `supersedes` target of a signed decision event kept in a ledger row, or
/// `None` when the row's own record does not vouch for it.
///
/// A row written before the Loom recorded `event_supersedes` can keep the
/// complete event beside it. The kept event is believed only when it is the
/// event the row records: the same id and the same `event_sha256`
/// ([`canonical_event_sha256`]), and a kind-31403. The outer `Option` says
/// whether the kept event could be used; the inner one is the target (`None`
/// for a first-order decision). The signature was checked when the row was
/// written, and the id and hash pin every field of the event, so it is not
/// checked again.
#[must_use]
pub fn supersedes_of_kept_event(
    kept: &Value,
    event_id: &str,
    event_sha256: &str,
) -> Option<Option<String>> {
    let event: NostrEvent = serde_json::from_value(kept.clone()).ok()?;
    if event.kind != KIND_ACTION_RESPONSE
        || event.id != event_id
        || canonical_event_sha256(&event) != event_sha256
    {
        return None;
    }
    Some(supersedes_target(&event.tags).map(str::to_owned))
}

/// The public keys whose decisions the ledger accepts.
#[derive(Clone, PartialEq, Eq)]
pub struct SignerRoster {
    keys: Vec<[u8; 32]>,
}

impl fmt::Debug for SignerRoster {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.keys.iter().map(hex::encode))
            .finish()
    }
}

impl SignerRoster {
    /// Parse `LOOM_ATTEST_SIGNERS`: comma-separated 64-hex x-only public keys.
    ///
    /// # Errors
    /// [`RosterError`] when an item is not 64 hex characters, is not a point on
    /// the curve, or the list is empty. `npub1…` is not accepted: the facade
    /// depends on no bech32 decoder.
    pub fn parse(list: &str) -> Result<Self, RosterError> {
        let mut keys: Vec<[u8; 32]> = Vec::new();
        for (index, item) in list
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .enumerate()
        {
            let position = index + 1;
            if item.starts_with("npub1") {
                return Err(RosterError::Npub { position });
            }
            let mut key = [0_u8; 32];
            hex::decode_to_slice(item, &mut key).map_err(|_| RosterError::NotHex { position })?;
            if VerifyingKey::from_slice(&key).is_err() {
                return Err(RosterError::NotAKey { position });
            }
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        if keys.is_empty() {
            return Err(RosterError::Empty);
        }
        Ok(Self { keys })
    }

    /// Whether `key` is on the roster.
    #[must_use]
    pub fn contains(&self, key: &[u8; 32]) -> bool {
        self.keys.contains(key)
    }

    /// How many distinct keys are listed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Never true for a parsed roster; here because `len` is.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// Why `LOOM_ATTEST_SIGNERS` was refused. `position` counts items from one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RosterError {
    /// The item is an `npub1…`; only hex is accepted.
    Npub {
        /// Which item.
        position: usize,
    },
    /// The item is not 64 hex characters.
    NotHex {
        /// Which item.
        position: usize,
    },
    /// The item is 32 bytes but not the x coordinate of a curve point.
    NotAKey {
        /// Which item.
        position: usize,
    },
    /// The list holds no key.
    Empty,
}

impl fmt::Display for RosterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Npub { position } => write!(
                f,
                "item {position} is an npub; give the 64-hex public key instead"
            ),
            Self::NotHex { position } => {
                write!(f, "item {position} is not a 64-hex public key")
            }
            Self::NotAKey { position } => {
                write!(f, "item {position} is not a valid secp256k1 public key")
            }
            Self::Empty => f.write_str("it lists no public key"),
        }
    }
}

impl std::error::Error for RosterError {}

/// How `POST /loom/attest` treats the decision event. Decided once, when the
/// state is built.
#[derive(Debug)]
pub enum AttestPolicy {
    /// No roster is configured: the request is ledgered as sent, as it always
    /// was, and `decision_event` is ignored.
    Unsigned,
    /// A row is written only for a verified decision by one of these keys.
    Signed(SignerRoster),
    /// A roster is configured but was never loaded into this state. The route
    /// refuses rather than ledger an unverified row.
    Unloaded,
}

/// Why a decision event was refused, in the order the checks run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `decision_event` is absent or is not a well-formed Nostr event (422).
    Malformed(String),
    /// The id is not the hash of the event, or the signature is not valid (401).
    Unverified(String),
    /// The event is genuine but does not authorise this attestation: wrong
    /// kind, signer not on the roster, or it says something else (403).
    NotAuthorised(String),
    /// The event is genuine and authorised but dated more than seven days ahead
    /// of this service's clock, which the forum relay can never have accepted
    /// (422).
    OutOfWindow(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(why)
            | Self::NotAuthorised(why)
            | Self::Unverified(why)
            | Self::OutOfWindow(why) => f.write_str(why),
        }
    }
}

/// What the request claims; the event must say the same.
#[derive(Clone, Copy, Debug)]
pub struct Claim<'a> {
    /// The request's `case_id`.
    pub case_id: &'a str,
    /// The request's `digest`.
    pub digest: &'a str,
    /// The request's `outcome`.
    pub outcome: DecisionOutcome,
}

/// A decision event that passed every check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedDecision {
    /// The event id, lower-case hex.
    pub event_id: String,
    /// SHA-256 of the event's canonical JSON, see [`canonical_event_sha256`].
    pub event_sha256: String,
    /// The signer's public key, lower-case hex.
    pub pubkey: String,
    /// The event's `created_at`, Unix seconds.
    pub created_at: u64,
    /// The `action` the human signed, verbatim.
    pub action: String,
    /// The decision event this one supersedes, from its `supersedes`-marked
    /// `e` tag ([`supersedes_target`]); `None` for a first-order decision.
    pub supersedes: Option<String>,
}

/// A Nostr event's seven fields, in NIP-01 order. Extra fields a relay or a
/// client added are dropped on the way in: they are not part of what was signed.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct NostrEvent {
    id: String,
    pubkey: String,
    created_at: u64,
    kind: u64,
    tags: Vec<Vec<String>>,
    content: String,
    sig: String,
}

/// Verify `event` and check it authorises `claim`.
///
/// The order is fixed, and each step is reached only when the one before it
/// passed: well-formed; id equals the NIP-01 hash; BIP-340 signature valid;
/// kind 31403; signer on the roster; the event binds this attestation.
///
/// # Errors
/// The first [`Refusal`] met.
pub fn verify(
    event: &Value,
    roster: &SignerRoster,
    claim: &Claim<'_>,
) -> Result<VerifiedDecision, Refusal> {
    let (event, pubkey) = verify_integrity(event, "decision_event")?;

    if event.kind != KIND_ACTION_RESPONSE {
        return Err(Refusal::NotAuthorised(format!(
            "the decision event is kind {}, not {KIND_ACTION_RESPONSE}",
            event.kind
        )));
    }
    if !roster.contains(&pubkey) {
        return Err(Refusal::NotAuthorised(format!(
            "{} is not on the attestation signer roster",
            event.pubkey
        )));
    }
    let action = check_binding(&event, claim)?;
    let supersedes = supersedes_target(&event.tags).map(str::to_owned);

    Ok(VerifiedDecision {
        supersedes,
        event_sha256: canonical_event_sha256(&event),
        event_id: event.id,
        pubkey: event.pubkey,
        created_at: event.created_at,
        action,
    })
}

/// Steps one to three: the event is well-formed, its id is the hash of its
/// serialisation, and its signature is valid for its own public key.
/// `field` names the request field the event came in, for the messages.
fn verify_integrity(event: &Value, field: &str) -> Result<(NostrEvent, [u8; 32]), Refusal> {
    let event: NostrEvent = serde_json::from_value(event.clone())
        .map_err(|e| Refusal::Malformed(format!("{field} is not a Nostr event: {e}")))?;
    let id: [u8; 32] = lower_hex(&event.id)
        .ok_or_else(|| Refusal::Malformed(format!("{field}.id is not 64 lower-case hex")))?;
    let pubkey: [u8; 32] = lower_hex(&event.pubkey)
        .ok_or_else(|| Refusal::Malformed(format!("{field}.pubkey is not 64 lower-case hex")))?;
    let sig: [u8; 64] = lower_hex(&event.sig)
        .ok_or_else(|| Refusal::Malformed(format!("{field}.sig is not 128 lower-case hex")))?;

    if nip01_id(&event) != id {
        return Err(Refusal::Unverified(format!(
            "{field}.id is not the hash of the event"
        )));
    }
    if !schnorr_valid(&pubkey, &id, &sig) {
        return Err(Refusal::Unverified(format!(
            "{field}.sig is not a valid signature by {field}.pubkey"
        )));
    }
    Ok((event, pubkey))
}

/// A case's kind-31402 request that passed [`verify_case_request`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaseRequest {
    /// The request event's id, lower-case hex.
    pub event_id: String,
    /// The key that signed the request event, lower-case hex. Proven only to
    /// have signed these bytes; nothing says it is a proposer or that the
    /// relay holds the event.
    pub pubkey: String,
    /// The proposal's `stale_after` as written (RFC 3339 text, or Unix
    /// seconds as a number rendered in decimal).
    pub stale_after: String,
    /// The same instant in Unix seconds.
    pub stale_after_unix: i64,
}

/// Verify `event` as the signed kind-31402 request of `case_id`, and read the
/// deadline its `PatchProposal` content carries.
///
/// The order: well-formed; id equals the NIP-01 hash; BIP-340 signature valid
/// for the event's own key; kind 31402; exactly one `d` tag, equal to
/// `case_id` and to `digest` (contract C5); a `stale_after` this parser vouches
/// for.
///
/// # What this does and does not prove
/// It proves that the bytes presented are a well-formed, correctly signed
/// kind-31402 whose `d` tag is this case and whose content states a deadline.
/// It does **not** prove who the signer is, that the signer is a proposer, that
/// the relay holds the event, or that the case exists anywhere: anybody can
/// sign such an event with a fresh key for any case id and any deadline, and
/// the caller that presents it chose what it presented. This function checks
/// the signer against nothing; [`CaseRequest::pubkey`] reports it so the route
/// can match it against the operator's `LOOM_ATTEST_REQUESTERS` set when one is
/// configured, and so the ledger row can say which key it was.
///
/// `stale_after` is read as the forum reads it (nostr-bbs-core
/// `stale_after_from_content`): an integer is Unix seconds; a string must be
/// RFC 3339 with an offset. Anything else is refused rather than guessed,
/// because a guessed deadline closes a case a human was still looking at.
///
/// # Errors
/// The first [`Refusal`] met: [`Refusal::Malformed`] (422) for a missing or
/// unreadable event or deadline, [`Refusal::Unverified`] (401),
/// [`Refusal::NotAuthorised`] (403) for the wrong kind or case.
pub fn verify_case_request(
    event: Option<&Value>,
    case_id: &str,
    digest: &str,
) -> Result<CaseRequest, Refusal> {
    let event = event.ok_or_else(|| {
        Refusal::Malformed(
            "request_event is required for an unsigned expiry: the case's complete signed \
             kind-31402 request, whose content carries stale_after"
                .to_owned(),
        )
    })?;
    let (event, _) = verify_integrity(event, "request_event")?;
    if event.kind != KIND_ACTION_REQUEST {
        return Err(Refusal::NotAuthorised(format!(
            "the request event is kind {}, not {KIND_ACTION_REQUEST}",
            event.kind
        )));
    }
    let d = single_d_tag(&event)?;
    if d != case_id {
        return Err(Refusal::NotAuthorised(
            "case_id is not the request event's `d` tag".to_owned(),
        ));
    }
    if digest_key(d) != digest_key(digest) {
        return Err(Refusal::NotAuthorised(
            "digest is not the request event's `d` tag".to_owned(),
        ));
    }
    let unreadable = || {
        Refusal::Malformed(
            "the request event's content carries no stale_after this service can read \
             (Unix seconds, or RFC 3339 with an offset)"
                .to_owned(),
        )
    };
    let content: Value = serde_json::from_str(&event.content).map_err(|_| unreadable())?;
    let raw = content.get("stale_after").ok_or_else(unreadable)?;
    let (stale_after, stale_after_unix) = if let Some(n) = raw.as_i64() {
        (n.to_string(), n)
    } else {
        let text = raw.as_str().ok_or_else(unreadable)?;
        let parsed =
            time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339)
                .map_err(|_| unreadable())?;
        (text.to_owned(), parsed.unix_timestamp())
    };
    Ok(CaseRequest {
        event_id: event.id,
        pubkey: event.pubkey,
        stale_after,
        stale_after_unix,
    })
}

/// The one `d` tag of `event`.
fn single_d_tag(event: &NostrEvent) -> Result<&str, Refusal> {
    let mut d_tags = event
        .tags
        .iter()
        .filter(|tag| tag.first().map(String::as_str) == Some("d"))
        .map(|tag| tag.get(1).map_or("", String::as_str));
    match (d_tags.next(), d_tags.next()) {
        (Some(d), None) => Ok(d),
        _ => Err(Refusal::NotAuthorised(
            "the event must carry exactly one `d` tag".to_owned(),
        )),
    }
}

/// Decode exactly `N` bytes of lower-case hex. NIP-01 fixes the case, and an
/// id compared as text elsewhere must have one spelling.
fn lower_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.bytes().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let mut out = [0_u8; N];
    hex::decode_to_slice(text, &mut out).ok()?;
    Some(out)
}

/// The NIP-01 event id: SHA-256 of the compact JSON array
/// `[0, pubkey, created_at, kind, tags, content]`.
///
/// `serde_json`'s compact form is the serialisation the forum
/// (`nostr-bbs-core::event::compute_event_id`) and rust-nostr hash.
fn nip01_id(event: &NostrEvent) -> [u8; 32] {
    let canonical = (
        0_u8,
        &event.pubkey,
        event.created_at,
        event.kind,
        &event.tags,
        &event.content,
    );
    let bytes = serde_json::to_vec(&canonical).expect("strings and integers always serialise");
    Sha256::digest(&bytes).into()
}

/// BIP-340 verification of `sig` over the 32-byte `message` — for an event,
/// its id — by the x-only `pubkey`.
///
/// `verify_raw` takes the message as it is. The neighbouring
/// `Verifier::verify` would SHA-256 it first, which is not what Nostr signs.
fn schnorr_valid(pubkey: &[u8; 32], message: &[u8; 32], sig: &[u8; 64]) -> bool {
    let (Ok(key), Ok(signature)) = (
        VerifyingKey::from_slice(pubkey),
        Signature::try_from(sig.as_slice()),
    ) else {
        return false;
    };
    key.verify_raw(message, &signature).is_ok()
}

/// SHA-256, lower-case hex, of the event as compact JSON with exactly the
/// seven NIP-01 fields in the order `id, pubkey, created_at, kind, tags,
/// content, sig`.
///
/// The id already pins everything but the signature; this pins which
/// signature was presented, so a ledger row can be matched to the relay's
/// copy byte for byte.
fn canonical_event_sha256(event: &NostrEvent) -> String {
    let bytes = serde_json::to_vec(event).expect("strings and integers always serialise");
    hex::encode(Sha256::digest(&bytes))
}

/// Step six: the event is about this case, this digest and this outcome.
/// Returns the signed `action`.
fn check_binding(event: &NostrEvent, claim: &Claim<'_>) -> Result<String, Refusal> {
    let mut d_tags = event
        .tags
        .iter()
        .filter(|tag| tag.first().map(String::as_str) == Some("d"))
        .map(|tag| tag.get(1).map_or("", String::as_str));
    let (Some(d), None) = (d_tags.next(), d_tags.next()) else {
        return Err(Refusal::NotAuthorised(
            "the decision event must carry exactly one `d` tag".to_owned(),
        ));
    };
    if d != claim.case_id {
        return Err(Refusal::NotAuthorised(
            "case_id is not the decision event's `d` tag".to_owned(),
        ));
    }
    // Contract C5: the `d` tag is also the proposal digest.
    if digest_key(d) != digest_key(claim.digest) {
        return Err(Refusal::NotAuthorised(
            "digest is not the decision event's `d` tag".to_owned(),
        ));
    }

    let action = signed_action(&event.content).ok_or_else(|| {
        Refusal::NotAuthorised("the decision event's content names no action".to_owned())
    })?;
    match outcome_for_action(&action) {
        Some(outcome) if outcome == claim.outcome => Ok(action),
        Some(_) | None => Err(Refusal::NotAuthorised(format!(
            "the decision event says `{action}`, which is not outcome `{}`",
            claim.outcome.as_str()
        ))),
    }
}

/// A digest as compared: without an optional `sha256:` prefix, and lower-case
/// when it is 64 hex characters. Agentbox sends `sha256:<hex>` while the `d`
/// tag carries the bare hex.
fn digest_key(digest: &str) -> String {
    let bare = digest.trim();
    let bare = bare.strip_prefix("sha256:").unwrap_or(bare);
    if bare.len() == 64 && bare.bytes().all(|b| b.is_ascii_hexdigit()) {
        bare.to_ascii_lowercase()
    } else {
        bare.to_owned()
    }
}

/// The decision in a 31403's content: `action`, or `outcome` from older
/// publishers. Agentbox reads the two in the same order.
fn signed_action(content: &str) -> Option<String> {
    let content: Value = serde_json::from_str(content).ok()?;
    ["action", "outcome"]
        .iter()
        .find_map(|key| content.get(key).and_then(Value::as_str))
        .map(str::to_owned)
}

/// The ledger outcome a signed action stands for, if it stands for one.
///
/// `approve` is the forum's answer to an ontology amendment, which Agentbox
/// applies as a promotion; the row keeps the signed word beside the outcome.
/// `amend`, `delegate` and `precedent` are not ledger outcomes, and nobody
/// signs an expiry, so `expired` has no event that could authorise it.
fn outcome_for_action(action: &str) -> Option<DecisionOutcome> {
    match action {
        "promote" | "approve" => Some(DecisionOutcome::Promote),
        "demote" => Some(DecisionOutcome::Demote),
        "reject" => Some(DecisionOutcome::Reject),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bytes<const N: usize>(hex_text: &str) -> [u8; N] {
        let mut out = [0_u8; N];
        hex::decode_to_slice(hex_text, &mut out).expect("vector is hex");
        out
    }

    // https://github.com/bitcoin/bips/blob/master/bip-0340/test-vectors.csv
    // (index, public key, message, signature, valid)
    const BIP340: &[(u8, &str, &str, &str, bool)] = &[
        (
            0,
            "F9308A019258C31049344F85F89D5229B531C845836F99B08601F113BCE036F9",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "E907831F80848D1069A5371B402410364BDF1C5F8307B0084C55F1CE2DCA8215\
             25F66A4A85EA8B71E482A74F382D2CE5EBEEE8FDB2172F477DF4900D310536C0",
            true,
        ),
        (
            1,
            "DFF1D77F2A671C5F36183726DB2341BE58FEAE1DA2DECED843240F7B502BA659",
            "243F6A8885A308D313198A2E03707344A4093822299F31D0082EFA98EC4E6C89",
            "6896BD60EEAE296DB48A229FF71DFE071BDE413E6D43F917DC8DCF8C78DE3341\
             8906D11AC976ABCCB20B091292BFF4EA897EFCB639EA871CFA95F6DE339E4B0A",
            true,
        ),
        (
            4,
            "D69C3509BB99E412E68B0FE8544E72837DFA30746D8BE2AA65975F29D22DC7B9",
            "4DF3C3F68FCC83B27E9D42C90431A72499F17875C81A599B566C9889B9696703",
            "00000000000000000000003B78CE563F89A0ED9414F5AA28AD0D96D6795F9C63\
             76AFB1548AF603B3EB45C9F8207DEE1060CB71C04E80F593060B07D28308D7F4",
            true,
        ),
        // public key not on the curve
        (
            5,
            "EEFDEA4CDB677750A420FEE807EACF21EB9898AE79B9768766E4FAA04A2D4A34",
            "243F6A8885A308D313198A2E03707344A4093822299F31D0082EFA98EC4E6C89",
            "6CFF5C3BA86C69EA4B7376F31A9BCB4F74C1976089B2D9963DA2E5543E177769\
             69E89B4C5564D00349106B8497785DD7D1D713A8AE82B32FA79D5F7FC407D39B",
            false,
        ),
        // has_even_y(R) is false
        (
            6,
            "DFF1D77F2A671C5F36183726DB2341BE58FEAE1DA2DECED843240F7B502BA659",
            "243F6A8885A308D313198A2E03707344A4093822299F31D0082EFA98EC4E6C89",
            "FFF97BD5755EEEA420453A14355235D382F6472F8568A18B2F057A1460297556\
             3CC27944640AC607CD107AE10923D9EF7A73C643E166BE5EBEAFA34B1AC553E2",
            false,
        ),
        // negated message
        (
            7,
            "DFF1D77F2A671C5F36183726DB2341BE58FEAE1DA2DECED843240F7B502BA659",
            "243F6A8885A308D313198A2E03707344A4093822299F31D0082EFA98EC4E6C89",
            "1FA62E331EDBC21C394792D2AB1100A7B432B013DF3F6FF4F99FCB33E0E1515F\
             28890B3EDB6E7189B630448B515CE4F8622A954CFE545735AAEA5134FCCDB2BD",
            false,
        ),
    ];

    #[test]
    fn bip340_published_vectors() {
        for (index, pubkey, message, sig, valid) in BIP340 {
            assert_eq!(
                schnorr_valid(&bytes(pubkey), &bytes(message), &bytes(sig)),
                *valid,
                "BIP-340 test vector {index}"
            );
        }
    }

    /// A real signed event, as rust-nostr's own suite carries it
    /// (`nostr` 0.44, `src/message/relay.rs`, `SAMPLE_EVENT`).
    fn rust_nostr_sample_event() -> Value {
        json!({
            "id": "70b10f70c1318967eddf12527799411b1a9780ad9c43858f5e5fcd45486a13a5",
            "pubkey": "379e863e8357163b5bce5d2688dc4f1dcc2d505222fb8d74db600f30535dfdfe",
            "created_at": 1_612_809_991_u64,
            "kind": 1,
            "tags": [],
            "content": "test",
            "sig": "273a9cd5d11455590f4359500bccb7a89428262b96b3ea87a756b770964472f8\
                    c3e87f5d5e64d8d2e859a71462a3f477b554565c4f2f326cb01dd7620db71502",
        })
    }

    /// A second one with tags and newlines in the content (`nostr` 0.44,
    /// `src/message/relay.rs`), so the string escaping and the tag
    /// serialisation are exercised too.
    fn rust_nostr_tagged_event() -> Value {
        json!({
            "content": "Think about this.\n\nThe most powerful centralized institutions in the world have been replaced by a protocol that protects the individual. #bitcoin\n\nDo you doubt that we can replace everything else?\n\nBullish on the future of humanity\nnostr:nevent1qqs9ljegkuk2m2ewfjlhxy054n6ld5dfngwzuep0ddhs64gc49q0nmqpzdmhxue69uhhyetvv9ukzcnvv5hx7un8qgsw3mfhnrr0l6ll5zzsrtpeufckv2lazc8k3ru5c3wkjtv8vlwngksrqsqqqqqpttgr27",
            "created_at": 1_703_184_271_u64,
            "id": "38acf9b08d06859e49237688a9fd6558c448766f47457236c2331f93538992c6",
            "kind": 1,
            "pubkey": "e8ed3798c6ffebffa08501ac39e271662bfd160f688f94c45d692d8767dd345a",
            "sig": "f76d5ecc8e7de688ac12b9d19edaacdcffb8f0c8fa2a44c00767363af3f04dbc069542ddc5d2f63c94cb5e6ce701589d538cf2db3b1f1211a96596fabb6ecafe",
            "tags": [
                ["e", "5fcb28b72cadab2e4cbf7311f4acf5f6d1a99a1c2e642f6b6f0d5518a940f9ec", "", "mention"],
                ["p", "e8ed3798c6ffebffa08501ac39e271662bfd160f688f94c45d692d8767dd345a", "", "mention"],
                ["t", "bitcoin"],
                ["t", "bitcoin"],
            ],
        })
    }

    #[test]
    fn published_nostr_events_verify() {
        for event in [rust_nostr_sample_event(), rust_nostr_tagged_event()] {
            let id = event["id"].as_str().expect("id").to_owned();
            let (parsed, _) =
                verify_integrity(&event, "decision_event").unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(parsed.id, id);
        }
    }

    #[test]
    fn a_changed_field_breaks_the_id_and_a_changed_signature_breaks_the_signature() {
        let mut edited = rust_nostr_sample_event();
        edited["content"] = json!("test!");
        assert_eq!(
            verify_integrity(&edited, "decision_event").map(|_| ()),
            Err(Refusal::Unverified(
                "decision_event.id is not the hash of the event".to_owned()
            ))
        );

        let mut resigned = rust_nostr_sample_event();
        let sig = resigned["sig"].as_str().expect("sig").to_owned();
        let flipped = if sig.ends_with('2') { "3" } else { "2" };
        resigned["sig"] = json!(format!("{}{flipped}", &sig[..127]));
        assert_eq!(
            verify_integrity(&resigned, "decision_event").map(|_| ()),
            Err(Refusal::Unverified(
                "decision_event.sig is not a valid signature by decision_event.pubkey".to_owned()
            ))
        );
    }

    #[test]
    fn a_genuine_event_of_another_kind_or_signer_is_not_authorised() {
        let event = rust_nostr_sample_event();
        let claim = Claim {
            case_id: "c",
            digest: "c",
            outcome: DecisionOutcome::Promote,
        };
        let signer = event["pubkey"].as_str().expect("pubkey");

        // Kind is checked before the roster: this signer IS listed.
        let listed = SignerRoster::parse(signer).expect("roster");
        match verify(&event, &listed, &claim) {
            Err(Refusal::NotAuthorised(why)) => assert!(why.contains("kind 1"), "{why}"),
            other => panic!("expected a kind refusal, got {other:?}"),
        }
    }

    #[test]
    fn malformed_events_are_refused_before_any_hashing() {
        let good = rust_nostr_sample_event();
        let mut cases: Vec<(&str, Value)> =
            vec![("not an object", json!("70b10f70")), ("null", Value::Null)];
        for field in [
            "id",
            "pubkey",
            "created_at",
            "kind",
            "tags",
            "content",
            "sig",
        ] {
            let mut missing = good.clone();
            missing.as_object_mut().expect("object").remove(field);
            cases.push((field, missing));
        }
        let mut upper = good.clone();
        upper["id"] = json!(good["id"].as_str().expect("id").to_uppercase());
        cases.push(("upper-case id", upper));
        let mut short = good.clone();
        short["sig"] = json!("273a9cd5");
        cases.push(("short sig", short));
        let mut negative = good.clone();
        negative["created_at"] = json!(-1);
        cases.push(("negative created_at", negative));
        let mut tags = good.clone();
        tags["tags"] = json!([["d", 7]]);
        cases.push(("non-string tag", tags));

        for (what, event) in cases {
            assert!(
                matches!(
                    verify_integrity(&event, "decision_event"),
                    Err(Refusal::Malformed(_))
                ),
                "{what} should be malformed"
            );
        }
    }

    #[test]
    fn the_roster_takes_hex_keys_only() {
        let a = "379e863e8357163b5bce5d2688dc4f1dcc2d505222fb8d74db600f30535dfdfe";
        let b = "e8ed3798c6ffebffa08501ac39e271662bfd160f688f94c45d692d8767dd345a";
        let roster =
            SignerRoster::parse(&format!(" {a} ,{},{a},", b.to_uppercase())).expect("roster");
        assert_eq!(roster.len(), 2, "case-insensitive, de-duplicated");
        assert!(roster.contains(&bytes(a)) && roster.contains(&bytes(b)));

        assert_eq!(SignerRoster::parse(" , "), Err(RosterError::Empty));
        assert_eq!(
            SignerRoster::parse(&format!("{a},abc")),
            Err(RosterError::NotHex { position: 2 })
        );
        assert_eq!(
            SignerRoster::parse("npub1anythingbech32isnotdecodedhere"),
            Err(RosterError::Npub { position: 1 })
        );
        // BIP-340 vector 5: 32 bytes that are not on the curve.
        assert_eq!(
            SignerRoster::parse("eefdea4cdb677750a420fee807eacf21eb9898ae79b9768766e4faa04a2d4a34"),
            Err(RosterError::NotAKey { position: 1 })
        );
    }

    #[test]
    fn digests_compare_without_prefix_or_case() {
        let hex64 = "4F1C2D3E5A6B7C8D9E0F1A2B3C4D5E6F708192A3B4C5D6E7F8091A2B3C4D5E6F";
        assert_eq!(digest_key(hex64), digest_key(&format!("sha256:{hex64}")));
        assert_eq!(digest_key(hex64), hex64.to_lowercase());
        assert_eq!(digest_key("sha256:deadbeef"), digest_key("deadbeef"));
        assert_ne!(digest_key("case-1"), digest_key("case-2"));
        assert_ne!(digest_key("Case-1"), digest_key("case-1"));
    }

    #[test]
    fn only_decisions_that_are_ledger_outcomes_map_to_one() {
        assert_eq!(
            outcome_for_action("promote"),
            Some(DecisionOutcome::Promote)
        );
        assert_eq!(
            outcome_for_action("approve"),
            Some(DecisionOutcome::Promote)
        );
        assert_eq!(outcome_for_action("demote"), Some(DecisionOutcome::Demote));
        assert_eq!(outcome_for_action("reject"), Some(DecisionOutcome::Reject));
        for other in ["amend", "delegate", "precedent", "expired", "Promote", ""] {
            assert_eq!(outcome_for_action(other), None, "{other:?}");
        }
        assert_eq!(
            signed_action(r#"{"action":"promote","outcome":"demote"}"#).as_deref(),
            Some("promote"),
            "`action` wins over the older `outcome`"
        );
        assert_eq!(
            signed_action(r#"{"outcome":"demote"}"#).as_deref(),
            Some("demote")
        );
        assert_eq!(signed_action("approved, thanks"), None);
        assert_eq!(signed_action(r#"{"action":7}"#), None);
    }

    #[test]
    fn only_a_date_more_than_seven_days_ahead_is_out_of_window() {
        let now = 1_797_000_000;
        assert_eq!(MAX_CREATED_AT_DRIFT_SECS, 604_800);
        assert!(created_at_in_window(now, now));
        assert!(created_at_in_window(now + 604_800, now));
        assert!(!created_at_in_window(now + 604_801, now));
        assert!(!created_at_in_window(4_000_000_000, now));
        // The past is never refused: the relay may have accepted it on time.
        assert!(created_at_in_window(now - 604_801, now));
        assert!(created_at_in_window(now - 30 * 86_400, now));
        assert!(created_at_in_window(0, now));
        assert!(check_created_at(now, now).is_ok());
        assert!(matches!(
            check_created_at(now + 604_801, now),
            Err(Refusal::OutOfWindow(_))
        ));
    }

    #[test]
    fn the_supersedes_marker_is_the_fourth_element_of_the_first_marked_e_tag() {
        let tag = |parts: &[&str]| parts.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        let marked = vec![
            tag(&["d", "case"]),
            tag(&["e", "request"]),
            tag(&["e", "target", "", "supersedes"]),
            tag(&["e", "later", "", "supersedes"]),
        ];
        assert_eq!(supersedes_target(&marked), Some("target"));
        assert_eq!(supersedes_target(&[tag(&["d", "case"])]), None);
        // The marker is the fourth element, on an `e` tag.
        assert_eq!(supersedes_target(&[tag(&["e", "x", "supersedes"])]), None);
        assert_eq!(
            supersedes_target(&[tag(&["p", "x", "", "supersedes"])]),
            None
        );
        assert_eq!(supersedes_target(&[tag(&["e", "x", "", "appeal"])]), None);
    }
}
