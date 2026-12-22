//! What a signed decision does to the proposal it answers: the governance
//! contract's rules, as far as the Loom applies them.
//!
//! The contract has one author, the crate `nostr-bbs-core` of the public
//! repository `DreamLab-AI/nostr-rust-forum`. This module restates the few
//! rules the ledger route needs. The first release with all of them is
//! `1.0.0-beta.26`; depending on the crate would add its whole dependency tree, a
//! C library included, to the lockfile for a few pure functions. The forum's own
//! shared vectors are run against this module through the real route
//! (`tests/decision_proposal.rs`), and the vector files are pinned by commit and
//! SHA-256 ([`CONTRACT_REVISION`], [`CONTRACT_COMMIT`]).
//!
//! | Here | In `nostr-bbs-core` |
//! |---|---|
//! | [`SignedAction`] | `governance::broker::DecisionOutcome` |
//! | [`adopts`] | `ontology_governance::decision_adopts_proposal` |
//! | [`opposes`] | `ontology_governance::decision_level_refusal` |
//! | [`is_late`] | `governance::expired_proposal_refusal` |
//! | [`Proposal::read`] | `ontology_governance::proposal_expiry_refusal` |
//! | [`forum_instant`] | `ontology_governance::parse_rfc3339_utc` |
//! | [`request_link`] | `relay_do::receipts::correlate` (the relay's own) |
//!
//! Pure: no clock, no ledger, no signature check.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::attest::DecisionOutcome;

/// The revision of the forum's governance contract this module was checked
/// against, by its shared vectors.
pub const CONTRACT_REVISION: &str = "1.1";
/// The commit of `DreamLab-AI/nostr-rust-forum` those vectors come from.
pub const CONTRACT_COMMIT: &str = "138f63a8dc64356ed19ce0b0d0875ee2e7b8fab6";

/// The panel whose requests propose changes to the ontology.
const ONTOLOGY_PANEL: &str = "ontology-governance";
/// The kind of a panel definition, as an `a` tag names one.
const PANEL_KIND_PREFIX: &str = "31400:";
/// The longest subject IRI the ledger records.
const MAX_IRI_LEN: usize = 2_048;
/// The longest `level` the ledger records; the known ones are shorter.
const MAX_LEVEL_LEN: usize = 64;

/// The decision in a kind-31403's content, read exactly as the forum reads it:
/// JSON tagged by `action`, in lower case, `promote` and `demote` naming their
/// `iri`. Content with no `action`, one that is not a string, two of them, or a
/// `promote` that names no subject is no decision. An `outcome` key is never
/// read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SignedAction {
    /// Adopt what was proposed.
    Approve,
    /// Refuse it.
    Reject,
    /// Adopt it changed.
    Amend {
        /// The change.
        diff: String,
    },
    /// Hand it to somebody else.
    Delegate {
        /// Whom to.
        delegate_to: String,
    },
    /// Raise the subject to stable.
    Promote {
        /// The subject.
        iri: String,
    },
    /// Lower the subject to deprecated.
    Demote {
        /// The subject.
        iri: String,
    },
    /// Make it a precedent.
    Precedent {
        /// For what.
        scope: String,
    },
}

impl SignedAction {
    /// Read a kind-31403's content; `None` when the forum would read no
    /// decision in it.
    #[must_use]
    pub fn read(content: &str) -> Option<Self> {
        serde_json::from_str(content).ok()
    }

    /// The word that was signed.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
            Self::Amend { .. } => "amend",
            Self::Delegate { .. } => "delegate",
            Self::Promote { .. } => "promote",
            Self::Demote { .. } => "demote",
            Self::Precedent { .. } => "precedent",
        }
    }
}

/// Whether `level` is a demotion, or `None` for a level the contract does not
/// know.
fn is_demotion(level: &str) -> Option<bool> {
    match level {
        "content" | "schema" => Some(false),
        "demotion" => Some(true),
        _ => None,
    }
}

/// Whether `action` is a `promote` or `demote` that a proposal of `level` cannot
/// be adopted by, which the relay refuses to store
/// (`blocked: decision_level_mismatch`, contract amendment 1.1). A proposal with
/// no `level` is not judged, nor is another verb or the subject.
#[must_use]
pub fn opposes(action: &str, level: Option<&str>) -> bool {
    level.is_some_and(|level| match action {
        "promote" => is_demotion(level) != Some(false),
        "demote" => is_demotion(level) != Some(true),
        _ => false,
    })
}

/// Whether a decision adopts a proposal of `level` about `subject`, so that it
/// may be applied.
///
/// `approve` adopts any known level, `promote` a `content` or `schema` one,
/// `demote` a `demotion`; nothing else adopts anything and nothing adopts an
/// unknown level. `named` is the decision content's `iri` when it has one: it
/// must be the subject, byte for byte.
#[must_use]
pub fn adopts(level: &str, subject: &str, action: &str, named: Option<&Value>) -> bool {
    let Some(demotion) = is_demotion(level) else {
        return false;
    };
    let verb = match action {
        "approve" => true,
        "promote" => !demotion,
        "demote" => demotion,
        _ => false,
    };
    verb && named.is_none_or(|iri| iri == subject)
}

/// The ledger outcome a signed action stands for, if it stands for one.
///
/// `approve` adopts whatever was proposed, so it is a demotion when the
/// proposal is one, and a promotion when it is for content or schema. Of a
/// proposal the Loom has not seen, or of an unknown level, it is only an
/// `approve`. `amend`, `delegate` and `precedent` are not ledger outcomes, and
/// nobody signs an expiry.
#[must_use]
pub fn outcome_for(action: &str, level: Option<&str>) -> Option<DecisionOutcome> {
    match action {
        "approve" => Some(match level.and_then(is_demotion) {
            Some(true) => DecisionOutcome::Demote,
            Some(false) => DecisionOutcome::Promote,
            None => DecisionOutcome::Approve,
        }),
        "promote" => Some(DecisionOutcome::Promote),
        "demote" => Some(DecisionOutcome::Demote),
        "reject" => Some(DecisionOutcome::Reject),
        _ => None,
    }
}

/// Whether a decision came too late for a proposal that expired at
/// `stale_after` (both times in Unix seconds, the decision's its own signed
/// `created_at`).
///
/// A decision signed in the expiry second is in time. After it, a first-order
/// decision is refused whatever it says, a rejection included (the proposal
/// closes without one), and a supersession unless it rejects: taking a decision
/// back stays possible.
#[must_use]
pub fn is_late(signed_at: u64, stale_after: i64, supersession: bool, action: &str) -> bool {
    i64::try_from(signed_at).unwrap_or(i64::MAX) > stale_after
        && !(supersession && action == "reject")
}

/// The first value of the first tag `name`.
fn tag<'a>(tags: &'a [Vec<String>], name: &str) -> Option<&'a str> {
    tags.iter()
        .find(|t| t.first().map(String::as_str) == Some(name))
        .and_then(|t| t.get(1))
        .map(String::as_str)
}

/// The kind-31402 a decision cites: the `e` tag marked `request`, else the one
/// marked `appeal`, else the first `e` tag with no marker. A tag with any other
/// marker, `supersedes` above all, is never the request.
#[must_use]
pub fn request_link(tags: &[Vec<String>]) -> Option<&str> {
    let marked = |marker: &str| {
        tags.iter()
            .filter(|t| t.first().map(String::as_str) == Some("e") && t.len() >= 2)
            .find(|t| t.get(3).map_or("", String::as_str) == marker)
            .map(|t| t[1].as_str())
    };
    marked("request")
        .or_else(|| marked("appeal"))
        .or_else(|| marked(""))
}

/// The Unix second a proposal's `stale_after` names: whole seconds, or a date and
/// time the forum reads ([`forum_instant`]).
fn instant(raw: &Value) -> Option<i64> {
    if let Some(seconds) = raw.as_i64() {
        return Some(seconds);
    }
    forum_instant(raw.as_str()?)
}

/// The Julian day of 1970-01-01.
const UNIX_EPOCH_JULIAN_DAY: i32 = 2_440_588;

/// A date and time in Unix seconds, for exactly the spellings the forum accepts
/// in `stale_after`: the relay enforces the deadline it reads, so the Loom must
/// read the same one.
///
/// `YYYY-MM-DD`, then `T`, `t` or a space, then `HH:MM:SS` with the second up to
/// 60, an optional fraction (dropped), and `Z`, `z` or `±HH:MM`. Without an
/// offset the instant is not known, so there is none. Wider than RFC 3339 in the
/// second 60 at any minute. The two numbers of an offset are read by `i64`'s own parser, as the
/// forum reads them, so each may itself carry a sign.
#[must_use]
pub fn forum_instant(text: &str) -> Option<i64> {
    let head = text.get(..19)?.as_bytes();
    let shaped = head.iter().enumerate().all(|(i, c)| match i {
        4 | 7 => *c == b'-',
        10 => matches!(c, b'T' | b't' | b' '),
        13 | 16 => *c == b':',
        _ => c.is_ascii_digit(),
    });
    if !shaped {
        return None;
    }
    let number = |from: usize, to: usize| text[from..to].parse::<i64>().ok();
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let month = time::Month::try_from(u8::try_from(number(5, 7)?).ok()?).ok()?;
    let date = time::Date::from_calendar_date(
        i32::try_from(number(0, 4)?).ok()?,
        month,
        u8::try_from(number(8, 10)?).ok()?,
    )
    .ok()?;

    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        rest = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
        if rest.len() == fraction.len() {
            return None;
        }
    }
    let offset = match rest.as_bytes() {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let seconds = hours * 3_600 + minutes * 60;
            if *sign == b'-' {
                -seconds
            } else {
                seconds
            }
        }
        _ => return None,
    };
    let days = i64::from(date.to_julian_day() - UNIX_EPOCH_JULIAN_DAY);
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second - offset)
}

/// An RFC 3339 date and time with an offset, in Unix seconds: the rule for the
/// caller's own `at`.
#[must_use]
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(time::OffsetDateTime::unix_timestamp)
}

/// Whether a tag names the ontology panel: the `a` tag when it is a panel's
/// canonical address, else the `panel` tag. A request that names no panel
/// belongs to its agent's newest one, which the Loom cannot see.
fn on_ontology_panel(tags: &[Vec<String>]) -> bool {
    let addressed = tag(tags, "a")
        .and_then(|a| a.strip_prefix(PANEL_KIND_PREFIX))
        .and_then(|rest| rest.split_once(':'))
        .filter(|(key, _)| super::decision_event::is_lower_hex64(key))
        .map(|(_, d)| d);
    addressed.or_else(|| tag(tags, "panel")) == Some(ONTOLOGY_PANEL)
}

/// The subject a proposal is about, as the forum's own client reads it: the
/// content's `iri` (inside `fields` when the content has that key), else the
/// `context_url` tag when it is a `urn:` IRI. `None` for a request that is not
/// on the ontology panel.
fn subject_of(tags: &[Vec<String>], content: &Value) -> Option<String> {
    if !on_ontology_panel(tags) {
        return None;
    }
    let usable = |s: &&str| !s.trim().is_empty() && !s.chars().any(char::is_control);
    content
        .get("fields")
        .unwrap_or(content)
        .get("iri")
        .and_then(Value::as_str)
        .filter(usable)
        .or_else(|| {
            tag(tags, "context_url").filter(usable).filter(|s| {
                s.get(..4)
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("urn:"))
            })
        })
        .map(str::to_owned)
}

/// The facts of a signed kind-31402 the Loom verified, kept in the ledger row
/// that relied on it. The signature proves which key signed the request and
/// nothing about that key: see [`signer_checked`](Self::signer_checked).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    /// The request event's id.
    pub event_id: String,
    /// The key that signed it, lower-case hex.
    pub signed_by: String,
    /// Whether that key was matched against `LOOM_ATTEST_REQUESTERS` when the row
    /// was written. `false` when none was configured: any key can sign a request.
    pub signer_checked: bool,
    /// The request's `level` tag: `content`, `schema` or `demotion` are the ones
    /// a decision can adopt. `null` when it carries none.
    pub level: Option<String>,
    /// The subject IRI the request proposes to change; `null` when the forum
    /// would read none.
    pub subject: Option<String>,
    /// When the proposal expires, Unix seconds; `null` when it never does.
    pub stale_after: Option<i64>,
}

impl Proposal {
    /// Read a request's tags and content. The error is the message for the
    /// caller: an expiry the relay would refuse because it could not enforce it,
    /// or a value too long to record.
    ///
    /// # Errors
    /// With a `level` tag, when the content is not a JSON object, or it declares
    /// an expiry (`stale_after` or the misspelt `staleAfter`, at the top level or
    /// inside `fields`) and no top-level `stale_after` can be read. Without one,
    /// when it declares an expiry at all. Or when the level or the subject is
    /// longer than the ledger records.
    pub fn read(
        event_id: &str,
        signed_by: &str,
        tags: &[Vec<String>],
        content: &str,
    ) -> Result<Self, String> {
        let content: Value = serde_json::from_str(content).unwrap_or(Value::Null);
        let level = tag(tags, "level");
        if level.is_some() && !content.is_object() {
            return Err(
                "the request event has a `level` tag and its content is not a JSON object, so \
                 the forum relay refuses it"
                    .to_owned(),
            );
        }
        let declared = [Some(&content), content.get("fields")]
            .into_iter()
            .flatten()
            .any(|o| o.get("stale_after").is_some() || o.get("staleAfter").is_some());
        let stale_after = content.get("stale_after").and_then(instant);
        if level.is_none() && declared {
            return Err(
                "the request event declares an expiry but carries no `level` tag, so the \
                 forum relay refuses it"
                    .to_owned(),
            );
        }
        if declared && stale_after.is_none() {
            return Err(
                "the request event declares an expiry the forum relay cannot read, so the relay \
                 refuses it: it must be `stale_after`, at the top level, in whole Unix seconds \
                 or as a date and time with an offset, such as 2026-10-06T00:00:00Z"
                    .to_owned(),
            );
        }
        let subject = subject_of(tags, &content);
        if level.is_some_and(|l| l.len() > MAX_LEVEL_LEN)
            || subject.as_ref().is_some_and(|s| s.len() > MAX_IRI_LEN)
        {
            return Err("the request event's level or subject is too long to record".to_owned());
        }
        Ok(Self {
            event_id: event_id.to_owned(),
            signed_by: signed_by.to_owned(),
            signer_checked: false,
            level: level.map(str::to_owned),
            subject,
            stale_after,
        })
    }

    /// Whether a decision adopts this proposal ([`adopts`]).
    #[must_use]
    pub fn adopted_by(&self, action: &str, named: Option<&Value>) -> bool {
        match (&self.level, &self.subject) {
            (Some(level), Some(subject)) => adopts(level, subject, action, named),
            _ => false,
        }
    }
}

/// The `iri` a decision's content names, as the ledger records it: absent when
/// the content has none, `null` when it is not a string (which can name no
/// subject).
///
/// # Errors
/// When it is longer than the ledger records.
pub fn named_iri(content: &str) -> Result<Option<Value>, String> {
    let content: Value = serde_json::from_str(content).unwrap_or(Value::Null);
    match content.get("iri") {
        None => Ok(None),
        Some(Value::String(iri)) if iri.len() > MAX_IRI_LEN => {
            Err("the decision event's iri is too long to record".to_owned())
        }
        Some(Value::String(iri)) => Ok(Some(Value::String(iri.clone()))),
        Some(_) => Ok(Some(Value::Null)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(all: &[&[&str]]) -> Vec<Vec<String>> {
        all.iter()
            .map(|t| t.iter().map(|p| (*p).to_owned()).collect())
            .collect()
    }

    #[test]
    fn the_signed_action_is_read_as_the_forum_reads_it() {
        assert_eq!(
            SignedAction::read(r#"{"action":"promote","iri":"urn:x","outcome":"demote"}"#),
            Some(SignedAction::Promote {
                iri: "urn:x".to_owned()
            })
        );
        for unreadable in [
            r#"{"outcome":"promote","iri":"urn:x"}"#,
            r#"{"action":7,"outcome":"promote","iri":"urn:x"}"#,
            r#"{"action":"reject","action":"reject"}"#,
            r#"{"action":"promote"}"#,
            r#"{"action":"Approve"}"#,
            r#"{"action":"expired"}"#,
            "approved, thanks",
        ] {
            assert_eq!(SignedAction::read(unreadable), None, "{unreadable}");
        }
    }

    #[test]
    fn an_action_stands_for_the_outcome_its_proposal_gives_it() {
        use DecisionOutcome::{Approve, Demote, Promote, Reject};
        for (action, level, want) in [
            ("approve", Some("content"), Some(Promote)),
            ("approve", Some("schema"), Some(Promote)),
            ("approve", Some("demotion"), Some(Demote)),
            ("approve", Some("retirement"), Some(Approve)),
            ("approve", None, Some(Approve)),
            ("promote", Some("demotion"), Some(Promote)),
            ("demote", None, Some(Demote)),
            ("reject", None, Some(Reject)),
            ("amend", Some("content"), None),
            ("delegate", None, None),
            ("precedent", None, None),
            ("expired", None, None),
        ] {
            assert_eq!(outcome_for(action, level), want, "{action} {level:?}");
        }
    }

    #[test]
    fn the_request_is_the_marked_e_tag_or_the_first_unmarked_one() {
        let first_unmarked = tags(&[
            &["d", "case"],
            &["e", "old", "", "supersedes"],
            &["e", "asked"],
            &["e", "later", ""],
        ]);
        assert_eq!(request_link(&first_unmarked), Some("asked"));
        let marked = tags(&[&["e", "plain"], &["e", "asked", "", "request"]]);
        assert_eq!(request_link(&marked), Some("asked"));
        for none in [
            tags(&[&["e", "old", "", "supersedes"]]),
            tags(&[&["d", "case"], &["e"]]),
        ] {
            assert_eq!(request_link(&none), None);
        }
    }

    /// The forum's own cases (`rfc3339_handles_offsets_fractions_and_leap_years`,
    /// `rfc3339_refuses_multibyte_input_without_panicking`) and its edges.
    #[test]
    fn a_deadline_is_read_for_exactly_the_spellings_the_forum_reads() {
        const NOON: i64 = 1_790_078_400;
        for (text, want) in [
            ("1970-01-01T00:00:00Z", 0),
            ("0000-03-01T00:00:00Z", -62_162_035_200),
            ("9999-12-31T23:59:60Z", 253_402_300_800),
            ("2026-09-22T12:00:00Z", NOON),
            ("2026-09-22t12:00:00z", NOON),
            ("2026-09-22 12:00:00Z", NOON),
            ("2026-09-22T12:00:00.123456789012Z", NOON),
            ("2026-09-22T11:59:60Z", NOON),
            ("2026-09-22T13:00:00+01:00", NOON),
            ("2026-09-22T11:00:00-01:00", NOON),
            ("2026-09-22T12:00:00-00:00", NOON),
            ("2026-09-22T13:00:00++1:00", NOON),
            ("2026-09-22T13:00:00--1:00", NOON),
            ("2024-02-29T00:00:00Z", 1_709_164_800),
        ] {
            assert_eq!(forum_instant(text), Some(want), "{text:?}");
        }
        for text in [
            "",
            "soon",
            "1790078400",
            "2026-09-22",
            "2026-09-22T12:00Z",
            "2026-09-22T12:00:00",
            "2026-09-22T12:00:00.123",
            "2026-09-22T12:00:0",
            "2026-09-22_12:00:00Z",
            "2026/09/22T12:00:00Z",
            "2026-09-22T12.00.00Z",
            "+026-09-22T12:00:00Z",
            " 2026-09-22T12:00:00Z",
            "2026-09-22T12:00:00Z ",
            "2026-09-22T12:00:00 Z",
            "2026-09-22T12:00:00.",
            "2026-09-22T12:00:00.Z",
            "2026-09-22T12:00:00,5Z",
            "2026-09-22T12:00:00+1:00",
            "2026-09-22T12:00:00+0100",
            "2026-09-22T12:00:00+01",
            "2026-09-22T12:00:00+24:00",
            "2026-09-22T12:00:00+01:60",
            "2026-09-22T12:00:00ZZ",
            "2026-09-22T24:00:00Z",
            "2026-09-22T12:60:00Z",
            "2026-09-22T12:00:61Z",
            "2026-13-01T00:00:00Z",
            "2026-00-01T00:00:00Z",
            "2026-09-00T00:00:00Z",
            "2026-02-30T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "2026-09-22T12:00:0\u{e9}",
            "2026-09-22T12:00:0\u{e9}Z",
            "2026-09-22T12:00:\u{20ac}0Z",
            "2026-09-22T12:00:00\u{20ac}",
            "2026-09-22T12:00:00.1\u{20ac}",
            "2026-09-22T12:00:00+0\u{20ac}:00",
        ] {
            assert_eq!(forum_instant(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_panel_address_counts_only_in_its_canonical_form() {
        let key = "a".repeat(64);
        for (a, want) in [
            (format!("31400:{key}:ontology-governance"), true),
            (format!("31400:{key}:dream"), false),
            (
                format!("31400:{}:ontology-governance", "A".repeat(64)),
                false,
            ),
            (format!("031400:{key}:ontology-governance"), false),
        ] {
            assert_eq!(on_ontology_panel(&tags(&[&["a", &a]])), want, "{a}");
        }
        // The address, when it is one, is read before the plain tag.
        let other = format!("31400:{key}:dream");
        assert!(!on_ontology_panel(&tags(&[
            &["a", &other],
            &["panel", "ontology-governance"]
        ])));
        assert!(!on_ontology_panel(&[]));
    }
}
